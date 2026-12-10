// Solves a FlatZinc JSON instance using the Huub WebAssembly module, and prints
// the JSON result.
//
// Usage: node solve.mjs <huub.wasm> <instance.fzn.json> [time limit in ms] [--statistics]

import { readFile } from "node:fs/promises";

import { Huub } from "./huub.mjs";

const args = process.argv.slice(2);
const statistics = args.includes("--statistics");
const [wasmPath, instancePath, timeLimitArg = "0"] = args.filter((arg) => arg !== "--statistics");
const timeLimit = Number(timeLimitArg);
if (!wasmPath || !instancePath || !Number.isSafeInteger(timeLimit) || timeLimit < 0) {
	console.error("usage: node solve.mjs <huub.wasm> <instance.fzn.json> [time limit in ms] [--statistics]");
	process.exit(2);
}

const huub = await Huub.load(await readFile(wasmPath));
console.log(await huub.solveText(await readFile(instancePath), { timeLimitMs: timeLimit, statistics }));
