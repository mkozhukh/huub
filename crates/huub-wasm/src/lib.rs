#![doc = include_str!("../README.md")]

use std::{
	mem::MaybeUninit,
	ptr, slice,
	sync::{Mutex, PoisonError},
};

/// Result of the last [`huub_solve`] call, which the host reads through
/// [`huub_output_ptr`].
static OUTPUT: Mutex<String> = Mutex::new(String::new());

/// Returns the `len` bytes at `ptr` as a slice.
///
/// # Safety
///
/// Unless `len` is zero, `ptr` must point to `len` initialized bytes that are
/// not modified while the slice is in use.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
	// `slice::from_raw_parts` requires a non-null pointer even for an empty
	// slice, which hosts do not necessarily provide for empty input.
	if len == 0 {
		&[]
	} else {
		// SAFETY: The caller guarantees that `ptr` points to `len` initialized
		// bytes that are not modified while the slice is in use.
		unsafe { slice::from_raw_parts(ptr, len) }
	}
}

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

/// Solves the UTF-8 encoded FlatZinc JSON instance of `len` bytes at `ptr`
/// with the UTF-8 encoded JSON options of `options_len` bytes at
/// `options_ptr`, and returns the length of the JSON result, which can be read
/// through [`huub_output_ptr`].
///
/// Empty options mean the default options. The options and the result are
/// described in the documentation of the `huub-json` crate.
///
/// # Safety
///
/// Unless `len` is zero, `ptr` must point to `len` initialized bytes that are
/// not modified during the call, and likewise for `options_ptr` and
/// `options_len`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn huub_solve(
	ptr: *const u8,
	len: usize,
	options_ptr: *const u8,
	options_len: usize,
) -> usize {
	// SAFETY: The caller guarantees that both buffers are valid for the call.
	let (input, options) = unsafe { (bytes(ptr, len), bytes(options_ptr, options_len)) };
	let result = huub_json::solve_json(input, options);
	let mut output = OUTPUT.lock().unwrap_or_else(PoisonError::into_inner);
	*output = result;
	output.len()
}

#[cfg(test)]
mod tests {
	use std::{ptr, slice, str};

	use expect_test::expect;

	use crate::{huub_alloc, huub_free, huub_output_ptr, huub_solve};

	/// Copies `bytes` into a buffer allocated by [`huub_alloc`].
	fn alloc_copy(bytes: &[u8]) -> *mut u8 {
		let ptr = huub_alloc(bytes.len());
		// SAFETY: `ptr` points to a fresh allocation of `bytes.len()` bytes.
		unsafe { ptr.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
		ptr
	}

	/// Returns the result of the last [`huub_solve`] call, which returned
	/// `len`.
	fn output(len: usize) -> &'static str {
		// SAFETY: `huub_output_ptr` points to the `len` bytes of the result of
		// the last `huub_solve` call, which the caller does not repeat while
		// the slice is in use.
		str::from_utf8(unsafe { slice::from_raw_parts(huub_output_ptr(), len) }).unwrap()
	}

	#[test]
	fn exported_functions() {
		// The exported functions share a global result buffer, so all cases
		// that use them are part of a single test, which ensures that no
		// concurrently running test overwrites the result before it is read.
		let input = include_bytes!("../../huub-cli/corpus/github_417.fzn.json");
		let ptr = alloc_copy(input);
		// SAFETY: `ptr` points to `input.len()` initialized bytes, and empty
		// options do not require a valid pointer.
		let len = unsafe { huub_solve(ptr, input.len(), ptr::null(), 0) };
		expect![[r#"{"solutions":[],"status":"unsatisfiable"}"#]].assert_eq(output(len));

		let options = br#"{"timeLimitMs":1000,"statistics":true}"#;
		let options_ptr = alloc_copy(options);
		// SAFETY: Both pointers point to initialized buffers of the given
		// lengths.
		let len = unsafe { huub_solve(ptr, input.len(), options_ptr, options.len()) };
		assert!(output(len).contains(r#""statistics":{"initTime":"#));
		// SAFETY: Both pointers were returned by `huub_alloc` for these lengths.
		unsafe {
			huub_free(ptr, input.len());
			huub_free(options_ptr, options.len());
		};

		// SAFETY: Empty input does not require a valid pointer.
		let len = unsafe { huub_solve(ptr::null(), 0, ptr::null(), 0) };
		expect![[r#"{"message":"unable to parse the input as FlatZinc JSON: EOF while parsing a value at line 1 column 0","status":"error"}"#]].assert_eq(output(len));
	}
}
