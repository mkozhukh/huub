#![doc = include_str!("../README.md")]

use std::time::{Duration, Instant};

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
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value as Json, json};

/// Options that control how an instance is solved.
///
/// As JSON, the options are an object with the optional fields
/// `timeLimitMs` and `statistics`. Unknown fields are rejected.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Options {
	/// Wall-clock limit of the whole call, from parsing the instance to the
	/// end of the search. `None` means no limit.
	///
	/// In JSON this is `timeLimitMs`, a number of milliseconds, where `0` and
	/// `null` mean no limit.
	#[serde(rename = "timeLimitMs", deserialize_with = "time_limit_ms")]
	pub time_limit: Option<Duration>,
	/// Whether the result includes a `statistics` object.
	pub statistics: bool,
}

/// Deserializes a time limit given as a number of milliseconds, where `0` and
/// `null` mean that there is no limit.
fn time_limit_ms<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Duration>, D::Error> {
	let ms = Option::<u64>::deserialize(deserializer)?;
	Ok(ms.filter(|&ms| ms != 0).map(Duration::from_millis))
}

/// Builds the result document that reports an error.
fn error_json(message: String) -> Json {
	json!({ "status": "error", "message": message })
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

/// Solves a FlatZinc JSON instance, and returns the result document described
/// in the crate documentation.
///
/// Errors are part of the result: a document with the status `"error"` and a
/// `message`.
pub fn solve(input: &[u8], options: &Options) -> Json {
	solve_instance(input, options).unwrap_or_else(error_json)
}

/// Solves a FlatZinc JSON instance with options given as JSON, and returns
/// the serialized result document.
///
/// Empty `options` mean the default options. Options that cannot be parsed
/// make the result an error document, and the instance is not solved.
///
/// This is the interface of the `huub-wasm` module.
pub fn solve_json(input: &[u8], options: &[u8]) -> String {
	let options = if options.is_empty() {
		Ok(Options::default())
	} else {
		serde_json::from_slice(options)
			.map_err(|err| format!("unable to parse the options as JSON: {err}"))
	};
	match options {
		Ok(options) => solve(input, &options),
		Err(message) => error_json(message),
	}
	.to_string()
}

/// Solves a FlatZinc JSON instance, and returns the result object, or a
/// message describing why the instance could not be solved.
fn solve_instance(input: &[u8], options: &Options) -> Result<Json, String> {
	let start = Instant::now();
	let fzn: FlatZinc<FznIdent> = serde_json::from_slice(input)
		.map_err(|err| format!("unable to parse the input as FlatZinc JSON: {err}"))?;

	let (mut slv, meta): (Solver, _) = match fzn.lower().to_solver() {
		// A conflict during lowering proves that the instance is unsatisfiable.
		Err(FlatZincError::ReformulationError(
			LoweringError::Simplification(_) | LoweringError::Lowering(_),
		)) => {
			let mut result = Map::new();
			let _ = result.insert("status".to_owned(), "unsatisfiable".into());
			let _ = result.insert("solutions".to_owned(), Json::Array(Vec::new()));
			if options.statistics {
				let _ = result.insert(
					"statistics".to_owned(),
					json!({ "initTime": start.elapsed().as_secs_f64() }),
				);
			}
			return Ok(result.into());
		}
		Err(err) => return Err(err.to_string()),
		Ok(lowered) => lowered,
	};

	let mut statistics = Map::new();
	if options.statistics {
		let init = slv.init_statistics();
		for (name, value) in [
			("boolDecisions", Json::from(init.bool_decisions)),
			("intDecisions", init.int_decisions.into()),
			("propagators", init.propagators.into()),
			("extractedViews", meta.stats.extracted_views.into()),
			("initTime", start.elapsed().as_secs_f64().into()),
		] {
			let _ = statistics.insert(name.to_owned(), value);
		}
	}

	// A deadline that cannot be represented is so far away that it is
	// equivalent to having no time limit.
	if let Some(deadline) = options
		.time_limit
		.and_then(|limit| start.checked_add(limit))
	{
		slv.set_terminate_callback(Some(move || {
			if Instant::now() >= deadline {
				TerminationSignal::Terminate
			} else {
				TerminationSignal::Continue
			}
		}));
	}

	let start_solve = Instant::now();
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

	if options.statistics {
		let stats = slv.solver_statistics();
		for (name, value) in [
			("solveTime", Json::from(start_solve.elapsed().as_secs_f64())),
			("failures", stats.conflicts.into()),
			("restarts", stats.restarts.into()),
			("peakDepth", stats.peak_depth.into()),
			("cpPropagatorCalls", stats.cp_propagator_calls.into()),
			("satSearchDirectives", stats.sat_search_directives.into()),
			("userSearchDirectives", stats.user_search_directives.into()),
			("eagerLiterals", stats.eager_literals.into()),
			("lazyLiterals", stats.lazy_literals.into()),
		] {
			let _ = statistics.insert(name.to_owned(), value);
		}
	}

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
	if options.statistics {
		let _ = result.insert("statistics".to_owned(), statistics.into());
	}
	Ok(result.into())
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

/// Converts the value of a decision in a solution to JSON.
fn value_json(value: Value) -> Json {
	match value {
		Value::Bool(b) => b.into(),
		Value::Int(i) => i.into(),
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use expect_test::{Expect, expect};
	use serde_json::Value as Json;

	use crate::{Options, solve, solve_json};

	/// Checks the JSON document produced for a FlatZinc JSON instance with the
	/// default options.
	fn check(input: &str, expected: Expect) {
		expected.assert_eq(&solve_json(input.as_bytes(), b""));
	}

	/// Returns the names of the fields of the `statistics` object of a result.
	fn statistics_fields(result: &Json) -> Vec<&str> {
		result["statistics"]
			.as_object()
			.expect("the result has statistics")
			.keys()
			.map(String::as_str)
			.collect()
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
	fn invalid_options() {
		let input = include_bytes!("../../huub-cli/corpus/array_var_int_element.fzn.json");
		expect![[
			r#"{"message":"unable to parse the options as JSON: unknown field `timeLimit`, expected `timeLimitMs` or `statistics` at line 1 column 12","status":"error"}"#
		]]
		.assert_eq(&solve_json(input, br#"{"timeLimit":5}"#));
		expect![[
			r#"{"message":"unable to parse the options as JSON: invalid value: integer `-1`, expected u64 at line 1 column 17","status":"error"}"#
		]]
		.assert_eq(&solve_json(input, br#"{"timeLimitMs":-1}"#));
	}

	#[test]
	fn options_from_json() {
		let parse = |json: &str| serde_json::from_str::<Options>(json).unwrap();
		assert_eq!(parse("{}"), Options::default());
		assert_eq!(parse(r#"{"timeLimitMs":0}"#).time_limit, None);
		assert_eq!(parse(r#"{"timeLimitMs":null}"#).time_limit, None);
		assert_eq!(
			parse(r#"{"timeLimitMs":1500,"statistics":true}"#),
			Options {
				time_limit: Some(Duration::from_millis(1500)),
				statistics: true,
			}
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
	fn statistics_of_solve() {
		let options = Options {
			statistics: true,
			..Options::default()
		};
		let result = solve(
			include_bytes!("../../huub-cli/corpus/assume_minimize_boundary.fzn.json"),
			&options,
		);
		assert_eq!(result["status"], "complete");
		expect![[
			r#"["boolDecisions", "cpPropagatorCalls", "eagerLiterals", "extractedViews", "failures", "initTime", "intDecisions", "lazyLiterals", "peakDepth", "propagators", "restarts", "satSearchDirectives", "solveTime", "userSearchDirectives"]"#
		]]
		.assert_eq(&format!("{:?}", statistics_fields(&result)));
	}

	#[test]
	fn statistics_of_unsatisfiable_lowering() {
		let options = Options {
			statistics: true,
			..Options::default()
		};
		let result = solve(
			include_bytes!("../../huub-cli/corpus/github_417.fzn.json"),
			&options,
		);
		assert_eq!(result["status"], "unsatisfiable");
		assert_eq!(statistics_fields(&result), ["initTime"]);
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
