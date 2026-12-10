#![doc = include_str!("../README.md")]

use std::{
	mem::MaybeUninit,
	ptr, slice,
	sync::{Mutex, PoisonError},
	time::{Duration, Instant},
};

use flatzinc_serde::{FlatZinc, Literal, Method, NamedRef};
use huub::{
	lower::LoweringError,
	model::deserialize::{
		Goal,
		flatzinc::{FlatZincError, FlatZincSolverMeta, FznIdent, HuubFlatZinc},
	},
	solver::{
		AssumptionChecker, Solution, Solver, Status, TerminationSignal, Valuation, Value, View,
	},
};
use serde_json::{Map, Value as Json, json};

/// Result of the last [`huub_solve`] call, which the host reads through
/// [`huub_output_ptr`].
static OUTPUT: Mutex<String> = Mutex::new(String::new());

/// Allocates a buffer of `len` bytes in the module's memory, and returns a
/// pointer to it.
///
/// The host uses the buffer to pass the input of [`huub_solve`], and must
/// release it using [`huub_free`] with the same `len`.
#[unsafe(no_mangle)]
pub extern "C" fn huub_alloc(len: usize) -> *mut u8 {
	Box::into_raw(Box::<[u8]>::new_uninit_slice(len)).cast()
}

/// Frees a buffer that was returned by [`huub_alloc`].
///
/// # Safety
///
/// `ptr` must have been returned by a call to [`huub_alloc`] with the same
/// `len`, and must not have been freed already.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn huub_free(ptr: *mut u8, len: usize) {
	// SAFETY: The caller guarantees that `ptr` and `len` describe a boxed slice
	// that `huub_alloc` leaked, and that it has not been freed yet.
	drop(unsafe {
		Box::from_raw(ptr::slice_from_raw_parts_mut(
			ptr.cast::<MaybeUninit<u8>>(),
			len,
		))
	});
}

/// Returns a pointer to the UTF-8 encoded JSON result of the last
/// [`huub_solve`] call.
///
/// The pointer stays valid until the next call to [`huub_solve`]. The length of
/// the result is the value returned by that call.
#[unsafe(no_mangle)]
pub extern "C" fn huub_output_ptr() -> *const u8 {
	OUTPUT
		.lock()
		.unwrap_or_else(PoisonError::into_inner)
		.as_ptr()
}

/// Solves the UTF-8 encoded FlatZinc JSON instance of `len` bytes at `ptr`,
/// and returns the length of the JSON result, which can be read through
/// [`huub_output_ptr`].
///
/// A `time_limit_ms` of zero means that the search is not limited in time.
///
/// # Safety
///
/// Unless `len` is zero, `ptr` must point to `len` initialized bytes that are
/// not modified during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn huub_solve(ptr: *const u8, len: usize, time_limit_ms: u32) -> usize {
	// `slice::from_raw_parts` requires a non-null pointer even for an empty
	// slice, which hosts do not necessarily provide for empty input.
	let input = if len == 0 {
		&[]
	} else {
		// SAFETY: The caller guarantees that `ptr` points to `len` initialized
		// bytes that are not modified while the slice is in use.
		unsafe { slice::from_raw_parts(ptr, len) }
	};
	let time_limit = (time_limit_ms != 0).then(|| Duration::from_millis(time_limit_ms.into()));
	let result = solve_json(input, time_limit);
	let mut output = OUTPUT.lock().unwrap_or_else(PoisonError::into_inner);
	*output = result;
	output.len()
}

/// Converts a FlatZinc literal that is part of an output array to JSON.
fn literal_json(lit: &Literal<FznIdent>, meta: &FlatZincSolverMeta, sol: Solution<'_>) -> Json {
	match lit {
		Literal::Int(i) => (*i).into(),
		// Non-finite floats have no JSON representation, and become `null`.
		Literal::Float(f) => (*f).into(),
		Literal::Variable(var) => value_json(meta.names[&var.cloned_key()].val(sol)),
		Literal::Bool(b) => (*b).into(),
		Literal::IntSet(set) => {
			json!({ "set": set.into_iter().map(|r| json!([r.start(), r.end()])).collect::<Vec<_>>() })
		}
		Literal::FloatSet(set) => {
			json!({ "set": set.into_iter().map(|r| json!([r.start(), r.end()])).collect::<Vec<_>>() })
		}
		Literal::String(s) => s.clone().into(),
	}
}

