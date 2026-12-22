reftable: git_reflog_write() makes update indices go backwards, which breaks Git and loses reflog entries

#### Reproduction steps

A branch with a reflog, and a few reference updates after its last entry:

```sh
git init -b main --ref-format=reftable repo
git -C repo commit --allow-empty -m one
git -C repo branch topic
for i in 1 2 3 4 5 6 7 8; do git -C repo branch b$i; done
git -C repo commit --allow-empty -m two
```

Then append one entry to the reflog of `topic`:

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
	git_reflog *log = NULL;
	git_signature *who = NULL;
	git_oid id;

	git_libgit2_init();
	report("open", git_repository_open(&repo, "repo"));
	report("look up topic", git_reference_name_to_id(&id, repo, "refs/heads/topic"));
	report("signature", git_signature_now(&who, "Ada Example", "ada@example.com"));
	report("read the log", git_reflog_read(&log, repo, "refs/heads/topic"));
	report("append", git_reflog_append(log, &id, who, "appended"));
	report("write the log", git_reflog_write(log));

	git_signature_free(who);
	git_reflog_free(log);
	git_repository_free(repo);
	git_libgit2_shutdown();
	return 0;
}
```

And go on with Git:

```sh
cat repo/.git/reftable/tables.list
for i in 1 2 3 4 5 6 7; do git -C repo commit --allow-empty -m "later $i"; done
git -C repo reflog HEAD
```

#### Expected behavior

The entry is appended, Git's commits succeed, and the reflog of `HEAD` has nine entries.

#### Actual behavior

`git_reflog_write()` returns an error here, although the table was written and is in `tables.list`:

```
write the log: -21 failed stack update: misuse of the reftable API
```

```
0x000000000001-0x00000000000b-93c6f12b.ref
0x00000000000c-0x00000000000c-f50f13fb.ref
0xffffffffffffffff-0x000000000006-91b64d0d.ref
```

The last table claims the range `UINT64_MAX` to 6, although index 12 was in use. Without the commit `two`, the call returns 0 and leaves the same kind of table. After that:

- Each of the next five `git commit` calls makes its commit and then aborts: `Assertion failed: ret != REFTABLE_API_ERROR, file refs/reftable-backend.c, line 1689`.
- While the store is in this state, `git pack-refs` fails: `error: unable to compact stack: misuse of the reftable API`. (Seen in a run without the commit `two`, after three later commits.)
- An existing reflog entry is lost without a message. The branch has all nine commits, but `git reflog HEAD` has eight entries. The one for `two` is missing, because a later commit was given the same update index.
- `git refs verify` reports nothing.

If the reflog that is written holds the newest entry of the store (`topic` created last), the table gets the same wrong lower limit, but the indices do not go backwards. In one such run the next seven commits and `git pack-refs` succeeded and no entry was lost.

**Cause.** `refdb_reftable_write_reflog_table()` in `src/libgit2/refdb_reftable.c`, lines 1597-1606. When the log has entries, the new ones are numbered from the highest index of *this log* plus one, not from the stack's next index, and the table's lower limit is set to `UINT64_MAX`:

```c
	if (updates_nr) {
		update_index = 0;
		min_update_index = UINT64_MAX;
```

- `UINT64_MAX` passes the check in `deps/reftable/stack.c` lines 931-934 that a new table does not start below the next index.
- The next index is the last table's maximum plus one (`stack.c` lines 973-980), so it goes backwards for the next writer. A log record is identified by its name and index, so a later entry can replace an older one.
- Compaction takes its limits from the first and the last table (`stack.c` lines 997-998). References outside of them are refused with `REFTABLE_API_ERROR` (`deps/reftable/writer.c` lines 365-368).

**Suggested fix.** Use the stack's next index in both cases, and remove the branch:

```c
	min_update_index = update_index = reftable_stack_next_update_index(data->stack->stack);
```

The deletion records keep their old, lower indices. The writer allows that, because it checks only the upper limit for log records (`writer.c` lines 448-461).

With this change in 2.0.0, the program returns 0, all seven commits succeed, `git reflog HEAD` has nine entries, and `git pack-refs` succeeds.

#### Version of libgit2 (release number or SHA1)

2.0.0. The code on `main` is the same (22 December 2026).

#### Operating system(s) tested

Windows 11 x64, MSVC, with Git 2.56.1. The code is not specific to Windows.
