// Web worker that runs the Huub solver off the main thread. Use it through
// `client.mjs`, which defines the messages below.
//
// Requests: `{ id, type: "init", module }` with a compiled
// `WebAssembly.Module`, then `{ id, type: "solve", instance, options }`.
// Replies: `{ id, type: "ready" }`, `{ id, type: "result", text }` with the
// result as JSON text, or `{ id, type: "error", message }` when the request
// itself failed. A solve that fails is not an error: its result has the
// status `"error"`.

import { Huub } from "./huub.mjs";

/** @type {Huub | null} */
let huub = null;

self.onmessage = async ({ data }) => {
	const { id, type } = data;
	try {
		if (type === "init") {
			huub = await Huub.load(data.module);
			self.postMessage({ id, type: "ready" });
		} else if (type === "solve") {
			if (huub === null) {
				throw new Error("the worker was not initialized");
			}
			const text = await huub.solveText(data.instance, data.options);
			self.postMessage({ id, type: "result", text });
		} else {
			throw new Error(`unknown request type: ${type}`);
		}
	} catch (err) {
		self.postMessage({ id, type: "error", message: String(err?.message ?? err) });
	}
};