/// Converts a solution to a JSON object that maps the names in the output list
/// of the FlatZinc instance to their values.
fn solution_json(fzn: &FlatZinc<FznIdent>, meta: &FlatZincSolverMeta, sol: Solution<'_>) -> Json {
	let mut values = Map::new();
	for named_ref in &fzn.output {
		let (name, value) = match named_ref {
			NamedRef::Variable(var) => (
				&var.name,
				value_json(meta.names[&var.cloned_key()].val(sol)),
			),
			NamedRef::Array(arr) => (
				&arr.name,
				arr.contents
					.iter()
					.map(|lit| literal_json(lit, meta, sol))
					.collect(),
			),
		};
		let _ = values.insert(name.clone(), value);
	}
	values.into()
}

/// Solves a FlatZinc JSON instance, and returns the result object, or a
/// message describing why the instance could not be solved.
fn solve(input: &[u8], time_limit: Option<Duration>) -> Result<Json, String> {
	let start = Instant::now();
	let fzn: FlatZinc<FznIdent> = serde_json::from_slice(input)
		.map_err(|err| format!("unable to parse the input as FlatZinc JSON: {err}"))?;

	let (mut slv, meta): (Solver, _) = match fzn.lower().to_solver() {
		// A conflict during lowering proves that the instance is unsatisfiable.
		Err(FlatZincError::ReformulationError(
			LoweringError::Simplification(_) | LoweringError::Lowering(_),
		)) => return Ok(json!({ "status": "unsatisfiable", "solutions": [] })),
		Err(err) => return Err(err.to_string()),
		Ok(lowered) => lowered,
	};

	// A deadline that cannot be represented is so far away that it is
	// equivalent to having no time limit.
	if let Some(deadline) = time_limit.and_then(|limit| start.checked_add(limit)) {
		slv.set_terminate_callback(Some(move || {
			if Instant::now() >= deadline {
				TerminationSignal::Terminate
			} else {
				TerminationSignal::Continue
			}
		}));
	}

	let assumptions: Vec<View<bool>> = meta.assumptions.iter().map(|&(_, view)| view).collect();
	let has_assumptions = !assumptions.is_empty();
	let mut solutions = Vec::new();
	let mut core: Option<Vec<String>> = None;
	let solve = slv
		.solve()
		.bind_using_clauses(true)
		.on_solution(|sol| solutions.push(solution_json(&fzn, &meta, sol)))
		.assuming(assumptions)
		.maybe_on_failure(
			has_assumptions.then_some(|checker: &dyn AssumptionChecker| {
				core = Some(
					meta.assumptions
						.iter()
						.filter(|&&(_, view)| checker.fail(view))
						.map(|(label, _)| label.clone())
						.collect(),
				);
			}),
		);
	let (status, objective) = match meta.goal {
		None => (solve.satisfy(), None),
		Some(Goal::Minimize(obj)) => solve.minimize(obj),
		Some(Goal::Maximize(obj)) => solve.maximize(obj),
		Some(_) => return Err("unsupported optimization goal".to_owned()),
	};

	// When optimality is proven under assumptions, the objective bound is part
	// of the failure, so it is added to the core in the same form as the
	// command-line interface uses.
	if status == Status::Complete
		&& let (Some(core), Some(val)) = (&mut core, objective)
	{
		let name = match &fzn.solve.method {
			Method::Minimize(Literal::Variable(var)) | Method::Maximize(Literal::Variable(var)) => {
				var.name.as_str()
			}
			_ => "objective",
		};
		match &fzn.solve.method {
			Method::Minimize(_) => core.push(format!("{name} < {val}")),
			Method::Maximize(_) => core.push(match val.checked_add(1) {
				Some(bound) => format!("{name} >= {bound}"),
				None => format!("{name} > {val}"),
			}),
			Method::Satisfy => {}
		}
	}

	let status = match status {
		Status::Satisfied => "satisfied",
		Status::Unsatisfiable => "unsatisfiable",
		Status::Complete => "complete",
		Status::Unknown => "unknown",
	};
	let mut result = Map::new();
	let _ = result.insert("status".to_owned(), status.into());
	let _ = result.insert("solutions".to_owned(), solutions.into());
	if let Some(objective) = objective {
		let _ = result.insert("objective".to_owned(), objective.into());
	}
	if let Some(core) = core {
		let _ = result.insert("core".to_owned(), core.into());
	}
	Ok(result.into())
}

/// Solves a FlatZinc JSON instance, and returns the JSON document described in
/// the crate documentation.
fn solve_json(input: &[u8], time_limit: Option<Duration>) -> String {
	solve(input, time_limit)
		.unwrap_or_else(|message| json!({ "status": "error", "message": message }))
		.to_string()
}

/// Converts the value of a decision in a solution to JSON.
fn value_json(value: Value) -> Json {
	match value {
		Value::Bool(b) => b.into(),
		Value::Int(i) => i.into(),
	}
}

