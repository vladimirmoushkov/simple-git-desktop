/* A test rig for Linux (`common::again_where_capitals_do_not_count`): loaded in front of the C library, it makes names that
 * differ only in capitals (ASCII and the Latin letters U+00C0 to U+00DE) one name below the folder $SGD_ONE_NAME, for the
 * test program and for the Git it starts. It is a stand-in for the disks of Windows and macOS, on which the same tests run
 * without it. A file that is renamed over one in other capitals leaves that one's name, as on macOS; with $SGD_NEW_NAME_WINS
 * it gets the new one as it is written. */
#define _GNU_SOURCE
#undef _FILE_OFFSET_BITS
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <unistd.h>
#define REAL(name) ((__typeof__(&name))dlsym(RTLD_NEXT, #name))
typedef char Buf[PATH_MAX * 2];

static int there(const char *p) { struct stat s; return syscall(SYS_newfstatat, AT_FDCWD, p, &s, AT_SYMLINK_NOFOLLOW) == 0; }

// strcasecmp, also for U+00C0 to U+00DE and their small letters (C3 80 to C3 9E, C3 A0 to C3 BE in UTF-8)
static int differ(const char *a, const char *b) {
    unsigned char before = 0, x, y;
    for (;; a++, b++) {
        x = *a; y = *b;
        if (before == 0xC3) { if (x >= 0x80 && x <= 0x9E && x != 0x97) x += 0x20; if (y >= 0x80 && y <= 0x9E && y != 0x97) y += 0x20; }
        else { if (x >= 'A' && x <= 'Z') x += 32; if (y >= 'A' && y <= 'Z') y += 32; }
        if (x != y) return 1;
        if (!x) return 0;
        before = x;
    }
}

// the name in `dir` that differs from `name` in capitals only
static int other(const char *dir, const char *name, char *out) {
    DIR *d = REAL(opendir)(*dir ? dir : "/"); struct dirent *e; int found = 0;
    if (!d) return 0;
    while (!found && (e = readdir(d))) if (!differ(e->d_name, name)) { strcpy(out, e->d_name); found = 1; }
    closedir(d); return found;
}

// `path` with the capitals the disk has. parents: only the folders above its last name.
static const char *fold(int fd, const char *path, char *out, int parents) {
    const char *root = getenv("SGD_ONE_NAME"); Buf full; int saved = errno; size_t skip = 0;
    if (!root || !path || !*path || strlen(path) >= PATH_MAX) return path;
    if (*path == '/') strcpy(full, path);
    else {
        if (fd == AT_FDCWD) { if (syscall(SYS_getcwd, full, PATH_MAX) < 0) { errno = saved; return path; } }
        else { char l[64]; ssize_t n; sprintf(l, "/proc/self/fd/%d", fd); n = syscall(SYS_readlinkat, AT_FDCWD, l, full, PATH_MAX); if (n < 0) { errno = saved; return path; } full[n] = 0; }
        skip = strlen(full) + 1; strcat(full, "/"); strcat(full, path);
    }
    size_t n = strlen(root);
    if (strncmp(full, root, n) || full[n] != '/') { errno = saved; return path; }
    char *at = full + n + 1;
    while (*at) {
        char *end = strchrnul(at, '/'); char keep = *end, name[NAME_MAX + 1];
        if (end == at) { at++; continue; }
        if (parents && !end[strspn(end, "/")]) break;
        *end = 0;
        if (!there(full)) {
            Buf above; memcpy(above, full, at - full); above[at - full] = 0;
            int ok = strlen(at) <= NAME_MAX && other(above, at, name);
            if (ok) memcpy(at, name, strlen(name));
            if (!ok) { *end = keep; break; }
        }
        *end = keep; if (!keep) break; at = end + 1;
    }
    strcpy(out, full + skip); errno = saved; return out;
}
#define F(fd, p) Buf b_; const char *q = fold(fd, p, b_, 0)

