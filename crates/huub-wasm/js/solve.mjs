// Solves a FlatZinc JSON instance using the Huub WebAssembly module, and prints
// the JSON result.
//
// Usage: node solve.mjs <huub.wasm> <instance.fzn.json> [time limit in ms]

import { readFile } from "node:fs/promises";
import { WASI } from "node:wasi";

const [wasmPath, instancePath, timeLimitArg = "0"] = process.argv.slice(2);
const timeLimit = Number(timeLimitArg);
if (!wasmPath || !instancePath || !Number.isInteger(timeLimit) || timeLimit < 0 || timeLimit > 0xffffffff) {
	console.error("usage: node solve.mjs <huub.wasm> <instance.fzn.json> [time limit in ms]");
	process.exit(2);
}

const wasi = new WASI({ version: "preview1" });
const module = await WebAssembly.compile(await readFile(wasmPath));
const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
// Runs the static constructors of the module, which must happen before any
// other export is called.
wasi.initialize(instance);
const { memory, huub_alloc, huub_free, huub_solve, huub_output_ptr } = instance.exports;

// Pointers and lengths are unsigned, but WebAssembly returns `i32` values to
// JavaScript as signed numbers, so they are converted with `>>> 0`.
const input = await readFile(instancePath);
const ptr = huub_alloc(input.length) >>> 0;
new Uint8Array(memory.buffer, ptr, input.length).set(input);
const len = huub_solve(ptr, input.length, timeLimit) >>> 0;
huub_free(ptr, input.length);
// `memory.buffer` is read again, because solving may grow the memory, which
// detaches views of the old buffer.
const output = new Uint8Array(memory.buffer, huub_output_ptr() >>> 0, len);
console.log(new TextDecoder().decode(output));
