// Runs the Huub solver in a web worker, so that a solve does not block the
// calling thread and can be cancelled.
//
//   import { createSolver } from "./client.mjs";
//   const solver = await createSolver({ wasm: new URL("./huub.wasm", import.meta.url) });
//   const result = await solver.solve(instance, { timeLimitMs: 5000, signal });
//
// A running solve cannot be interrupted inside the module, so cancelling it
// terminates the worker; the next solve starts a new one from the module that
// was compiled once by `createSolver`.

import { compileHuub } from "./huub.mjs";

/** Creates the error a cancelled solve is rejected with. */
function abortError(signal) {
	return signal?.reason ?? new DOMException("the solve was aborted", "AbortError");
}

/**
 * Options of `HuubSolver.solve`: the solve options of the `huub-json` crate,
 * and a signal that cancels the solve.
 *
 * @typedef {import("./huub.mjs").SolveOptions & { signal?: AbortSignal }} ClientSolveOptions
 */

/** The Huub solver running in a web worker. Solves run one at a time, in call order. */
export class HuubSolver {
	#module;
	#workerUrl;
	/** @type {Worker | null} */
	#worker = null;
	/** Resolves once the current worker is initialized. */
	#ready = null;
	/** Requests sent to the current worker, by id. */
	#pending = new Map();
	#nextId = 1;
	/** Settles when the last queued solve has finished. */
	#queue = Promise.resolve();

	/**
	 * @param {WebAssembly.Module} module The compiled Huub module.
	 * @param {URL | string} workerUrl The URL of `worker.mjs`.
	 */
	constructor(module, workerUrl) {
		this.#module = module;
		this.#workerUrl = workerUrl;
	}

	/** Sends a request to the current worker, and returns a promise of the reply. */
	#request(message) {
		const id = this.#nextId++;
		return new Promise((resolve, reject) => {
			this.#pending.set(id, { resolve, reject });
			this.#worker.postMessage({ id, ...message });
		});
	}

	/** Starts a worker unless one is running, and returns a promise that it is ready. */
	#start() {
		if (this.#worker === null) {
			const worker = new Worker(this.#workerUrl, { type: "module" });
			worker.onmessage = ({ data }) => {
				const request = this.#pending.get(data.id);
				if (request === undefined) {
					return;
				}
				this.#pending.delete(data.id);
				if (data.type === "error") {
					request.reject(new Error(data.message));
				} else {
					request.resolve(data);
				}
			};
			worker.onerror = (event) => {
				event.preventDefault?.();
				this.#stop(new Error(`the solver worker failed: ${event.message ?? "unknown error"}`));
			};
			this.#worker = worker;
			this.#ready = this.#request({ type: "init", module: this.#module });
		}
		return this.#ready;
	}

	/** Terminates the current worker, and rejects its pending requests with `reason`. */
	#stop(reason) {
		this.#worker?.terminate();
		this.#worker = null;
		this.#ready = null;
		const pending = [...this.#pending.values()];
		this.#pending.clear();
		for (const request of pending) {
			request.reject(reason);
		}
	}

	/** Runs one solve on the worker, starting the worker when needed. */
	async #run(instance, options) {
		const { signal, ...solveOptions } = options;
		if (signal?.aborted) {
			throw abortError(signal);
		}
		const onAbort = () => this.#stop(abortError(signal));
		signal?.addEventListener("abort", onAbort, { once: true });
		try {
			await this.#start();
			const reply = await this.#request({ type: "solve", instance, options: solveOptions });
			return reply.text;
		} finally {
			signal?.removeEventListener("abort", onAbort);
		}
	}

	/**
	 * Solves a FlatZinc JSON instance, and returns the result as JSON text.
	 *
	 * @param {string | object} instance The instance as JSON text or as an object.
	 * @param {ClientSolveOptions} [options]
	 * @returns {Promise<string>}
	 */
	solveText(instance, options = {}) {
		const run = () => this.#run(instance, options);
		const queued = this.#queue.then(run, run);
		this.#queue = queued.catch(() => {});
		const { signal } = options;
		if (signal === undefined) {
			return queued;
		}
		// A solve that is cancelled while it waits for its turn is rejected
		// at once; when its turn comes, `#run` sees the signal and skips it.
		return new Promise((resolve, reject) => {
			const onAbort = () => reject(abortError(signal));
			if (signal.aborted) {
				onAbort();
			} else {
				signal.addEventListener("abort", onAbort, { once: true });
			}
			queued.then(resolve, reject).finally(() => signal.removeEventListener("abort", onAbort));
		});
	}

	/**
	 * Solves a FlatZinc JSON instance, and returns the parsed result.
	 *
	 * @param {string | object} instance The instance as JSON text or as an object.
	 * @param {ClientSolveOptions} [options]
	 * @returns {Promise<object>}
	 */
	async solve(instance, options = {}) {
		return JSON.parse(await this.solveText(instance, options));
	}

	/**
	 * Terminates the worker. Pending solves are rejected; a later solve starts
	 * a new worker.
	 */
	terminate() {
		this.#stop(new DOMException("the solver was terminated", "AbortError"));
	}
}

/**
 * Compiles the Huub module once, and creates a solver that runs it in a web
 * worker.
 *
 * @param {object} options
 * @param {Parameters<typeof compileHuub>[0]} options.wasm
 *   A compiled module, the bytes of `huub.wasm`, or the URL to fetch it from.
 * @param {URL | string} [options.workerUrl] The URL of `worker.mjs`, by default
 *   next to this file.
 * @returns {Promise<HuubSolver>}
 */
export async function createSolver({ wasm, workerUrl = new URL("./worker.mjs", import.meta.url) }) {
	return new HuubSolver(await compileHuub(wasm), workerUrl);
}