#define OPEN(name) int name(const char *p, int fl, ...) { mode_t m = 0; if (fl & (O_CREAT | __O_TMPFILE)) { va_list a; va_start(a, fl); m = va_arg(a, int); va_end(a); } F(AT_FDCWD, p); return REAL(name)(q, fl, m); }
OPEN(open) OPEN(open64)
#define OPENAT(name) int name(int fd, const char *p, int fl, ...) { mode_t m = 0; if (fl & (O_CREAT | __O_TMPFILE)) { va_list a; va_start(a, fl); m = va_arg(a, int); va_end(a); } F(fd, p); return REAL(name)(fd, q, fl, m); }
OPENAT(openat) OPENAT(openat64)
// (what a program calls that was built with _FORTIFY_SOURCE)
int __open64_2(const char *p, int fl) { return open64(p, fl); }
int __open_2(const char *p, int fl) { return open(p, fl); }
int creat(const char *p, mode_t m) { return open(p, O_CREAT | O_WRONLY | O_TRUNC, m); }
int creat64(const char *p, mode_t m) { return open64(p, O_CREAT | O_WRONLY | O_TRUNC, m); }
FILE *fopen(const char *p, const char *m) { F(AT_FDCWD, p); return REAL(fopen)(q, m); }
FILE *fopen64(const char *p, const char *m) { F(AT_FDCWD, p); return REAL(fopen64)(q, m); }
int stat(const char *p, struct stat *s) { F(AT_FDCWD, p); return REAL(stat)(q, s); }
int lstat(const char *p, struct stat *s) { F(AT_FDCWD, p); return REAL(lstat)(q, s); }
int stat64(const char *p, struct stat64 *s) { F(AT_FDCWD, p); return REAL(stat64)(q, s); }
int lstat64(const char *p, struct stat64 *s) { F(AT_FDCWD, p); return REAL(lstat64)(q, s); }
int fstatat(int fd, const char *p, struct stat *s, int f) { F(fd, p); return REAL(fstatat)(fd, q, s, f); }
int fstatat64(int fd, const char *p, struct stat64 *s, int f) { F(fd, p); return REAL(fstatat64)(fd, q, s, f); }
// (symbols of a program built with an older C library)
int __xstat(int v, const char *p, struct stat *s) { (void)v; return stat(p, s); }
int __lxstat(int v, const char *p, struct stat *s) { (void)v; return lstat(p, s); }
int __xstat64(int v, const char *p, struct stat64 *s) { (void)v; return stat64(p, s); }
int __lxstat64(int v, const char *p, struct stat64 *s) { (void)v; return lstat64(p, s); }
int statx(int fd, const char *restrict p, int f, unsigned m, struct statx *restrict s) { F(fd, p); return REAL(statx)(fd, q, f, m, s); }
int access(const char *p, int m) { F(AT_FDCWD, p); return REAL(access)(q, m); }
int eaccess(const char *p, int m) { F(AT_FDCWD, p); return REAL(eaccess)(q, m); }
int faccessat(int fd, const char *p, int m, int f) { F(fd, p); return REAL(faccessat)(fd, q, m, f); }
DIR *opendir(const char *p) { F(AT_FDCWD, p); return REAL(opendir)(q); }
int mkdir(const char *p, mode_t m) { F(AT_FDCWD, p); return REAL(mkdir)(q, m); }
int mkdirat(int fd, const char *p, mode_t m) { F(fd, p); return REAL(mkdirat)(fd, q, m); }
int rmdir(const char *p) { F(AT_FDCWD, p); return REAL(rmdir)(q); }
int unlink(const char *p) { F(AT_FDCWD, p); return REAL(unlink)(q); }
int remove(const char *p) { F(AT_FDCWD, p); return REAL(remove)(q); }
int unlinkat(int fd, const char *p, int f) { F(fd, p); return REAL(unlinkat)(fd, q, f); }
int symlink(const char *t, const char *p) { F(AT_FDCWD, p); return REAL(symlink)(t, q); }
int symlinkat(const char *t, int fd, const char *p) { F(fd, p); return REAL(symlinkat)(t, fd, q); }
int link(const char *o, const char *p) { Buf c; const char *r = fold(AT_FDCWD, o, c, 0); F(AT_FDCWD, p); return REAL(link)(r, q); }
int linkat(int a, const char *o, int fd, const char *p, int f) { Buf c; const char *r = fold(a, o, c, 0); F(fd, p); return REAL(linkat)(a, r, fd, q, f); }
ssize_t readlink(const char *p, char *o, size_t n) { F(AT_FDCWD, p); return REAL(readlink)(q, o, n); }
ssize_t readlinkat(int fd, const char *p, char *o, size_t n) { F(fd, p); return REAL(readlinkat)(fd, q, o, n); }
int chmod(const char *p, mode_t m) { F(AT_FDCWD, p); return REAL(chmod)(q, m); }
int fchmodat(int fd, const char *p, mode_t m, int f) { F(fd, p); return REAL(fchmodat)(fd, q, m, f); }
int utimes(const char *p, const struct timeval t[2]) { F(AT_FDCWD, p); return REAL(utimes)(q, t); }
int utimensat(int fd, const char *p, const struct timespec t[2], int f) { F(fd, p); return REAL(utimensat)(fd, q, t, f); }
int truncate(const char *p, off_t n) { F(AT_FDCWD, p); return REAL(truncate)(q, n); }
int truncate64(const char *p, off64_t n) { F(AT_FDCWD, p); return REAL(truncate64)(q, n); }
int chdir(const char *p) { F(AT_FDCWD, p); return REAL(chdir)(q); }
/* (dlsym can give the oldest version, which refuses a null buffer) */
char *realpath(const char *p, char *o) { F(AT_FDCWD, p); __typeof__(&realpath) real = (__typeof__(&realpath))dlvsym(RTLD_NEXT, "realpath", "GLIBC_2.3"); return (real ? real : REAL(realpath))(q, o); }
char *canonicalize_file_name(const char *p) { return realpath(p, NULL); }
// (made in a folder that can be named in other capitals: the length stays)
#define TEMP(name, args, call) int name args { Buf b_; const char *q = fold(AT_FDCWD, t, b_, 1); if (q != t) memcpy(t, q, strlen(t)); return REAL(name) call; }
TEMP(mkstemp, (char *t), (t)) TEMP(mkstemp64, (char *t), (t)) TEMP(mkstemps, (char *t, int n), (t, n)) TEMP(mkostemp, (char *t, int f), (t, f))
char *mkdtemp(char *t) { Buf b_; const char *q = fold(AT_FDCWD, t, b_, 1); if (q != t) memcpy(t, q, strlen(t)); return REAL(mkdtemp)(t); }

