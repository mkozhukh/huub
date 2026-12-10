// Tests of the JavaScript interface of the Huub WebAssembly module.
//
// Usage: node test.mjs <huub.wasm>   (loader and WASI implementation)
//        bun test.mjs <huub.wasm>    (also the worker client, which needs the
//                                     web `Worker` API that Node lacks)

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

import { Huub } from "./huub.mjs";

const wasmPath = process.argv[2];
if (!wasmPath) {
	console.error("usage: node test.mjs <huub.wasm>");
	process.exit(2);
}
const wasm = await readFile(wasmPath);
const corpus = (name) => readFile(new URL(`../../huub-cli/corpus/${name}.fzn.json`, import.meta.url), "utf8");

/**
 * A resource-constrained project scheduling instance: `n` tasks with random
 * durations and demands on three resources, random precedences, and the
 * makespan to minimize. Deterministic for a given `seed`.
 */
function rcpsp(n, seed = 1) {
	let state = seed;
	const random = (max) => {
		state = (state * 1103515245 + 12345) % 2147483648;
		return state % max;
	};
	const capacity = [4, 5, 6];
	const durations = Array.from({ length: n }, () => 1 + random(10));
	const horizon = durations.reduce((a, b) => a + b, 0);
	const starts = durations.map((_, i) => `s${i}`);
	const variables = { makespan: { type: "int", domain: [[0, horizon]] } };
	for (const s of starts) {
		variables[s] = { type: "int", domain: [[0, horizon]] };
	}
	const constraints = [];
	for (let j = 1; j < n; j++) {
		for (let k = 0; k < 2; k++) {
			const i = random(j);
			constraints.push({ id: "int_lin_le", args: [[1, -1], [starts[i], starts[j]], -durations[i]] });
		}
	}
	for (let i = 0; i < n; i++) {
		constraints.push({ id: "int_lin_le", args: [[1, -1], [starts[i], "makespan"], -durations[i]] });
	}
	for (const cap of capacity) {
		const demands = durations.map(() => random(cap + 1));
		constraints.push({ id: "huub_cumulative", args: [starts, durations, demands, cap] });
	}
	return {
		variables,
		arrays: { starts: { a: starts } },
		constraints,
		output: ["makespan", "starts"],
		solve: { method: "minimize", objective: "makespan" },
		version: "1.0",
	};
}

const tests = [];
const test = (name, fn) => tests.push({ name, fn });

test("corpus results equal the native ones", async () => {
	const huub = await Huub.load(wasm);
	// The expected results are those of the `huub-json` tests.
	assert.equal(
		await huub.solveText(await corpus("assume_minimize_boundary")),
		'{"core":["a","x < 2"],"objective":2,"solutions":[{"a":true,"x":2}],"status":"complete"}',
	);
	assert.equal(await huub.solveText(await corpus("github_417")), '{"solutions":[],"status":"unsatisfiable"}');
	assert.equal(
		await huub.solveText(await corpus("array_var_int_element")),
		'{"solutions":[{"idx":3,"result":4,"x":1,"y":1,"z":4}],"status":"satisfied"}',
	);
});

test("instances and options are accepted as text, objects and bytes", async () => {
	const huub = await Huub.load(wasm);
	const text = await corpus("array_var_int_element");
	const expected = await huub.solveText(text);
	assert.equal(await huub.solveText(JSON.parse(text)), expected);
	assert.equal(await huub.solveText(new TextEncoder().encode(text), "{}"), expected);
	const result = await huub.solve(text, { statistics: true });
	assert.equal(result.status, "satisfied");
	assert.equal(typeof result.statistics.solveTime, "number");
});

test("errors are results", async () => {
	const huub = await Huub.load(wasm);
	assert.deepEqual(await huub.solve("{"), {
		status: "error",
		message: "unable to parse the input as FlatZinc JSON: EOF while parsing an object at line 1 column 1",
	});
	const result = await huub.solve(await corpus("github_417"), { timeLimit: 5 });
	assert.equal(result.status, "error");
	assert.match(result.message, /unknown field `timeLimit`/);
});

test("optimization finds a schedule that satisfies the instance", async () => {
	const huub = await Huub.load(wasm);
	const instance = rcpsp(30);
	const result = await huub.solve(instance, { timeLimitMs: 10_000 });
	assert.ok(["complete", "satisfied"].includes(result.status), result.status);
	const best = result.solutions.at(-1);
	assert.equal(best.makespan, result.objective);
	const start = Object.fromEntries(instance.arrays.starts.a.map((name, i) => [name, best.starts[i]]));
	start.makespan = best.makespan;
	for (const { id, args } of instance.constraints) {
		if (id === "int_lin_le") {
			const [coefficients, names, bound] = args;
			const sum = coefficients.reduce((acc, c, i) => acc + c * start[names[i]], 0);
			assert.ok(sum <= bound, `${names} violates its precedence`);
		} else {
			const [names, durations, demands, capacity] = args;
			for (let t = 0; t < best.makespan; t++) {
				const load = names.reduce(
					(acc, name, i) => acc + (start[name] <= t && t < start[name] + durations[i] ? demands[i] : 0),
					0,
				);
				assert.ok(load <= capacity, `capacity ${capacity} exceeded at ${t}`);
			}
		}
	}
});

