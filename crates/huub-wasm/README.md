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
| `huub_solve` | `(ptr: i32, len: i32, options_ptr: i32, options_len: i32) -> i32` | Solves the UTF-8 FlatZinc JSON instance in the first buffer with the UTF-8 JSON options in the second, and returns the length of the result. Empty options (`options_len` of `0`) mean the default options. |
| `huub_output_ptr` | `() -> i32` | Returns a pointer to the UTF-8 JSON result of the last `huub_solve` call. It stays valid until the next `huub_solve` call. |

The options (`timeLimitMs`, `statistics`) and the result format are described in the [`huub-json`](../huub-json/README.md) crate, which implements them: the module and a native build of `huub-json` give the same results.

A solve cannot be interrupted from the outside, because the module is single-threaded: use the time limit, or run the module in a worker that can be terminated.

## JavaScript

The `js` directory contains ES modules that work without a WASI library:

| File | Description |
| --- | --- |
| `huub.mjs` | `Huub.load(source)` compiles the module and returns a solver whose `solve(instance, options)` returns the parsed result, and `solveText` the JSON text. It provides the few WASI functions the module imports: a clock, random numbers, and standard output and error written to the console. When the module traps, the solve returns an error result and the next solve uses a new instance. It runs on the thread that calls it, in browsers, Node.js, Deno and Bun. |
| `worker.mjs` | A web worker that runs `huub.mjs`. |
| `client.mjs` | `createSolver({ wasm })` compiles the module once and returns a solver that runs it in `worker.mjs`. Solves run one at a time, in call order. An `AbortSignal` passed as the `signal` option cancels a solve: a running solve terminates the worker, and the next solve starts a new one. |
| `solve.mjs` | Node.js command line: `node solve.mjs <huub.wasm> <instance.fzn.json> [time limit in ms] [--statistics]`. |
| `test.mjs` | Tests: `node test.mjs <huub.wasm>`, or `bun test.mjs <huub.wasm>` to include `client.mjs`, which needs the web `Worker` API. |

In a browser:

```js
import { createSolver } from "./client.mjs";

const solver = await createSolver({ wasm: new URL("./huub.wasm", import.meta.url) });
const controller = new AbortController();
const result = await solver.solve(instance, { timeLimitMs: 5000, signal: controller.signal });
if (result.status === "complete" || result.status === "satisfied") {
	console.log(result.solutions.at(-1));
}
```

`wasm` is a URL, the bytes of the module, or a compiled `WebAssembly.Module`. A URL served with the `application/wasm` content type is compiled while it downloads.
