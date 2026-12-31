/* A test rig for Linux (`native_opened_again.rs`), loaded in front of the C library of the test program and of the Git it
 * starts. The files and folders that $SGD_OWNER/others lists, one path a line, belong to another user; with a slash at the end
 * of the line also all that is in the folder, as on a disk that gives new files another owner. With $SGD_OWNER/top
 * (one path) every file below it that is opened is written down in $SGD_OWNER/opened. */
#define _GNU_SOURCE
#undef _FILE_OFFSET_BITS
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>
#define REAL(name) ((__typeof__(&name))dlsym(RTLD_NEXT, #name))

// one of the rig's own files, or "" when it is not there
static const char *own(const char *name, char *text, size_t size) {
    const char *folder = getenv("SGD_OWNER"); char path[PATH_MAX]; int fd; ssize_t n = 0;
    text[0] = 0;
    if (!folder) return text;
    snprintf(path, sizeof path, "%s/%s", folder, name);
    if ((fd = syscall(SYS_openat, AT_FDCWD, path, O_RDONLY | O_CLOEXEC)) < 0) return text;
    if ((n = syscall(SYS_read, fd, text, size - 1)) < 0) n = 0;
    syscall(SYS_close, fd);
    text[n] = 0;
    return text;
}

static int full(char *out, size_t size, const char *path) {
    char cwd[PATH_MAX]; size_t n;
    if (*path == '/') n = snprintf(out, size, "%s", path);
    else if (syscall(SYS_getcwd, cwd, sizeof cwd) < 0) return 0;
    else n = snprintf(out, size, "%s/%s", cwd, path);
    if (n >= size) return 0;
    while (n > 1 && out[n - 1] == '/') out[--n] = 0;
    return 1;
}

static int is_others(const char *path) {
    char list[8 * PATH_MAX], name[2 * PATH_MAX + 1], *line, *rest; size_t n;
    if (!path || !*own("others", list, sizeof list) || !full(name, sizeof name - 1, path)) return 0;
    for (line = strtok_r(list, "\n", &rest); line; line = strtok_r(NULL, "\n", &rest)) {
        n = strlen(line);
        if (!strcmp(line, name) || (line[n - 1] == '/' && !strncmp(line, name, n - 1) && (!name[n - 1] || name[n - 1] == '/'))) return 1;
    }
    return 0;
}

static void opened(const char *path) {
    char top[PATH_MAX], name[2 * PATH_MAX + 2], log[PATH_MAX]; int saved = errno, fd; size_t n;
    if (path && *own("top", top, sizeof top) && full(name, sizeof name - 1, path) && !strncmp(name, top, strlen(top))) {
        snprintf(log, sizeof log, "%s/opened", getenv("SGD_OWNER"));
        if ((fd = syscall(SYS_openat, AT_FDCWD, log, O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC, 0600)) >= 0) {
            n = strlen(name); name[n] = '\n';
            if (syscall(SYS_write, fd, name, n + 1) < 0) {}
            syscall(SYS_close, fd);
        }
    }
    errno = saved;
}

#define STAT(name, type) int name(const char *path, struct type *st) { int e = REAL(name)(path, st), saved = errno; if (!e && is_others(path)) st->st_uid += 1; errno = saved; return e; }
STAT(stat, stat) STAT(lstat, stat) STAT(stat64, stat64) STAT(lstat64, stat64)
#define OPEN(name) int name(const char *path, int flags, ...) { va_list a; mode_t m; va_start(a, flags); m = va_arg(a, mode_t); va_end(a); opened(path); return REAL(name)(path, flags, m); }
OPEN(open) OPEN(open64)
FILE *fopen(const char *path, const char *how) { opened(path); return REAL(fopen)(path, how); }
FILE *fopen64(const char *path, const char *how) { opened(path); return REAL(fopen64)(path, how); }