test("the time limit ends a long search", async () => {
	const huub = await Huub.load(wasm);
	const begin = performance.now();
	const result = await huub.solve(rcpsp(400, 7), { timeLimitMs: 300, statistics: true });
	const elapsed = performance.now() - begin;
	assert.ok(["satisfied", "unknown"].includes(result.status), result.status);
	assert.ok(elapsed < 3000, `took ${elapsed} ms`);
	assert.ok(result.statistics.initTime + result.statistics.solveTime < 1.5);
});

test("a crashed instance is replaced", async () => {
	// Huub itself reports bad input as results, so a stub module with the same
	// exports stands in for a crash:
	//
	// (module
	//   (memory (export "memory") 1)
	//   (global $broken (mut i32) (i32.const 0))
	//   (func (export "huub_alloc") (param i32) (result i32) (i32.const 1024))
	//   (func (export "huub_free") (param i32 i32))
	//   (func (export "huub_output_ptr") (result i32) (i32.const 0))
	//   (func (export "huub_solve") (param i32 i32 i32 i32) (result i32)
	//     (if (global.get $broken) (then (return (i32.const 99))))
	//     (if (i32.eq (local.get 1) (i32.const 1))
	//       (then (global.set $broken (i32.const 1)) (unreachable)))
	//     (i32.const 0)))
	//
	// It traps on a one-byte input, and an instance that trapped returns 99
	// bytes from then on: an empty result shows that a new instance ran.
	const stub = Uint8Array.from(
		atob(
			"AGFzbQEAAAABFwRgAX8Bf2ACf38AYAABf2AEf39/fwF/AwUEAAECAwUDAQABBgYBfwFBAAsHQgUGbWVtb3J5AgAKaHV1Yl9hbGxvYwAACWh1dWJfZnJlZQABD2h1dWJfb3V0cHV0X3B0cgACCmh1dWJfc29sdmUAAwoqBAUAQYAICwIACwQAQQALGgAjAARAQeMADwsgAUEBRgRAQQEkAAALQQAL",
		),
		(c) => c.charCodeAt(0),
	);
	const huub = await Huub.load(stub);
	const crashed = await huub.solve("x");
	assert.equal(crashed.status, "error");
	assert.match(crashed.message, /^the solver crashed: /);
	assert.equal(await huub.solveText("{}"), "");
});

if (typeof Worker === "function") {
	const { createSolver } = await import("./client.mjs");

	test("worker: solves run in order", async () => {
		const solver = await createSolver({ wasm });
		try {
			const results = await Promise.all([
				solver.solveText(await corpus("github_417")),
				solver.solve(rcpsp(20), { timeLimitMs: 5000 }),
				solver.solveText("{"),
			]);
			assert.equal(results[0], '{"solutions":[],"status":"unsatisfiable"}');
			assert.ok(["complete", "satisfied"].includes(results[1].status));
			assert.equal(JSON.parse(results[2]).status, "error");
		} finally {
			solver.terminate();
		}
	});

	test("worker: an aborted solve is cancelled and the next one still runs", async () => {
		const solver = await createSolver({ wasm });
		try {
			const controller = new AbortController();
			const running = solver.solve(rcpsp(400, 7), { signal: controller.signal });
			const queued = solver.solve(rcpsp(400, 7), { signal: controller.signal });
			const after = solver.solveText(await corpus("github_417"));
			setTimeout(() => controller.abort(), 200);
			const begin = performance.now();
			await assert.rejects(running, { name: "AbortError" });
			await assert.rejects(queued, { name: "AbortError" });
			assert.ok(performance.now() - begin < 2000);
			assert.equal(await after, '{"solutions":[],"status":"unsatisfiable"}');
			await assert.rejects(solver.solve("{}", { signal: AbortSignal.abort() }), { name: "AbortError" });
		} finally {
			solver.terminate();
		}
	});
}

let failed = 0;
for (const { name, fn } of tests) {
	try {
		await fn();
		console.log(`ok   ${name}`);
	} catch (err) {
		failed++;
		console.log(`FAIL ${name}\n${err.stack}`);
	}
}
console.log(`${tests.length - failed} passed, ${failed} failed`);
process.exit(failed === 0 ? 0 : 1);
