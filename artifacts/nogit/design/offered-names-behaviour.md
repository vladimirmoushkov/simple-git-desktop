# Names from a server that no reference can have

What a name must look like is in `git help check-ref-format`; that is the rule, and libgit2's `git_reference_name_is_valid` answers
it. This sheet has what Git 2.56.1 did with such a name in runs. Twin: `native_offered_names.rs`.

| What offers it | Git |
| --- | --- |
| a branch or tag, in a clone | left out, with a warning; everything else is cloned, exit 0 |
| a branch, in a fetch or pull | left out: `warning: Ignoring funny ref '<name>' locally`; the rest is written, exit 0 |
| a tag, with `--tags` | left out in the same way, exit 0 |
| a tag that a fetch follows by itself, `git fetch --atomic` | the fetch fails: nothing written, nothing pruned, FETCH_HEAD empty. The first time `error: no such remote ref <name>`, when there is nothing else to bring `error: refusing to update ref with bad name '<name>'` |
| the same tag in the fetch of a pull | everything else is written and pruned, then the pull fails with `error: refusing to update ref with bad name '<name>'` |
| a refspec of the person with an invalid side | `fatal: invalid refspec '<refspec>'`, exit 128, nothing fetched |

- `git fetch` runs the hook `reference-transaction` in the failing cases too; the twin compares what it hears.
- A name that is valid for Git and no file name on Windows (`aux`) is kept, in `packed-refs`.
- Wanted beyond Git: the person is told which names were left out, and a clone of a submodule with such a server succeeds with that
  notice.

The clone itself has such a name: `git fetch` and `git pull` end with `fatal: bad object <name>`, nothing is written. As a file
below `refs`, whatever is in it, and as a line of `packed-refs`. A file or folder that begins with a dot or ends with `.lock` is
no reference for Git when it is a file (`refs/heads/.DS_Store`, `refs/heads/x.lock`); as a line of `packed-refs` it stops the fetch.
A good name with nothing or nonsense in its file stops a fetch in the same way.
