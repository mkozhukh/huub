// Loads the Huub WebAssembly module and solves FlatZinc JSON instances with it.
//
// Works in browsers (main thread or worker), Node.js, Deno and Bun: the module
// only needs the minimal WASI implementation below, so no WASI library is
// required. The module is single-threaded and a solve blocks the thread it
// runs on: in a browser, call it from a worker (see `worker.mjs` and
// `client.mjs`).

/** WASI error numbers used by the implementation below. */
const ERRNO_SUCCESS = 0;
const ERRNO_BADF = 8;
const ERRNO_INVAL = 28;
const ERRNO_NOSYS = 52;
const ERRNO_SPIPE = 70;
const ERRNO_NOTCAPABLE = 76;
/** WASI file type of the standard streams. */
const FILETYPE_CHARACTER_DEVICE = 2;
/** Largest number of bytes `crypto.getRandomValues` fills in one call. */
const RANDOM_CHUNK = 65536;

/** Thrown when the module calls `proc_exit`, which ends the instance. */
export class WasiExit extends Error {
	constructor(code) {
		super(`the solver exited with code ${code}`);
		this.name = "WasiExit";
		this.code = code;
	}
}

/**
 * Compiles the Huub WebAssembly module.
 *
 * @param {WebAssembly.Module | ArrayBuffer | ArrayBufferView | URL | string} source
 *   A compiled module, the bytes of `huub.wasm`, or the URL to fetch it from.
 * @returns {Promise<WebAssembly.Module>}
 */
export async function compileHuub(source) {
	if (source instanceof WebAssembly.Module) {
		return source;
	}
	if (source instanceof ArrayBuffer || ArrayBuffer.isView(source)) {
		return WebAssembly.compile(source);
	}
	const response = await fetch(source);
	if (!response.ok) {
		throw new Error(`unable to fetch ${source}: ${response.status} ${response.statusText}`);
	}
	// Streaming compilation requires the `application/wasm` content type.
	if (typeof WebAssembly.compileStreaming === "function" &&
		response.headers.get("content-type")?.startsWith("application/wasm")) {
		return WebAssembly.compileStreaming(response);
	}
	return WebAssembly.compile(await response.arrayBuffer());
}

/**
 * Creates the `wasi_snapshot_preview1` imports of the module: a clock, random
 * numbers, standard output and error written to the console, and no
 * environment, arguments or file system.
 *
 * @param {() => WebAssembly.Memory} memory Returns the memory of the instance.
 */
function wasiImports(memory) {
	const view = () => new DataView(memory().buffer);
	const bytes = (ptr, len) => new Uint8Array(memory().buffer, ptr, len);
	const isStdio = (fd) => fd >= 0 && fd <= 2;
	// Text written to standard output and error, up to the last line break.
	const pending = ["", "", ""];
	const decoder = new TextDecoder();
	const writeStdio = (fd, text) => {
		const lines = (pending[fd] + text).split("\n");
		pending[fd] = lines.pop();
		for (const line of lines) {
			(fd === 2 ? console.error : console.log)(line);
		}
	};
	return {
		args_get: () => ERRNO_SUCCESS,
		args_sizes_get: (countPtr, sizePtr) => {
			view().setUint32(countPtr, 0, true);
			view().setUint32(sizePtr, 0, true);
			return ERRNO_SUCCESS;
		},
		environ_get: () => ERRNO_SUCCESS,
		environ_sizes_get: (countPtr, sizePtr) => {
			view().setUint32(countPtr, 0, true);
			view().setUint32(sizePtr, 0, true);
			return ERRNO_SUCCESS;
		},
		clock_res_get: (_id, resolutionPtr) => {
			view().setBigUint64(resolutionPtr, 1000n, true);
			return ERRNO_SUCCESS;
		},
		clock_time_get: (id, _precision, timePtr) => {
			let nanos;
			if (id === 0) {
				// Realtime clock.
				nanos = BigInt(Date.now()) * 1_000_000n;
			} else if (id >= 1 && id <= 3) {
				// The monotonic clock, and the process and thread CPU time
				// clocks, which are approximated by the monotonic clock.
				nanos = BigInt(Math.round(performance.now() * 1_000_000));
			} else {
				return ERRNO_INVAL;
			}
			view().setBigUint64(timePtr, nanos, true);
			return ERRNO_SUCCESS;
		},
		random_get: (ptr, len) => {
			for (let offset = 0; offset < len; offset += RANDOM_CHUNK) {
				crypto.getRandomValues(bytes(ptr + offset, Math.min(RANDOM_CHUNK, len - offset)));
			}
			return ERRNO_SUCCESS;
		},
		fd_close: (fd) => (isStdio(fd) ? ERRNO_SUCCESS : ERRNO_BADF),
		fd_fdstat_get: (fd, statPtr) => {
			if (!isStdio(fd)) {
				return ERRNO_BADF;
			}
			bytes(statPtr, 24).fill(0);
			view().setUint8(statPtr, FILETYPE_CHARACTER_DEVICE);
			// All rights, base and inheriting.
			view().setBigUint64(statPtr + 8, 0xffff_ffff_ffff_ffffn, true);
			view().setBigUint64(statPtr + 16, 0xffff_ffff_ffff_ffffn, true);
			return ERRNO_SUCCESS;
		},
		fd_fdstat_set_flags: (fd) => (isStdio(fd) ? ERRNO_NOSYS : ERRNO_BADF),
		fd_filestat_get: (fd, statPtr) => {
			if (!isStdio(fd)) {
				return ERRNO_BADF;
			}
			bytes(statPtr, 64).fill(0);
			view().setUint8(statPtr + 16, FILETYPE_CHARACTER_DEVICE);
			return ERRNO_SUCCESS;
		},
		// No directories are preopened: the first descriptor after the
		// standard streams already does not exist.
		fd_prestat_get: () => ERRNO_BADF,
		fd_prestat_dir_name: () => ERRNO_BADF,
		fd_read: (fd, _iovs, _iovsLen, nreadPtr) => {
			if (!isStdio(fd)) {
				return ERRNO_BADF;
			}
			// Standard input is empty.
			view().setUint32(nreadPtr, 0, true);
			return ERRNO_SUCCESS;
		},
		fd_seek: (fd) => (isStdio(fd) ? ERRNO_SPIPE : ERRNO_BADF),
		fd_write: (fd, iovs, iovsLen, nwrittenPtr) => {
			if (fd !== 1 && fd !== 2) {
				return ERRNO_BADF;
			}
			let written = 0;
			let text = "";
			for (let i = 0; i < iovsLen; i++) {
				const ptr = view().getUint32(iovs + i * 8, true);
				const len = view().getUint32(iovs + i * 8 + 4, true);
				text += decoder.decode(bytes(ptr, len), { stream: true });
				written += len;
			}
			writeStdio(fd, text);
			view().setUint32(nwrittenPtr, written, true);
			return ERRNO_SUCCESS;
		},
		path_filestat_get: () => ERRNO_NOTCAPABLE,
		path_open: () => ERRNO_NOTCAPABLE,
		proc_exit: (code) => {
			throw new WasiExit(code);
		},
	};
}

