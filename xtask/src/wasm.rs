//! Build of the WebAssembly module provided by the `huub-wasm` crate.
//!
//! The module embeds CaDiCaL, which is written in C++, so it cannot be built
//! with a plain `cargo build`: the C++ code has to be compiled and linked
//! against the C and C++ standard libraries of wasi-sdk, with the stubs in
//! `crates/huub-wasm/wasi-compat` filling in the POSIX APIs that WASI lacks.

use std::{
	env, fs, io,
	path::{Path, PathBuf},
	process::Command,
};

use clap::Parser;

use crate::{target_dir, workspace_root};

/// Cargo profile used to build the module.
const PROFILE: &str = "release-wasm";
/// Target triple of the module.
const TARGET: &str = "wasm32-wasip1";

/// Arguments for building the WebAssembly module.
#[derive(Parser)]
pub(crate) struct WasmArgs {
	/// Path of the wasi-sdk installation used to compile CaDiCaL [default: the
	/// `WASI_SDK_PATH` environment variable].
	#[arg(long, value_name = "DIR")]
	wasi_sdk: Option<PathBuf>,
	/// The `wasm-opt` executable used to make the module smaller [default: the
	/// `WASM_OPT` environment variable, or `wasm-opt`].
	#[arg(long, value_name = "PATH", conflicts_with = "skip_wasm_opt")]
	wasm_opt: Option<PathBuf>,
	/// Do not run `wasm-opt`, which leaves the module larger.
	#[arg(long)]
	skip_wasm_opt: bool,
	/// Output directory for the module.
	#[arg(long, value_name = "DIR", default_value_os_t = target_dir().join("wasm"))]
	output_dir: PathBuf,
}

/// Converts a path to a string, which is required to pass it inside compiler
/// flags.
fn path_str(path: &Path) -> &str {
	path.to_str()
		.unwrap_or_else(|| panic!("path '{}' is not valid UTF-8", path.display()))
}

/// Joins arguments into a single string that `cc` splits back into the same
/// arguments when `CC_SHELL_ESCAPED_FLAGS` is set.
fn shell_join(args: &[String]) -> String {
	args.iter()
		.map(|arg| format!("'{}'", arg.replace('\'', r"'\''")))
		.collect::<Vec<_>>()
		.join(" ")
}

