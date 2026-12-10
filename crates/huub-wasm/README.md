# Huub for WebAssembly

This crate builds the Huub solver as a WebAssembly module for the `wasm32-wasip1` target.
The module accepts a [FlatZinc JSON](https://docs.minizinc.dev/en/stable/json-format.html) instance and returns the outcome of solving it as a JSON document.

## Building

The module embeds CaDiCaL, which is written in C++, so it is built with [wasi-sdk](https://github.com/WebAssembly/wasi-sdk) rather than with plain `cargo build`.
The build also uses `wasm-opt` from [Binaryen](https://github.com/WebAssembly/binaryen) to make the module smaller.

```sh
rustup target add wasm32-wasip1
WASI_SDK_PATH=/path/to/wasi-sdk cargo xtask wasm
```

This writes the module to `target/wasm/huub.wasm`.
Run `cargo xtask wasm --help` to see how to pass the tool locations explicitly, or to skip `wasm-opt`.

CaDiCaL uses some POSIX APIs that WASI does not provide.
The `wasi-compat` directory contains stubs for them, which `cargo xtask wasm` injects through the C and C++ compiler flags, so that the CaDiCaL sources are compiled unmodified.
The stubs were written for the CaDiCaL version vendored by the exact `pindakaas-cadical` version pinned in the workspace manifest.

## Using the module

The module is a WASI "reactor": the host instantiates it with a WASI implementation, calls the exported `_initialize` function once, and then calls the functions below.
All pointers and lengths are byte offsets and byte counts in the module's exported memory.

| Export | Signature | Description |
| --- | --- | --- |
| `huub_alloc` | `(len: i32) -> i32` | Allocates a buffer of `len` bytes and returns its pointer. |
| `huub_free` | `(ptr: i32, len: i32)` | Frees a buffer returned by `huub_alloc(len)`. |
| `huub_solve` | `(ptr: i32, len: i32, time_limit_ms: i32) -> i32` | Solves the UTF-8 FlatZinc JSON instance in the given buffer, and returns the length of the result. A time limit of `0` means no limit. |
| `huub_output_ptr` | `() -> i32` | Returns a pointer to the UTF-8 JSON result of the last `huub_solve` call. It stays valid until the next `huub_solve` call. |

`time_limit_ms` is an unsigned 32-bit integer.
A solve cannot be interrupted from the outside, because the module is single-threaded: use the time limit, or run the module in a worker that can be terminated.
The `js/solve.mjs` script shows how to use the module from Node.js.

## Result format

```json
{
  "status": "complete",
  "solutions": [{ "a": true, "x": 2 }],
  "objective": 2,
  "core": ["a", "x < 2"]
}
```

- `status` is one of the following:
  - `"satisfied"`: a solution was found, but the search was not exhausted.
  - `"complete"`: the search was exhausted, so the last solution of an optimization problem is optimal.
  - `"unsatisfiable"`: the instance has no solution.
  - `"unknown"`: the time limit was reached before any of the above was established.
  - `"error"`: the instance could not be solved; `message` describes why, and no other fields are present.
- `solutions` lists the solutions in the order in which they were found.
  For a satisfaction problem this is the first solution found; for an optimization problem it is every improving solution, so the last one is the best.
  Each solution maps the names in the instance's `output` list to their values, using JSON booleans and numbers, arrays for output arrays, and `{ "set": [[min, max], ...] }` for set literals.
  Note that JavaScript's `JSON.parse` cannot represent integers outside ±2<sup>53</sup> exactly.
- `objective` is the objective value of the best solution, and is only present for optimization problems with a solution.
- `core` is only present when the instance uses `huub_assume` constraints, and the solver either proved the instance unsatisfiable or proved a solution optimal.
  It lists the assumptions responsible, followed by the objective bound when a solution was proven optimal, in the same form as the `%%%mzn-core` line of the `huub` command-line interface.
