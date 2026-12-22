reftable on Windows: a repository below a non-ASCII path looks empty, and the next write drops all its references

#### Reproduction steps

A console with UTF-8 output, a process whose ANSI code page is not UTF-8 (the default), and Git 2.45 or later:

```sh
git init -b main --ref-format=reftable bücher
git -C bücher commit --allow-empty -m one
git -C bücher for-each-ref          # refs/heads/main
```

Then run this program in the parent folder:

```c
#include <git2.h>
#include <stdio.h>

static void report(const char *what, int error)
{
	const git_error *e = git_error_last();
	printf("%s: %d%s%s\n", what, error, error < 0 ? " " : "", error < 0 && e ? e->message : "");
}

int main(void)
{
	git_repository *repo = NULL;
	git_reference *ref = NULL;
	git_oid id;

	git_libgit2_init();
	/* "bücher", in UTF-8 as libgit2 expects it */
	report("open", git_repository_open(&repo, "b\xc3\xbc" "cher"));
	report("look up HEAD", git_reference_name_to_id(&id, repo, "HEAD"));
	report("write a blob", git_blob_create_from_buffer(&id, repo, "x", 1));
	report("create the tag", git_reference_create(&ref, repo, "refs/tags/one", &id, 0, NULL));

	git_reference_free(ref);
	git_repository_free(repo);
	git_libgit2_shutdown();
	return 0;
}
```

#### Expected behavior

`HEAD` is found, and afterwards the repository has `refs/heads/main` and `refs/tags/one`. This is what happens in a folder with an ASCII name.

#### Actual behavior

```
open: 0
look up HEAD: -3 reference 'HEAD' not found
write a blob: 0
create the tag: 0
```

The tag is written, and everything else is gone from the store:

```
$ git -C bücher for-each-ref
c1b0730e0133447badcfd47fd144e254807b06e1 blob	refs/tags/one
$ git -C bücher symbolic-ref HEAD
fatal: ref HEAD is not a symbolic ref
$ git -C bücher log
fatal: your current branch appears to be broken
```

The old table file is still in the `reftable` folder, but `tables.list` no longer names it.

**Cause.** The reftable library calls the C runtime's `open()` and `unlink()`, which take the path in the ANSI code page, while libgit2's paths are UTF-8:

- `open()`: `deps/reftable/stack.c` lines 113, 391 and 1336, `deps/reftable/blocksource.c` line 139
- `unlink()`: `deps/reftable/stack.c` lines 196, 334, 662, 1470, 1477, 1484, 1510 and 1812, `deps/reftable/system.c` line 64

`tables.list` is therefore not found. `reftable_stack_reload_maybe_reuse()` treats `ENOENT` as an empty stack (`stack.c` lines 391-402). The lock file and the renames use `p_open()` and `p_rename()` (`deps/reftable/system.c`), which do handle UTF-8. So the write succeeds and replaces the real `tables.list` with one that names only the new table.

From reading the code, not from a run: paths longer than `MAX_PATH` should have the same problem, because the C runtime functions are limited to it and the `p_` functions are not.

**Suggested fix.** Map the remaining functions in `deps/reftable/reftable-system.h`, where `fstat()` is already mapped for Windows (`stat()` and `opendir()` are redefined elsewhere):

```c
#ifdef GIT_WIN32
#  define fstat(fd, st) p_fstat(fd, st)
#  define open(path, flags) p_open(path, flags)
#  define unlink(path) p_unlink(path)
#  define chmod(path, mode) p_chmod(path, mode)
#endif
```

With these three lines added to 2.0.0, the program finds `HEAD`, and Git then lists both references.

#### Version of libgit2 (release number or SHA1)

2.0.0. `reftable-system.h` on `main` has no such mapping either (22 December 2026).

#### Operating system(s) tested

Windows 11 x64, MSVC. The repository was made with Git 2.56.1.
