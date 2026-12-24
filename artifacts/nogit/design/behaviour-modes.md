# The mode of a file, as Git 2.56.1 takes it (Linux)

Every line was recorded by running Git 2.56.1 on Linux in disposable repositories; nothing here comes from Git's source.
Text in backticks is bytes: `\n` a line end, `\t` a tab, `\r` a carriage return, `\xNN` any other byte, `\x7c` a vertical
bar, `\\` one backslash.

Tests: `crates/sgd_core/tests/native_sheet_modes.rs`; the id of a line is the id of its case. An index entry is written as
its mode and stage.

## Staging a changed file `f`

What the index had for `f`, the two settings, and the permissions of the file on the disk (octal) when `git add -A` runs.

| id | entry before | core.filemode | core.symlinks | on disk | Git: exit, entry after |
| --- | --- | --- | --- | --- | --- |
| a01 | none | true | true | 600 | exit 0, 100644 0 |
| b01 | 100644 | true | true | 600 | exit 0, 100644 0 |
| c01 | 100755 | true | true | 600 | exit 0, 100644 0 |
| a02 | none | true | true | 644 | exit 0, 100644 0 |
| b02 | 100644 | true | true | 644 | exit 0, 100644 0 |
| c02 | 100755 | true | true | 644 | exit 0, 100644 0 |
| a03 | none | true | true | 664 | exit 0, 100644 0 |
| b03 | 100644 | true | true | 664 | exit 0, 100644 0 |
| c03 | 100755 | true | true | 664 | exit 0, 100644 0 |
| a04 | none | true | true | 666 | exit 0, 100644 0 |
| b04 | 100644 | true | true | 666 | exit 0, 100644 0 |
| c04 | 100755 | true | true | 666 | exit 0, 100644 0 |
| a05 | none | true | true | 700 | exit 0, 100755 0 |
| b05 | 100644 | true | true | 700 | exit 0, 100755 0 |
| c05 | 100755 | true | true | 700 | exit 0, 100755 0 |
| a06 | none | true | true | 755 | exit 0, 100755 0 |
| b06 | 100644 | true | true | 755 | exit 0, 100755 0 |
| c06 | 100755 | true | true | 755 | exit 0, 100755 0 |
| a07 | none | true | true | 775 | exit 0, 100755 0 |
| b07 | 100644 | true | true | 775 | exit 0, 100755 0 |
| c07 | 100755 | true | true | 775 | exit 0, 100755 0 |
| a08 | none | true | true | 777 | exit 0, 100755 0 |
| b08 | 100644 | true | true | 777 | exit 0, 100755 0 |
| c08 | 100755 | true | true | 777 | exit 0, 100755 0 |
| a09 | none | true | true | 744 | exit 0, 100755 0 |
| b09 | 100644 | true | true | 744 | exit 0, 100755 0 |
| c09 | 100755 | true | true | 744 | exit 0, 100755 0 |
| a10 | none | true | true | 654 | exit 0, 100644 0 |
| b10 | 100644 | true | true | 654 | exit 0, 100644 0 |
| c10 | 100755 | true | true | 654 | exit 0, 100644 0 |
| a11 | none | true | true | 645 | exit 0, 100644 0 |
| b11 | 100644 | true | true | 645 | exit 0, 100644 0 |
| c11 | 100755 | true | true | 645 | exit 0, 100644 0 |
| a12 | none | true | true | 400 | exit 0, 100644 0 |
| b12 | 100644 | true | true | 400 | exit 0, 100644 0 |
| c12 | 100755 | true | true | 400 | exit 0, 100644 0 |
| a13 | none | true | true | 500 | exit 0, 100755 0 |
| b13 | 100644 | true | true | 500 | exit 0, 100755 0 |
| c13 | 100755 | true | true | 500 | exit 0, 100755 0 |
| d01 | none | false | true | 644 | exit 0, 100644 0 |
| d02 | none | false | true | 755 | exit 0, 100644 0 |
| d03 | none | true | false | 644 | exit 0, 100644 0 |
| d04 | none | true | false | 755 | exit 0, 100755 0 |
| d05 | none | false | false | 644 | exit 0, 100644 0 |
| d06 | none | false | false | 755 | exit 0, 100644 0 |
| d07 | 100644 | false | true | 644 | exit 0, 100644 0 |
| d08 | 100644 | false | true | 755 | exit 0, 100644 0 |
| d09 | 100644 | true | false | 644 | exit 0, 100644 0 |
| d10 | 100644 | true | false | 755 | exit 0, 100755 0 |
| d11 | 100644 | false | false | 644 | exit 0, 100644 0 |
| d12 | 100644 | false | false | 755 | exit 0, 100644 0 |
| d13 | 100755 | false | true | 644 | exit 0, 100755 0 |
| d14 | 100755 | false | true | 755 | exit 0, 100755 0 |
| d15 | 100755 | true | false | 644 | exit 0, 100644 0 |
| d16 | 100755 | true | false | 755 | exit 0, 100755 0 |
| d17 | 100755 | false | false | 644 | exit 0, 100755 0 |
| d18 | 100755 | false | false | 755 | exit 0, 100755 0 |
| d19 | 120000 | false | true | 644 | exit 0, 100644 0 |
| d20 | 120000 | false | true | 755 | exit 0, 100644 0 |
| d21 | 120000 | true | false | 644 | exit 0, 120000 0 |
| d22 | 120000 | true | false | 755 | exit 0, 120000 0 |
| d23 | 120000 | false | false | 644 | exit 0, 120000 0 |
| d24 | 120000 | false | false | 755 | exit 0, 120000 0 |

