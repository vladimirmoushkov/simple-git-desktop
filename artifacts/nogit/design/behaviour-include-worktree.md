# What `includeIf "worktree:"` and `"worktree/i:"` compare with

Git 2.56.1 (2.98.0 answered the cases it was asked the same way). `<d>` is a folder of the test, `Main` a repository in
`<d>/real`, `linked` its linked worktree beside it, `link` a symbolic link to `<d>/real`.

## What is compared

| In | Condition | Included |
|---|---|---|
| Main | `<d>/real/Main` | yes |
| Main | `<d>/real/Main/`, `<d>/real/Main/.git`, `<d>/real` | no |
| Main | `<d>/real/`, `<d>/real/*`, `<d>/**` | yes |
| Main | `<d>/*` | no: `*` stays between two slashes |
| Main | `<d>/real/Ma?n`, `<d>/real/[M]ain` | yes |
| Main | `Main`, `real/Main`, `real/**`, `**/Main` | yes: a relative pattern has `**/` before it |
| Main | `Main/`, `**/Main/**`, `**/.git` | no |
| Main | an empty pattern, `*`, `/`, `**` | yes |
| Main | `worktree:<d>/real/main` | no |
| Main | `worktree/i:<d>/real/main`, `worktree/i:**/MAIN` | yes |
| a folder below Main | `<d>/real/Main` | yes |
| inside `Main/.git` | `<d>/real/Main`, `**` | no |
| linked | `<d>/real/linked`, `<d>/real/` | yes |
| linked | `<d>/real/Main`, `<d>/real/Main/.git/worktrees/linked` | no |
| a bare repository | its folder, its parent, `**` | no |
| a repository with its git folder elsewhere | the working folder | yes; the git folder: no |
| a submodule `Main/mod` | `<d>/real/Main/mod`, `<d>/real/Main/` | yes |
| a submodule `Main/mod` | `<d>/real/Main` | no |
| `--work-tree`, `core.worktree` | the folder named there | yes |

## Links

The working folder is taken by its real path, however it was reached; the pattern is taken as written. So `<d>/real/Main`
is included from `<d>/link/Main`, and `<d>/link/Main` or `<d>/link/` never are.

## `~` and `./`

`~/` is the home folder and `./` the folder of the file that holds the condition, both by their real paths: with `HOME`
a link, `~/in/` and `./in/` still match. `worktree:~` matches only a working folder that is the home folder itself. `./` in
a repository's own `.git/config` stands for `.git/` and so matches no working folder outside it.

## Where the engine differs

- `~name/` (another person's home folder) is not expanded: writes are refused by name.
- `hostname:` (Git 2.98.0; 2.56.1 ignores it) is not followed: the repository opens and reads, writes are refused by name.

Twins: `config_context.rs`, `include_if_worktree_is_followed_as_git_follows_it` and
`include_if_worktree_below_the_home_folder_is_followed`.