/** Encodes an instance or options argument as UTF-8 JSON bytes. */
function encodeJson(value) {
	if (value instanceof Uint8Array) {
		return value;
	}
	if (value instanceof ArrayBuffer) {
		return new Uint8Array(value);
	}
	return new TextEncoder().encode(typeof value === "string" ? value : JSON.stringify(value));
}

/**
 * Options of a solve, described in the `huub-json` crate.
 *
 * @typedef {object} SolveOptions
 * @property {number} [timeLimitMs] Wall-clock limit in milliseconds; `0` means no limit.
 * @property {boolean} [statistics] Whether the result includes `statistics`.
 */

/**
 * The Huub solver, backed by one instance of the WebAssembly module.
 *
 * The instance is created on the first solve. When the module traps (for
 * example when it runs out of memory), its state cannot be trusted anymore:
 * that solve returns an error result, and the next one starts a new instance.
 */
export class Huub {
	#module;
	#instance = null;

	/** @param {WebAssembly.Module} module The compiled module, see `compileHuub`. */
	constructor(module) {
		this.#module = module;
	}

	/**
	 * Compiles the module and creates a solver.
	 *
	 * @param {Parameters<typeof compileHuub>[0]} source
	 * @returns {Promise<Huub>}
	 */
	static async load(source) {
		return new Huub(await compileHuub(source));
	}

	/** Creates and initializes an instance of the module. */
	async #instantiate() {
		let exports;
		const imports = { wasi_snapshot_preview1: wasiImports(() => exports.memory) };
		({ exports } = await WebAssembly.instantiate(this.#module, imports));
		// The module is a WASI reactor: `_initialize` runs the static
		// constructors, and must be called before any other export.
		exports._initialize?.();
		return exports;
	}

	/**
	 * Solves a FlatZinc JSON instance, and returns the result as JSON text.
	 *
	 * @param {string | object | Uint8Array | ArrayBuffer} instance
	 *   The instance as JSON text, as an object, or as UTF-8 bytes.
	 * @param {SolveOptions | string} [options]
	 * @returns {Promise<string>}
	 */
	async solveText(instance, options) {
		const input = encodeJson(instance);
		const opts = options === undefined ? new Uint8Array(0) : encodeJson(options);
		this.#instance ??= await this.#instantiate();
		const exports = this.#instance;
		// Pointers and lengths are unsigned, but WebAssembly returns `i32`
		// values to JavaScript as signed numbers, so they are converted with
		// `>>> 0`.
		const copyIn = (data) => {
			if (data.length === 0) {
				return 0;
			}
			const ptr = exports.huub_alloc(data.length) >>> 0;
			new Uint8Array(exports.memory.buffer, ptr, data.length).set(data);
			return ptr;
		};
		try {
			const inputPtr = copyIn(input);
			const optsPtr = copyIn(opts);
			const len = exports.huub_solve(inputPtr, input.length, optsPtr, opts.length) >>> 0;
			if (inputPtr !== 0) {
				exports.huub_free(inputPtr, input.length);
			}
			if (optsPtr !== 0) {
				exports.huub_free(optsPtr, opts.length);
			}
			// `memory.buffer` is read again, because solving may grow the
			// memory, which detaches views of the old buffer.
			const output = new Uint8Array(exports.memory.buffer, exports.huub_output_ptr() >>> 0, len);
			return new TextDecoder().decode(output);
		} catch (err) {
			if (!(err instanceof WebAssembly.RuntimeError) && !(err instanceof WasiExit)) {
				throw err;
			}
			this.#instance = null;
			return JSON.stringify({ status: "error", message: `the solver crashed: ${err.message}` });
		}
	}

	/**
	 * Solves a FlatZinc JSON instance, and returns the parsed result.
	 *
	 * @param {Parameters<Huub["solveText"]>[0]} instance
	 * @param {SolveOptions | string} [options]
	 * @returns {Promise<object>}
	 */
	async solve(instance, options) {
		return JSON.parse(await this.solveText(instance, options));
	}
}