## Taking one side of a conflict

Both sides changed `f`; the two modes are those of our and their commit. `git checkout --ours|--theirs -- f`, then `git add -A -- f`.

| id | ours | theirs | side | core.filemode | Git: entry after, the file |
| --- | --- | --- | --- | --- | --- |
| k01 | 644 | 755 | --ours | true | 100644 0, executable on the disk: false |
| k02 | 644 | 755 | --ours | false | 100644 0, executable on the disk: false |
| k03 | 644 | 755 | --theirs | true | 100755 0, executable on the disk: true |
| k04 | 644 | 755 | --theirs | false | 100644 0, executable on the disk: true |
| k05 | 755 | 644 | --ours | true | 100755 0, executable on the disk: true |
| k06 | 755 | 644 | --ours | false | 100755 0, executable on the disk: true |
| k07 | 755 | 644 | --theirs | true | 100644 0, executable on the disk: false |
| k08 | 755 | 644 | --theirs | false | 100755 0, executable on the disk: false |

## A mode that a tree holds

Two commits with one file of the same content; the second and third columns are the modes as stored in their trees. `git diff --name-status` between them, and `git ls-tree` of the second.

| id | first tree | second tree | Git |
| --- | --- | --- | --- |
| t01 | 100644 | 100664 | ls-tree shows 100644, diff says (empty) |
| t02 | 100644 | 100600 | ls-tree shows 100644, diff says (empty) |
| t03 | 100644 | 100700 | ls-tree shows 100755, diff says `M\tf\n` |
| t04 | 100755 | 100775 | ls-tree shows 100755, diff says (empty) |
| t05 | 100755 | 100744 | ls-tree shows 100755, diff says (empty) |
| t06 | 100644 | 100654 | ls-tree shows 100644, diff says (empty) |
| t07 | 100755 | 100777 | ls-tree shows 100755, diff says (empty) |
| t08 | 100664 | 100600 | ls-tree shows 100644, diff says (empty) |
| t09 | 100644 | 100755 | ls-tree shows 100755, diff says `M\tf\n` |
| t10 | 100644 | 120000 | ls-tree shows 120000, diff says `T\tf\n` |
| t11 | 120000 | 120777 | ls-tree shows 120000, diff says (empty) |
| t12 | 100644 | 100444 | ls-tree shows 100644, diff says (empty) |

## Where the engine differs today

No line differs.
