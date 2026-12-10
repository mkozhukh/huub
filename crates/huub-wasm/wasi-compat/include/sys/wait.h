/* WASI has no processes, see `compat.h`. */
#ifndef HUUB_WASI_COMPAT_SYS_WAIT_H
#define HUUB_WASI_COMPAT_SYS_WAIT_H

#include <errno.h>
#include <sys/types.h>

static inline pid_t waitpid(pid_t pid, int *status, int options) {
	(void)pid, (void)status, (void)options;
	errno = ENOSYS;
	return -1;
}

#endif
