#ifndef REFTABLE_SYSTEM_H
#define REFTABLE_SYSTEM_H

/*
 * This header defines the platform-specific bits required to compile the
 * reftable library. It should provide an environment that bridges over the
 * gaps between POSIX and your system, as well as the zlib interfaces. This
 * header is expected to be changed by the individual project.
 */

#include "map.h"
#include "posix.h"
#include "util.h"
#include <zlib.h>

/*
 * We only need to redefine on Windows as we expect stat(3p) et al to be
 * available on Unix platforms. Furthermore, we only need to redefine fstat(3p)
 * because we already redefine stat(3p) "win32-compat.h".
 */
#ifdef GIT_WIN32
#  define fstat(fd, st) p_fstat(fd, st)

/*
 * Simple Git Desktop: the C runtime takes a path in the ANSI code page, but
 * libgit2's paths are UTF-8. A list or table the runtime does not find below a
 * path with other letters counts as missing, so the whole store was taken for
 * an empty one. These are all the functions of this library that take a path
 * and were not redefined yet (stat(3p) and opendir(3p) are). See
 * third_party/libgit2-sys/README.md, patch 11.
 */
#  define open(path, flags) p_open(path, flags)
#  define unlink(path) p_unlink(path)
#  define chmod(path, mode) p_chmod(path, mode)
#endif

/*
 * Simple Git Desktop: the application says how a table and the list of tables
 * are flushed. See third_party/libgit2-sys/README.md, patches 34 and 48.
 */
GIT_INLINE(int) reftable_flush(int fd)
{
	int how = p_fsync_wanted(P_FSYNC_TABLE, P_FSYNC_HOW_FILE);
	return (how & P_FSYNC_HOW_FILE) ? p_fsync_how(fd, how) : 0;
}
#define fsync(fd) reftable_flush(fd)

/*
 * Simple Git Desktop: this library calls it only to pause. WSAPoll() is not made
 * for that: it wants a socket. See third_party/libgit2-sys/README.md, patch 133.
 */
#ifdef GIT_WIN32
#  define poll(fds, fds_len, timeout) Sleep((DWORD) (timeout))
#else
#  define poll(fds, fds_len, timeout) p_poll(fds, fds_len, timeout)
#endif

#define REFTABLE_ALLOW_BANNED_ALLOCATORS

#define inline GIT_INLINE_KEYWORD

#endif