// What has the new name in other capitals is replaced, and which of the two names stays is the disk's choice ($SGD_NEW_NAME_WINS).
// The file itself, renamed to other capitals, gets them.
static int move(int a, const char *o, int fd, const char *p, unsigned f) {
    Buf c, d, e; const char *r = fold(a, o, c, 0), *t = fold(fd, p, d, 1), *m = fold(fd, p, e, 0);
    if (strcmp(t, m)) {
        struct stat x, y; int same = !fstatat(a, r, &x, AT_SYMLINK_NOFOLLOW) && !fstatat(fd, m, &y, AT_SYMLINK_NOFOLLOW) && x.st_ino == y.st_ino && x.st_dev == y.st_dev;
        if (!same) { int rc = syscall(SYS_renameat2, a, r, fd, m, f); if (rc || !getenv("SGD_NEW_NAME_WINS")) return rc; return syscall(SYS_renameat2, fd, m, fd, t, 0); }
    }
    return syscall(SYS_renameat2, a, r, fd, t, f);
}
int rename(const char *o, const char *p) { return move(AT_FDCWD, o, AT_FDCWD, p, 0); }
int renameat(int a, const char *o, int fd, const char *p) { return move(a, o, fd, p, 0); }
int renameat2(int a, const char *o, int fd, const char *p, unsigned f) { return move(a, o, fd, p, f); }