impl WasmArgs {
	/// Build the module, and write it to the output directory.
	pub(crate) fn run(self) {
		let wasi_sdk = self
			.wasi_sdk
			.or_else(|| env::var_os("WASI_SDK_PATH").map(PathBuf::from))
			.expect("the location of wasi-sdk is unknown: pass --wasi-sdk or set WASI_SDK_PATH");
		let bin = wasi_sdk.join("bin");
		let sysroot = wasi_sdk.join("share").join("wasi-sysroot");
		let lib = sysroot.join("lib").join(TARGET);
		// wasi-sdk ships C++ standard libraries both with and without exception
		// support. CaDiCaL is compiled without exceptions, which avoids the
		// exception handling proposal and keeps the module smaller.
		let lib_noeh = lib.join("noeh");
		// The module is a library, so it uses the "reactor" start-up code, which
		// exports `_initialize` to run the C++ static constructors.
		let crt1 = lib.join("crt1-reactor.o");
		for path in [
			&bin.join("clang"),
			&bin.join("clang++"),
			&bin.join("llvm-ar"),
			&crt1,
			&lib_noeh.join("libc++.a"),
		] {
			assert!(
				path.exists(),
				"'{}' does not exist: is '{}' a wasi-sdk installation?",
				path.display(),
				wasi_sdk.display()
			);
		}

		let compat = workspace_root()
			.join("crates")
			.join("huub-wasm")
			.join("wasi-compat");
		let c_flags = vec![
			format!("--sysroot={}", path_str(&sysroot)),
			"-D_WASI_EMULATED_GETPID".to_owned(),
			"-D_WASI_EMULATED_PROCESS_CLOCKS".to_owned(),
			"-D_WASI_EMULATED_SIGNAL".to_owned(),
			format!("-I{}", path_str(&compat.join("include"))),
			"-include".to_owned(),
			path_str(&compat.join("compat.h")).to_owned(),
		];
		let mut cxx_flags = c_flags.clone();
		cxx_flags.push("-fno-exceptions".to_owned());
		let rust_flags = [
			"-C",
			// Link against the C library of wasi-sdk, which the C++ standard
			// library was built for, instead of the copy bundled with Rust.
			"link-self-contained=no",
			"-C",
			&format!("link-arg={}", path_str(&crt1)),
			"-L",
			path_str(&lib),
			"-L",
			path_str(&lib_noeh),
			"-l",
			"static=c++",
			"-l",
			"static=c++abi",
			"-l",
			"static=wasi-emulated-getpid",
			"-l",
			"static=wasi-emulated-process-clocks",
			"-l",
			"static=wasi-emulated-signal",
		];
		// JSON string arrays are valid TOML, and passing the flags through
		// `--config` keeps paths that contain spaces intact.
		let rust_flags = format!(
			"target.{TARGET}.rustflags={}",
			serde_json::to_string(&rust_flags).expect("strings can always be serialized")
		);

		let target_env = TARGET.replace('-', "_");
		let mut cargo = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
		let _ = cargo
			.current_dir(workspace_root())
			.args(["build", "--package", "huub-wasm", "--target", TARGET])
			.args(["--profile", PROFILE, "--config", &rust_flags])
			.env(format!("CC_{target_env}"), bin.join("clang"))
			.env(format!("CXX_{target_env}"), bin.join("clang++"))
			.env(format!("AR_{target_env}"), bin.join("llvm-ar"))
			.env(format!("CFLAGS_{target_env}"), shell_join(&c_flags))
			.env(format!("CXXFLAGS_{target_env}"), shell_join(&cxx_flags))
			.env("CC_SHELL_ESCAPED_FLAGS", "1");
		// These variables take precedence over all configured flags, including
		// the ones passed above, which the module cannot be linked without.
		for var in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"] {
			if env::var_os(var).is_some() {
				eprintln!("warning: ignoring {var} while building the WebAssembly module");
				let _ = cargo.env_remove(var);
			}
		}
		let status = cargo
			.status()
			.unwrap_or_else(|err| panic!("failed to run cargo: {err}"));
		assert!(status.success(), "building the WebAssembly module failed");

		let built = target_dir()
			.join(TARGET)
			.join(PROFILE)
			.join("huub_wasm.wasm");
		fs::create_dir_all(&self.output_dir).unwrap_or_else(|err| {
			panic!(
				"failed to create directory '{}': {err}",
				self.output_dir.display()
			)
		});
		let output = self.output_dir.join("huub.wasm");
		if self.skip_wasm_opt {
			let _ = fs::copy(&built, &output).unwrap_or_else(|err| {
				panic!(
					"failed to copy '{}' to '{}': {err}",
					built.display(),
					output.display()
				)
			});
		} else {
			let wasm_opt = self
				.wasm_opt
				.or_else(|| env::var_os("WASM_OPT").map(PathBuf::from))
				.unwrap_or_else(|| PathBuf::from("wasm-opt"));
			let status = Command::new(&wasm_opt)
				.arg("-Oz")
				.arg(&built)
				.arg("-o")
				.arg(&output)
				.status()
				.unwrap_or_else(|err| match err.kind() {
					io::ErrorKind::NotFound => panic!(
						"'{}' was not found: pass --wasm-opt or set WASM_OPT, or use --skip-wasm-opt",
						wasm_opt.display()
					),
					_ => panic!("failed to run '{}': {err}", wasm_opt.display()),
				});
			assert!(status.success(), "running wasm-opt failed");
		}

		let size = fs::metadata(&output)
			.unwrap_or_else(|err| panic!("failed to read '{}': {err}", output.display()))
			.len();
		println!("{} ({size} bytes)", output.display());
	}
}
