/* Compatibility shim for compiling CaDiCaL for wasm32-wasip1.
 *
 * `cargo xtask wasm` force-includes this header (`-include`) into every C and
 * C++ translation unit built for the WebAssembly target, and adds the
 * `include` directory next to it to the header search path.
 *
 * CaDiCaL, as vendored by the `pindakaas-cadical` crate, references POSIX
 * process, signal, and network APIs that WASI does not provide. Huub only uses
 * CaDiCaL in memory, so the code paths that need them (pipes to compression
 * tools, SIGALRM timeouts, network-address seed hashing, and peak memory
 * statistics) are never reached. The stubs below fail in the same way the real
 * calls do on a platform without the feature, so that CaDiCaL's existing error
 * handling applies if they ever are reached. */
#ifndef HUUB_WASI_COMPAT_H
#define HUUB_WASI_COMPAT_H

#include <errno.h>
#include <stdio.h>
#include <sys/types.h>

/* WASI's `struct rusage` only has `ru_utime` and `ru_stime`. CaDiCaL reads
 * `ru_maxrss` solely to report peak memory usage, so alias it to a field that
 * exists. */
#define ru_maxrss ru_utime.tv_sec

static inline FILE *popen(const char *command, const char *mode) {
	(void)command, (void)mode;
	errno = ENOSYS;
	return NULL;
}

static inline int pclose(FILE *stream) {
	(void)stream;
	errno = ENOSYS;
	return -1;
}

static inline pid_t fork(void) {
	errno = ENOSYS;
	return -1;
}

static inline int execv(const char *path, char *const argv[]) {
	(void)path, (void)argv;
	errno = ENOSYS;
	return -1;
}

static inline unsigned alarm(unsigned seconds) {
	(void)seconds;
	return 0;
}

#endif