#[cfg(test)]
mod tests {
	use std::{ptr, slice, str};

	use expect_test::{Expect, expect};

	use crate::{huub_alloc, huub_free, huub_output_ptr, huub_solve, solve_json};

	/// Checks the JSON document produced for a FlatZinc JSON instance.
	fn check(input: &str, expected: Expect) {
		expected.assert_eq(&solve_json(input.as_bytes(), None));
	}

	#[test]
	fn assumptions_with_optimization() {
		check(
			include_str!("../../huub-cli/corpus/assume_minimize_boundary.fzn.json"),
			expect![[
				r#"{"core":["a","x < 2"],"objective":2,"solutions":[{"a":true,"x":2}],"status":"complete"}"#
			]],
		);
	}

	#[test]
	fn assumptions_with_static_failure() {
		check(
			include_str!("../../huub-cli/corpus/assume_static_false.fzn.json"),
			expect![[r#"{"core":["false"],"solutions":[],"status":"unsatisfiable"}"#]],
		);
	}

	#[test]
	fn exported_functions() {
		// The exported functions share a global result buffer, so all cases
		// that use them are part of a single test, which ensures that no
		// concurrently running test overwrites the result before it is read.
		let input = include_bytes!("../../huub-cli/corpus/github_417.fzn.json");
		let ptr = huub_alloc(input.len());
		// SAFETY: `ptr` points to a fresh allocation of `input.len()` bytes.
		unsafe { ptr.copy_from_nonoverlapping(input.as_ptr(), input.len()) };
		// SAFETY: `ptr` points to `input.len()` initialized bytes.
		let len = unsafe { huub_solve(ptr, input.len(), 0) };
		// SAFETY: `ptr` was returned by `huub_alloc` for `input.len()` bytes.
		unsafe { huub_free(ptr, input.len()) };
		// SAFETY: `huub_output_ptr` points to the `len` bytes of the result of
		// the `huub_solve` call above.
		let output = unsafe { slice::from_raw_parts(huub_output_ptr(), len) };
		expect![[r#"{"solutions":[],"status":"unsatisfiable"}"#]]
			.assert_eq(str::from_utf8(output).unwrap());

		// SAFETY: Empty input does not require a valid pointer.
		let len = unsafe { huub_solve(ptr::null(), 0, 0) };
		// SAFETY: See above.
		let output = unsafe { slice::from_raw_parts(huub_output_ptr(), len) };
		expect![[r#"{"message":"unable to parse the input as FlatZinc JSON: EOF while parsing a value at line 1 column 0","status":"error"}"#]].assert_eq(str::from_utf8(output).unwrap());
	}

	#[test]
	fn first_solution() {
		check(
			include_str!("../../huub-cli/corpus/array_var_int_element.fzn.json"),
			expect![[
				r#"{"solutions":[{"idx":3,"result":4,"x":1,"y":1,"z":4}],"status":"satisfied"}"#
			]],
		);
	}

	#[test]
	fn invalid_input() {
		check(
			"{",
			expect![[
				r#"{"message":"unable to parse the input as FlatZinc JSON: EOF while parsing an object at line 1 column 1","status":"error"}"#
			]],
		);
	}

	#[test]
	fn output_literals() {
		check(
			r#"{
				"variables": {
					"b": { "type": "bool" },
					"x": { "type": "int", "domain": [[3, 3]] }
				},
				"arrays": {
					"arr": { "a": ["x", "b", 7, false, 1.5, { "set": [[1, 3], [5, 5]] }] }
				},
				"constraints": [{ "id": "bool_eq", "args": ["b", true] }],
				"output": ["x", "arr"],
				"solve": { "method": "satisfy" },
				"version": "1.0"
			}"#,
			expect![[
				r#"{"solutions":[{"arr":[3,true,7,false,1.5,{"set":[[1,3],[5,5]]}],"x":3}],"status":"satisfied"}"#
			]],
		);
	}

	#[test]
	fn unsatisfiable_during_lowering() {
		check(
			include_str!("../../huub-cli/corpus/github_417.fzn.json"),
			expect![[r#"{"solutions":[],"status":"unsatisfiable"}"#]],
		);
	}

	#[test]
	fn unsupported_constraint() {
		check(
			r#"{
				"variables": { "x": { "type": "int", "domain": [[1, 3]] } },
				"arrays": {},
				"constraints": [{ "id": "no_such_constraint", "args": ["x"] }],
				"output": ["x"],
				"solve": { "method": "satisfy" },
				"version": "1.0"
			}"#,
			expect![[
				r#"{"message":"constraint cannot be constructed using unknown identifier `no_such_constraint'","status":"error"}"#
			]],
		);
	}
}
