# A configuration file as Git 2.56.1 reads and edits it

Every line was recorded by running Git 2.56.1 on Linux in disposable repositories; nothing here comes from Git's source.
Text in backticks is bytes: `\n` a line end, `\t` a tab, `\r` a carriage return, `\xNN` any other byte, `\x7c` a vertical
bar, `\\` one backslash.

Tests: `crates/sgd_core/tests/native_sheet_config.rs` (read, unset, write) and `native_sheet_config_branches.rs` (a branch
deleted or renamed). The id of a line is the id of its case. "key" is the name given to `git config --file <file>`.

## Reading a value

`git config --file <file> --get <key>`

| id | file before | key | Git: exit, then what it printed or left |
| --- | --- | --- | --- |
| h01 | `[one] # said\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| h02 | `[one] ; said\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| h03 | `[one]# said\n\tkey = 1\n\tother = 2\n` | `one.key` | exit 0, `1` |
| h04 | `# about one\n[one]\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| h05 | `# about the file\n\n[one]\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| h06 | `[two]\n\tx = 1\n# about one\n[one]\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| h07 | `[one]\n\tkey = 1\n\n# about two\n[two]\n\tx = 1\n` | `one.key` | exit 0, `1` |
| h08 | `[one]\n\t# about the key\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| h09 | `[one]\n\tkey = 1\n\t# after the key\n` | `one.key` | exit 0, `1` |
| h10 | `[one]\n\tkey = 1\n\n\t; after an empty line\n` | `one.key` | exit 0, `1` |
| h11 | `[one]\n\tkey = 1 # said\n` | `one.key` | exit 0, `1` |
| h12 | `[one] key = 1 # said\n` | `one.key` | exit 0, `1` |
| h13 | `[one] key = 1\n\tother = 2\n` | `one.key` | exit 0, `1` |
| h14 | `[one]\n\n\tkey = 1\n\n` | `one.key` | exit 0, `1` |
| h15 | `[two]\n\tx = 1\n\n[one]\n\tkey = 1\n\n[three]\n\ty = 1\n` | `one.key` | exit 0, `1` |
| c01 | `[one]\n\tkey = a\\\nb\n\tother = 2\n` | `one.key` | exit 0, `ab` |
| c02 | `[one]\n\tkey = a \\\n\t\tb\n` | `one.key` | exit 0, `a \t\tb` |
| c03 | `[one]\n\tkey = a\\\n\\\nb\n` | `one.key` | exit 0, `ab` |
| c04 | `[one]\n\tkey = a\\` | `one.key` | exit 0, `a` |
| c05 | `[one]\n\tkey = a\\\n` | `one.key` | exit 0, `a` |
| c06 | `[one]\n\tkey = "a\\\nb"\n` | `one.key` | exit 0, `ab` |
| c07 | `[one]\n\t# said \\\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| c08 | `[one]\n\tkey = 1 # said \\\n\tother = 2\n` | `one.other` | exit 0, `2` |
| c09 | `[one]\r\n\tkey = a\\\r\nb\r\n\tother = 2\r\n` | `one.key` | exit 0, `ab` |
| c10 | `[one]\n\tother = a\\\n[two]\n\tkey = 1\n` | `two.key` | exit 1 |
| q01 | `[one]\n\tkey = "a b"\n` | `one.key` | exit 0, `a b` |
| q02 | `[one]\n\tkey = " a "\n` | `one.key` | exit 0, ` a ` |
| q03 | `[one]\n\tkey = a"b"c\n` | `one.key` | exit 0, `abc` |
| q04 | `[one]\n\tkey = "a;b#c"\n` | `one.key` | exit 0, `a;b#c` |
| q05 | `[one]\n\tkey = a#b\n` | `one.key` | exit 0, `a` |
| q06 | `[one]\n\tkey = a ;b\n` | `one.key` | exit 0, `a` |
| q07 | `[one]\n\tkey = "abc\n` | `one.key` | exit 128 |
| q08 | `[one]\n\tkey = "a" # said\n` | `one.key` | exit 0, `a` |
| q09 | `[one]\n\tkey = ""\n` | `one.key` | exit 0, (empty) |
| q10 | `[one]\n\tkey =    spaced    out    \n` | `one.key` | exit 0, `spaced    out` |
| q11 | `[one]\n\tkey = a\tb\n` | `one.key` | exit 0, `a\tb` |
| q12 | `[one]\n\tkey = "a""b"\n` | `one.key` | exit 0, `ab` |
| q13 | `[one]\n\t\tkey\t=\t1\t\n` | `one.key` | exit 0, `1` |
| q14 | `[one]\n\tkey =\n` | `one.key` | exit 0, (empty) |
| q15 | `[one]\n\tkey\n\tother = 2\n` | `one.key` | exit 0, (empty) |
| q16 | `[one]\n\tkey # said\n` | `one.key` | exit 128 |
| q17 | `[one]\n\x0bkey = 1\n` | `one.key` | exit 128 |
| q18 | `[one]\n\tkey = 1\x0c\n` | `one.key` | exit 0, `1\x0c` |
| q19 | `[one]\n\tkey = a "  " b\n` | `one.key` | exit 0, `a    b` |
| e01 | `[one]\n\tkey = a\\nb\n` | `one.key` | exit 0, `a\nb` |
| e02 | `[one]\n\tkey = a\\tb\n` | `one.key` | exit 0, `a\tb` |
| e03 | `[one]\n\tkey = a\\bb\n` | `one.key` | exit 0, `a\x08b` |
| e04 | `[one]\n\tkey = a\\\\b\n` | `one.key` | exit 0, `a\\b` |
| e05 | `[one]\n\tkey = a\\"b\n` | `one.key` | exit 0, `a"b` |
| e06 | `[one]\n\tkey = a\\xb\n` | `one.key` | exit 128 |
| e07 | `[one]\n\tkey = a\\ b\n` | `one.key` | exit 128 |
| e08 | `[one]\n\tkey = a\\rb\n` | `one.key` | exit 128 |
| s01 | `[one]\n\tkey = 1\n[one]\n\tother = 2\n` | `one.key` | exit 0, `1` |
| s02 | `[one]\n\tother = 2\n[one]\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| s03 | `[one]\n[one]\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| s04 | `[one]\n\tkey = 1\n[one]\n` | `one.key` | exit 0, `1` |
| s05 | `[one]\n\tkey = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n` | `one.key` | exit 0, `1` |
| s06 | `[one]\n\tkey = 1\n[one]\n\tkey = 2\n` | `one.key` | exit 0, `2` |
| s07 | `[one]\n\tkey = 1\n\tkey = 2\n` | `one.key` | exit 0, `2` |
| s08 | `[one]\n\tother = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n` | `one.key` | exit 1 |
| s09 | `[one]\n\tkey = 1\n[One]\n\tother = 2\n` | `one.key` | exit 0, `1` |
| n01 | `[one "a.b"]\n\tkey = 1\n` | `one.a.b.key` | exit 0, `1` |
| n02 | `[one "a \\"q\\" b"]\n\tkey = 1\n` | `one.a "q" b.key` | exit 0, `1` |
| n03 | `[one "back\\\\slash"]\n\tkey = 1\n` | `one.back\slash.key` | exit 0, `1` |
| n04 | `[one "x\\y"]\n\tkey = 1\n` | `one.xy.key` | exit 0, `1` |
| n05 | `[one.Sub]\n\tkey = 1\n` | `one.sub.key` | exit 0, `1` |
| n06 | `[one.Sub]\n\tkey = 1\n` | `one.Sub.key` | exit 1 |
| n07 | `[one "Sub"]\n\tkey = 1\n` | `one.sub.key` | exit 1 |
| n08 | `[one "Sub"]\n\tkey = 1\n` | `ONE.Sub.KEY` | exit 0, `1` |
| n09 | `[One]\n\tKey = 1\n` | `one.key` | exit 0, `1` |
| n10 | `[one "s]"]\n\tkey = 1\n` | `one.s].key` | exit 0, `1` |
| n11 | `[one "a b"]\n\tkey = 1\n` | `one.a b.key` | exit 0, `1` |
| n12 | `[one "s" ]\n\tkey = 1\n` | `one.s.key` | exit 128 |
| n13 | `[ one ]\n\tkey = 1\n` | `one.key` | exit 128 |
| n14 | `[one  "s"]\n\tkey = 1\n` | `one.s.key` | exit 0, `1` |
| n15 | `[one ""]\n\tkey = 1\n` | `one..key` | exit 0, `1` |
| n16 | `[one "a#b;c"]\n\tkey = 1\n` | `one.a#b;c.key` | exit 0, `1` |
| n17 | `[one.a.b]\n\tkey = 1\n` | `one.a.b.key` | exit 0, `1` |
| n18 | `[on-e]\n\tke-y1 = 1\n` | `on-e.ke-y1` | exit 0, `1` |
| n19 | `[one "s"]\n\tkey = 1\n[one.s]\n\tother = 2\n` | `one.s.key` | exit 0, `1` |
| n20 | `[one "b\xc3\xa9"]\n\tkey = \xc3\xa9\n` | `one.bé.key` | exit 0, `\xc3\xa9` |
| m01 | `[empty]\n[one]\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| m02 | `[one]\n\tkey = 1\n[empty]\n` | `one.key` | exit 0, `1` |
| m03 | `[one]\n\n[two]\n\tx = 1\n` | `one.key` | exit 1 |
| m04 | `[one]\n\tkey = 1\n\n\n[two]\n\tx = 1\n` | `one.key` | exit 0, `1` |
| m05 | `[one]\n` | `one.key` | exit 1 |
| m06 | (empty) | `one.key` | exit 1 |
| m07 | `# only a comment\n` | `one.key` | exit 1 |
| l01 | `[one]\r\n\tkey = 1\r\n[two]\r\n\tx = 1\r\n` | `one.key` | exit 0, `1` |
| l02 | `[one]\r\n\tkey = 1\r\n\tother = 2\r\n` | `one.key` | exit 0, `1` |
| l03 | `[one]\n\tkey = 1\r\n\tother = 2\n` | `one.key` | exit 0, `1` |
| l04 | `[one]\r\tkey = 1\r` | `one.key` | exit 0, `1` |
| l05 | `\xef\xbb\xbf[one]\n\tkey = 1\n` | `one.key` | exit 0, `1` |
| l06 | `\xef\xbb\xbf# said\n[one]\n\tkey = 1\n\tother = 2\n` | `one.key` | exit 0, `1` |
| l07 | `\xef\xbb\xbf[one]\n\tkey = 1\n[two]\n\tx = 1\n` | `one.key` | exit 0, `1` |
| l08 | `[one]\n\tkey = 1` | `one.key` | exit 0, `1` |
| l09 | `[one]` | `one.key` | exit 1 |
| l10 | `[one]\n\tkey = 1\n[two]\n\tx = 1` | `one.key` | exit 0, `1` |
| l11 | `[one]\n\tkey = 1\n# end` | `one.key` | exit 0, `1` |
| l12 | `[two]\n\tx = 1` | `one.key` | exit 1 |
| l13 | `[one]\n\tkey = 1\n\tother = 2` | `one.key` | exit 0, `1` |
| d01 | `[one\n\tkey = 1\n` | `one.key` | exit 128 |
| d02 | `[one]\n\tkey = 1\n[two\n` | `one.key` | exit 128 |
| d03 | `[one]\n\tkey = 1\n\t= x\n` | `one.key` | exit 128 |
| d04 | `[one]\n\t1key = 1\n\tkey = 1\n` | `one.key` | exit 128 |
| d05 | `[one]\n\tkey_a = 1\n\tkey = 1\n` | `one.key` | exit 128 |
| d06 | `key = 1\n[one]\n\tkey = 2\n` | `one.key` | exit 0, `2` |
| d07 | `[]\n\tkey = 1\n[one]\n\tkey = 1\n` | `one.key` | exit 128 |
| d08 | `[one]\n\tkey 1\n` | `one.key` | exit 128 |
| d09 | `[one]\n\tkey = a\x00b\n` | `one.key` | exit 0, `a` |
| d10 | `[one]\n\tkey = 1\n[one "x]\n` | `one.key` | exit 128 |
| d11 | `[one]\n\t-key = 1\n\tkey = 1\n` | `one.key` | exit 128 |
| d12 | `[one]\n\tkey = 1\n]\n` | `one.key` | exit 128 |

## Removing a setting

`git config --file <file> --unset <key>`. Exit 5: nothing was removed.

| id | file before | key | Git: exit, then what it printed or left |
| --- | --- | --- | --- |
| h01 | `[one] # said\n\tkey = 1\n` | `one.key` | exit 0, file `[one] # said\n` |
| h02 | `[one] ; said\n\tkey = 1\n` | `one.key` | exit 0, file `[one] ; said\n` |
| h03 | `[one]# said\n\tkey = 1\n\tother = 2\n` | `one.key` | exit 0, file `[one]# said\n\tother = 2\n` |
| h04 | `# about one\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `# about one\n[one]\n` |
| h05 | `# about the file\n\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `# about the file\n\n[one]\n` |
| h06 | `[two]\n\tx = 1\n# about one\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `[two]\n\tx = 1\n# about one\n[one]\n` |
| h07 | `[one]\n\tkey = 1\n\n# about two\n[two]\n\tx = 1\n` | `one.key` | exit 0, file `[one]\n\n# about two\n[two]\n\tx = 1\n` |
| h08 | `[one]\n\t# about the key\n\tkey = 1\n` | `one.key` | exit 0, file `[one]\n\t# about the key\n` |
| h09 | `[one]\n\tkey = 1\n\t# after the key\n` | `one.key` | exit 0, file `[one]\n\t# after the key\n` |
| h10 | `[one]\n\tkey = 1\n\n\t; after an empty line\n` | `one.key` | exit 0, file `[one]\n\n\t; after an empty line\n` |
| h11 | `[one]\n\tkey = 1 # said\n` | `one.key` | exit 0, file (empty) |
| h12 | `[one] key = 1 # said\n` | `one.key` | exit 0, file (empty) |
| h13 | `[one] key = 1\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tother = 2\n` |
| h14 | `[one]\n\n\tkey = 1\n\n` | `one.key` | exit 0, file (empty) |
| h15 | `[two]\n\tx = 1\n\n[one]\n\tkey = 1\n\n[three]\n\ty = 1\n` | `one.key` | exit 0, file `[two]\n\tx = 1\n[three]\n\ty = 1\n` |
| c01 | `[one]\n\tkey = a\\\nb\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tother = 2\n` |
| c02 | `[one]\n\tkey = a \\\n\t\tb\n` | `one.key` | exit 0, file (empty) |
| c03 | `[one]\n\tkey = a\\\n\\\nb\n` | `one.key` | exit 0, file (empty) |
| c04 | `[one]\n\tkey = a\\` | `one.key` | exit 0, file (empty) |
| c05 | `[one]\n\tkey = a\\\n` | `one.key` | exit 0, file (empty) |
| c06 | `[one]\n\tkey = "a\\\nb"\n` | `one.key` | exit 0, file (empty) |
| c07 | `[one]\n\t# said \\\n\tkey = 1\n` | `one.key` | exit 0, file `[one]\n\t# said \\\n` |
| c08 | `[one]\n\tkey = 1 # said \\\n\tother = 2\n` | `one.other` | exit 0, file `[one]\n\tkey = 1 # said \\\n` |
| c09 | `[one]\r\n\tkey = a\\\r\nb\r\n\tother = 2\r\n` | `one.key` | exit 0, file `[one]\r\n\tother = 2\r\n` |
| c10 | `[one]\n\tother = a\\\n[two]\n\tkey = 1\n` | `two.key` | exit 5, file unchanged |
| q01 | `[one]\n\tkey = "a b"\n` | `one.key` | exit 0, file (empty) |
| q02 | `[one]\n\tkey = " a "\n` | `one.key` | exit 0, file (empty) |
| q03 | `[one]\n\tkey = a"b"c\n` | `one.key` | exit 0, file (empty) |
| q04 | `[one]\n\tkey = "a;b#c"\n` | `one.key` | exit 0, file (empty) |
| q05 | `[one]\n\tkey = a#b\n` | `one.key` | exit 0, file (empty) |
| q06 | `[one]\n\tkey = a ;b\n` | `one.key` | exit 0, file (empty) |
| q07 | `[one]\n\tkey = "abc\n` | `one.key` | exit 128, file unchanged |
| q08 | `[one]\n\tkey = "a" # said\n` | `one.key` | exit 0, file (empty) |
| q09 | `[one]\n\tkey = ""\n` | `one.key` | exit 0, file (empty) |
| q10 | `[one]\n\tkey =    spaced    out    \n` | `one.key` | exit 0, file (empty) |
| q11 | `[one]\n\tkey = a\tb\n` | `one.key` | exit 0, file (empty) |
| q12 | `[one]\n\tkey = "a""b"\n` | `one.key` | exit 0, file (empty) |
| q13 | `[one]\n\t\tkey\t=\t1\t\n` | `one.key` | exit 0, file (empty) |
| q14 | `[one]\n\tkey =\n` | `one.key` | exit 0, file (empty) |
| q15 | `[one]\n\tkey\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tother = 2\n` |
| q16 | `[one]\n\tkey # said\n` | `one.key` | exit 128, file unchanged |
| q17 | `[one]\n\x0bkey = 1\n` | `one.key` | exit 128, file unchanged |
| q18 | `[one]\n\tkey = 1\x0c\n` | `one.key` | exit 0, file (empty) |
| q19 | `[one]\n\tkey = a "  " b\n` | `one.key` | exit 0, file (empty) |
| e01 | `[one]\n\tkey = a\\nb\n` | `one.key` | exit 0, file (empty) |
| e02 | `[one]\n\tkey = a\\tb\n` | `one.key` | exit 0, file (empty) |
| e03 | `[one]\n\tkey = a\\bb\n` | `one.key` | exit 0, file (empty) |
| e04 | `[one]\n\tkey = a\\\\b\n` | `one.key` | exit 0, file (empty) |
| e05 | `[one]\n\tkey = a\\"b\n` | `one.key` | exit 0, file (empty) |
| e06 | `[one]\n\tkey = a\\xb\n` | `one.key` | exit 128, file unchanged |
| e07 | `[one]\n\tkey = a\\ b\n` | `one.key` | exit 128, file unchanged |
| e08 | `[one]\n\tkey = a\\rb\n` | `one.key` | exit 128, file unchanged |
| s01 | `[one]\n\tkey = 1\n[one]\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n[one]\n\tother = 2\n` |
| s02 | `[one]\n\tother = 2\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `[one]\n\tother = 2\n` |
| s03 | `[one]\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file (empty) |
| s04 | `[one]\n\tkey = 1\n[one]\n` | `one.key` | exit 0, file (empty) |
| s05 | `[one]\n\tkey = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n` | `one.key` | exit 0, file `[two]\n\tx = 1\n[one]\n\ty = 2\n` |
| s06 | `[one]\n\tkey = 1\n[one]\n\tkey = 2\n` | `one.key` | exit 5, file unchanged |
| s07 | `[one]\n\tkey = 1\n\tkey = 2\n` | `one.key` | exit 5, file unchanged |
| s08 | `[one]\n\tother = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n` | `one.key` | exit 5, file unchanged |
| s09 | `[one]\n\tkey = 1\n[One]\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n[One]\n\tother = 2\n` |
| n01 | `[one "a.b"]\n\tkey = 1\n` | `one.a.b.key` | exit 0, file (empty) |
| n02 | `[one "a \\"q\\" b"]\n\tkey = 1\n` | `one.a "q" b.key` | exit 0, file (empty) |
| n03 | `[one "back\\\\slash"]\n\tkey = 1\n` | `one.back\slash.key` | exit 0, file (empty) |
| n04 | `[one "x\\y"]\n\tkey = 1\n` | `one.xy.key` | exit 0, file (empty) |
| n05 | `[one.Sub]\n\tkey = 1\n` | `one.sub.key` | exit 0, file (empty) |
| n06 | `[one.Sub]\n\tkey = 1\n` | `one.Sub.key` | exit 5, file unchanged |
| n07 | `[one "Sub"]\n\tkey = 1\n` | `one.sub.key` | exit 5, file unchanged |
| n08 | `[one "Sub"]\n\tkey = 1\n` | `ONE.Sub.KEY` | exit 0, file (empty) |
| n09 | `[One]\n\tKey = 1\n` | `one.key` | exit 0, file (empty) |
| n10 | `[one "s]"]\n\tkey = 1\n` | `one.s].key` | exit 0, file (empty) |
| n11 | `[one "a b"]\n\tkey = 1\n` | `one.a b.key` | exit 0, file (empty) |
| n12 | `[one "s" ]\n\tkey = 1\n` | `one.s.key` | exit 3, file unchanged |
| n13 | `[ one ]\n\tkey = 1\n` | `one.key` | exit 3, file unchanged |
| n14 | `[one  "s"]\n\tkey = 1\n` | `one.s.key` | exit 0, file (empty) |
| n15 | `[one ""]\n\tkey = 1\n` | `one..key` | exit 0, file (empty) |
| n16 | `[one "a#b;c"]\n\tkey = 1\n` | `one.a#b;c.key` | exit 0, file (empty) |
| n17 | `[one.a.b]\n\tkey = 1\n` | `one.a.b.key` | exit 0, file (empty) |
| n18 | `[on-e]\n\tke-y1 = 1\n` | `on-e.ke-y1` | exit 0, file (empty) |
| n19 | `[one "s"]\n\tkey = 1\n[one.s]\n\tother = 2\n` | `one.s.key` | exit 0, file `[one "s"]\n[one.s]\n\tother = 2\n` |
| n20 | `[one "b\xc3\xa9"]\n\tkey = \xc3\xa9\n` | `one.bé.key` | exit 0, file (empty) |
| m01 | `[empty]\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `[empty]\n` |
| m02 | `[one]\n\tkey = 1\n[empty]\n` | `one.key` | exit 0, file `[empty]\n` |
| m03 | `[one]\n\n[two]\n\tx = 1\n` | `one.key` | exit 5, file unchanged |
| m04 | `[one]\n\tkey = 1\n\n\n[two]\n\tx = 1\n` | `one.key` | exit 0, file `[two]\n\tx = 1\n` |
| m05 | `[one]\n` | `one.key` | exit 5, file unchanged |
| m06 | (empty) | `one.key` | exit 5, file unchanged |
| m07 | `# only a comment\n` | `one.key` | exit 5, file unchanged |
| l01 | `[one]\r\n\tkey = 1\r\n[two]\r\n\tx = 1\r\n` | `one.key` | exit 0, file `[two]\r\n\tx = 1\r\n` |
| l02 | `[one]\r\n\tkey = 1\r\n\tother = 2\r\n` | `one.key` | exit 0, file `[one]\r\n\tother = 2\r\n` |
| l03 | `[one]\n\tkey = 1\r\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tother = 2\n` |
| l04 | `[one]\r\tkey = 1\r` | `one.key` | exit 0, file (empty) |
| l05 | `\xef\xbb\xbf[one]\n\tkey = 1\n` | `one.key` | exit 0, file `\xef\xbb\xbf\n` |
| l06 | `\xef\xbb\xbf# said\n[one]\n\tkey = 1\n\tother = 2\n` | `one.key` | exit 0, file `\xef\xbb\xbf# said\n[one]\n\tother = 2\n` |
| l07 | `\xef\xbb\xbf[one]\n\tkey = 1\n[two]\n\tx = 1\n` | `one.key` | exit 0, file `\xef\xbb\xbf\n[two]\n\tx = 1\n` |
| l08 | `[one]\n\tkey = 1` | `one.key` | exit 0, file (empty) |
| l09 | `[one]` | `one.key` | exit 5, file unchanged |
| l10 | `[one]\n\tkey = 1\n[two]\n\tx = 1` | `one.key` | exit 0, file `[two]\n\tx = 1` |
| l11 | `[one]\n\tkey = 1\n# end` | `one.key` | exit 0, file `[one]\n# end` |
| l12 | `[two]\n\tx = 1` | `one.key` | exit 5, file unchanged |
| l13 | `[one]\n\tkey = 1\n\tother = 2` | `one.key` | exit 0, file `[one]\n\tother = 2` |
| d01 | `[one\n\tkey = 1\n` | `one.key` | exit 3, file unchanged |
| d02 | `[one]\n\tkey = 1\n[two\n` | `one.key` | exit 3, file unchanged |
| d03 | `[one]\n\tkey = 1\n\t= x\n` | `one.key` | exit 128, file unchanged |
| d04 | `[one]\n\t1key = 1\n\tkey = 1\n` | `one.key` | exit 128, file unchanged |
| d05 | `[one]\n\tkey_a = 1\n\tkey = 1\n` | `one.key` | exit 128, file unchanged |
| d06 | `key = 1\n[one]\n\tkey = 2\n` | `one.key` | exit 0, file `key = 1\n` |
| d07 | `[]\n\tkey = 1\n[one]\n\tkey = 1\n` | `one.key` | exit 3, file unchanged |
| d08 | `[one]\n\tkey 1\n` | `one.key` | exit 128, file unchanged |
| d09 | `[one]\n\tkey = a\x00b\n` | `one.key` | exit 0, file (empty) |
| d10 | `[one]\n\tkey = 1\n[one "x]\n` | `one.key` | exit 3, file unchanged |
| d11 | `[one]\n\t-key = 1\n\tkey = 1\n` | `one.key` | exit 128, file unchanged |
| d12 | `[one]\n\tkey = 1\n]\n` | `one.key` | exit 128, file unchanged |

## Writing a setting

`git config --file <file> <key> "new value"`

| id | file before | key | Git: exit, then what it printed or left |
| --- | --- | --- | --- |
| h01 | `[one] # said\n\tkey = 1\n` | `one.key` | exit 0, file `[one] # said\n\tkey = new value\n` |
| h02 | `[one] ; said\n\tkey = 1\n` | `one.key` | exit 0, file `[one] ; said\n\tkey = new value\n` |
| h03 | `[one]# said\n\tkey = 1\n\tother = 2\n` | `one.key` | exit 0, file `[one]# said\n\tkey = new value\n\tother = 2\n` |
| h04 | `# about one\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `# about one\n[one]\n\tkey = new value\n` |
| h05 | `# about the file\n\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `# about the file\n\n[one]\n\tkey = new value\n` |
| h06 | `[two]\n\tx = 1\n# about one\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `[two]\n\tx = 1\n# about one\n[one]\n\tkey = new value\n` |
| h07 | `[one]\n\tkey = 1\n\n# about two\n[two]\n\tx = 1\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\n# about two\n[two]\n\tx = 1\n` |
| h08 | `[one]\n\t# about the key\n\tkey = 1\n` | `one.key` | exit 0, file `[one]\n\t# about the key\n\tkey = new value\n` |
| h09 | `[one]\n\tkey = 1\n\t# after the key\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\t# after the key\n` |
| h10 | `[one]\n\tkey = 1\n\n\t; after an empty line\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\n\t; after an empty line\n` |
| h11 | `[one]\n\tkey = 1 # said\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| h12 | `[one] key = 1 # said\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| h13 | `[one] key = 1\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\tother = 2\n` |
| h14 | `[one]\n\n\tkey = 1\n\n` | `one.key` | exit 0, file `[one]\n\n\tkey = new value\n\n` |
| h15 | `[two]\n\tx = 1\n\n[one]\n\tkey = 1\n\n[three]\n\ty = 1\n` | `one.key` | exit 0, file `[two]\n\tx = 1\n\n[one]\n\tkey = new value\n\n[three]\n\ty = 1\n` |
| c01 | `[one]\n\tkey = a\\\nb\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\tother = 2\n` |
| c02 | `[one]\n\tkey = a \\\n\t\tb\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| c03 | `[one]\n\tkey = a\\\n\\\nb\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| c04 | `[one]\n\tkey = a\\` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| c05 | `[one]\n\tkey = a\\\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| c06 | `[one]\n\tkey = "a\\\nb"\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| c07 | `[one]\n\t# said \\\n\tkey = 1\n` | `one.key` | exit 0, file `[one]\n\t# said \\\n\tkey = new value\n` |
| c08 | `[one]\n\tkey = 1 # said \\\n\tother = 2\n` | `one.other` | exit 0, file `[one]\n\tkey = 1 # said \\\n\tother = new value\n` |
| c09 | `[one]\r\n\tkey = a\\\r\nb\r\n\tother = 2\r\n` | `one.key` | exit 0, file `[one]\r\n\tkey = new value\n\tother = 2\r\n` |
| c10 | `[one]\n\tother = a\\\n[two]\n\tkey = 1\n` | `two.key` | exit 0, file `[one]\n\tother = a\\\n[two]\n\tkey = 1\n[two]\n\tkey = new value\n` |
| q01 | `[one]\n\tkey = "a b"\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q02 | `[one]\n\tkey = " a "\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q03 | `[one]\n\tkey = a"b"c\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q04 | `[one]\n\tkey = "a;b#c"\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q05 | `[one]\n\tkey = a#b\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q06 | `[one]\n\tkey = a ;b\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q07 | `[one]\n\tkey = "abc\n` | `one.key` | exit 128, file unchanged |
| q08 | `[one]\n\tkey = "a" # said\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q09 | `[one]\n\tkey = ""\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q10 | `[one]\n\tkey =    spaced    out    \n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q11 | `[one]\n\tkey = a\tb\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q12 | `[one]\n\tkey = "a""b"\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q13 | `[one]\n\t\tkey\t=\t1\t\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q14 | `[one]\n\tkey =\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q15 | `[one]\n\tkey\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\tother = 2\n` |
| q16 | `[one]\n\tkey # said\n` | `one.key` | exit 128, file unchanged |
| q17 | `[one]\n\x0bkey = 1\n` | `one.key` | exit 128, file unchanged |
| q18 | `[one]\n\tkey = 1\x0c\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| q19 | `[one]\n\tkey = a "  " b\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| e01 | `[one]\n\tkey = a\\nb\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| e02 | `[one]\n\tkey = a\\tb\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| e03 | `[one]\n\tkey = a\\bb\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| e04 | `[one]\n\tkey = a\\\\b\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| e05 | `[one]\n\tkey = a\\"b\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| e06 | `[one]\n\tkey = a\\xb\n` | `one.key` | exit 128, file unchanged |
| e07 | `[one]\n\tkey = a\\ b\n` | `one.key` | exit 128, file unchanged |
| e08 | `[one]\n\tkey = a\\rb\n` | `one.key` | exit 128, file unchanged |
| s01 | `[one]\n\tkey = 1\n[one]\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n[one]\n\tother = 2\n` |
| s02 | `[one]\n\tother = 2\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `[one]\n\tother = 2\n[one]\n\tkey = new value\n` |
| s03 | `[one]\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `[one]\n[one]\n\tkey = new value\n` |
| s04 | `[one]\n\tkey = 1\n[one]\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n[one]\n` |
| s05 | `[one]\n\tkey = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n[two]\n\tx = 1\n[one]\n\ty = 2\n` |
| s06 | `[one]\n\tkey = 1\n[one]\n\tkey = 2\n` | `one.key` | exit 5, file unchanged |
| s07 | `[one]\n\tkey = 1\n\tkey = 2\n` | `one.key` | exit 5, file unchanged |
| s08 | `[one]\n\tother = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n` | `one.key` | exit 0, file `[one]\n\tother = 1\n[two]\n\tx = 1\n[one]\n\ty = 2\n\tkey = new value\n` |
| s09 | `[one]\n\tkey = 1\n[One]\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n[One]\n\tother = 2\n` |
| n01 | `[one "a.b"]\n\tkey = 1\n` | `one.a.b.key` | exit 0, file `[one "a.b"]\n\tkey = new value\n` |
| n02 | `[one "a \\"q\\" b"]\n\tkey = 1\n` | `one.a "q" b.key` | exit 0, file `[one "a \\"q\\" b"]\n\tkey = new value\n` |
| n03 | `[one "back\\\\slash"]\n\tkey = 1\n` | `one.back\slash.key` | exit 0, file `[one "back\\\\slash"]\n\tkey = new value\n` |
| n04 | `[one "x\\y"]\n\tkey = 1\n` | `one.xy.key` | exit 0, file `[one "x\\y"]\n\tkey = new value\n` |
| n05 | `[one.Sub]\n\tkey = 1\n` | `one.sub.key` | exit 0, file `[one.Sub]\n\tkey = new value\n` |
| n06 | `[one.Sub]\n\tkey = 1\n` | `one.Sub.key` | exit 0, file `[one.Sub]\n\tkey = 1\n\tkey = new value\n` |
| n07 | `[one "Sub"]\n\tkey = 1\n` | `one.sub.key` | exit 0, file `[one "Sub"]\n\tkey = 1\n[one "sub"]\n\tkey = new value\n` |
| n08 | `[one "Sub"]\n\tkey = 1\n` | `ONE.Sub.KEY` | exit 0, file `[one "Sub"]\n\tKEY = new value\n` |
| n09 | `[One]\n\tKey = 1\n` | `one.key` | exit 0, file `[One]\n\tkey = new value\n` |
| n10 | `[one "s]"]\n\tkey = 1\n` | `one.s].key` | exit 0, file `[one "s]"]\n\tkey = new value\n` |
| n11 | `[one "a b"]\n\tkey = 1\n` | `one.a b.key` | exit 0, file `[one "a b"]\n\tkey = new value\n` |
| n12 | `[one "s" ]\n\tkey = 1\n` | `one.s.key` | exit 3, file unchanged |
| n13 | `[ one ]\n\tkey = 1\n` | `one.key` | exit 3, file unchanged |
| n14 | `[one  "s"]\n\tkey = 1\n` | `one.s.key` | exit 0, file `[one  "s"]\n\tkey = new value\n` |
| n15 | `[one ""]\n\tkey = 1\n` | `one..key` | exit 0, file `[one ""]\n\tkey = new value\n` |
| n16 | `[one "a#b;c"]\n\tkey = 1\n` | `one.a#b;c.key` | exit 0, file `[one "a#b;c"]\n\tkey = new value\n` |
| n17 | `[one.a.b]\n\tkey = 1\n` | `one.a.b.key` | exit 0, file `[one.a.b]\n\tkey = new value\n` |
| n18 | `[on-e]\n\tke-y1 = 1\n` | `on-e.ke-y1` | exit 0, file `[on-e]\n\tke-y1 = new value\n` |
| n19 | `[one "s"]\n\tkey = 1\n[one.s]\n\tother = 2\n` | `one.s.key` | exit 0, file `[one "s"]\n\tkey = new value\n[one.s]\n\tother = 2\n` |
| n20 | `[one "b\xc3\xa9"]\n\tkey = \xc3\xa9\n` | `one.bé.key` | exit 0, file `[one "b\xc3\xa9"]\n\tkey = new value\n` |
| m01 | `[empty]\n[one]\n\tkey = 1\n` | `one.key` | exit 0, file `[empty]\n[one]\n\tkey = new value\n` |
| m02 | `[one]\n\tkey = 1\n[empty]\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n[empty]\n` |
| m03 | `[one]\n\n[two]\n\tx = 1\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\n[two]\n\tx = 1\n` |
| m04 | `[one]\n\tkey = 1\n\n\n[two]\n\tx = 1\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\n\n[two]\n\tx = 1\n` |
| m05 | `[one]\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| m06 | (empty) | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| m07 | `# only a comment\n` | `one.key` | exit 0, file `# only a comment\n[one]\n\tkey = new value\n` |
| l01 | `[one]\r\n\tkey = 1\r\n[two]\r\n\tx = 1\r\n` | `one.key` | exit 0, file `[one]\r\n\tkey = new value\n[two]\r\n\tx = 1\r\n` |
| l02 | `[one]\r\n\tkey = 1\r\n\tother = 2\r\n` | `one.key` | exit 0, file `[one]\r\n\tkey = new value\n\tother = 2\r\n` |
| l03 | `[one]\n\tkey = 1\r\n\tother = 2\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\tother = 2\n` |
| l04 | `[one]\r\tkey = 1\r` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| l05 | `\xef\xbb\xbf[one]\n\tkey = 1\n` | `one.key` | exit 0, file `\xef\xbb\xbf[one]\n\tkey = new value\n` |
| l06 | `\xef\xbb\xbf# said\n[one]\n\tkey = 1\n\tother = 2\n` | `one.key` | exit 0, file `\xef\xbb\xbf# said\n[one]\n\tkey = new value\n\tother = 2\n` |
| l07 | `\xef\xbb\xbf[one]\n\tkey = 1\n[two]\n\tx = 1\n` | `one.key` | exit 0, file `\xef\xbb\xbf[one]\n\tkey = new value\n[two]\n\tx = 1\n` |
| l08 | `[one]\n\tkey = 1` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| l09 | `[one]` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| l10 | `[one]\n\tkey = 1\n[two]\n\tx = 1` | `one.key` | exit 0, file `[one]\n\tkey = new value\n[two]\n\tx = 1` |
| l11 | `[one]\n\tkey = 1\n# end` | `one.key` | exit 0, file `[one]\n\tkey = new value\n# end` |
| l12 | `[two]\n\tx = 1` | `one.key` | exit 0, file `[two]\n\tx = 1\n[one]\n\tkey = new value\n` |
| l13 | `[one]\n\tkey = 1\n\tother = 2` | `one.key` | exit 0, file `[one]\n\tkey = new value\n\tother = 2` |
| d01 | `[one\n\tkey = 1\n` | `one.key` | exit 3, file unchanged |
| d02 | `[one]\n\tkey = 1\n[two\n` | `one.key` | exit 3, file unchanged |
| d03 | `[one]\n\tkey = 1\n\t= x\n` | `one.key` | exit 128, file unchanged |
| d04 | `[one]\n\t1key = 1\n\tkey = 1\n` | `one.key` | exit 128, file unchanged |
| d05 | `[one]\n\tkey_a = 1\n\tkey = 1\n` | `one.key` | exit 128, file unchanged |
| d06 | `key = 1\n[one]\n\tkey = 2\n` | `one.key` | exit 0, file `key = 1\n[one]\n\tkey = new value\n` |
| d07 | `[]\n\tkey = 1\n[one]\n\tkey = 1\n` | `one.key` | exit 3, file unchanged |
| d08 | `[one]\n\tkey 1\n` | `one.key` | exit 128, file unchanged |
| d09 | `[one]\n\tkey = a\x00b\n` | `one.key` | exit 0, file `[one]\n\tkey = new value\n` |
| d10 | `[one]\n\tkey = 1\n[one "x]\n` | `one.key` | exit 3, file unchanged |
| d11 | `[one]\n\t-key = 1\n\tkey = 1\n` | `one.key` | exit 128, file unchanged |
| d12 | `[one]\n\tkey = 1\n]\n` | `one.key` | exit 128, file unchanged |

## Deleting a branch

`git branch -D topic`: the branch `topic` exists; the shown text was appended to `.git/config`.

| id | what follows the settings of a new repository | Git: exit, then what stands there afterwards |
| --- | --- | --- |
| x01 | `[branch "topic"]\n\tremote = origin\n\tmerge = refs/heads/topic\n` | exit 0, (empty) |
| x02 | `[branch "topic"] # said\n\tremote = origin\n` | exit 0, (empty) |
| x03 | `# about topic\n[branch "topic"]\n\tremote = origin\n` | exit 0, `# about topic\n` |
| x04 | `[branch "topic"]\n\tremote = origin\n# about other\n[other]\n\tx = 1\n` | exit 0, `[other]\n\tx = 1\n` |
| x05 | `[branch "topic"]\n\tremote = origin\n\t# inside\n\n[other]\n\tx = 1\n` | exit 0, `[other]\n\tx = 1\n` |
| x06 | `[branch "topic"]\n\tremote = a\n[other]\n\tx = 1\n[branch "topic"]\n\tmerge = b\n` | exit 0, `[other]\n\tx = 1\n` |
| x07 | `[branch.topic]\n\tremote = origin\n` | exit 0, (empty) |
| x08 | `[Branch "topic"]\n\tremote = origin\n` | exit 0, `[Branch "topic"]\n\tremote = origin\n` |
| x09 | `[branch "Topic"]\n\tremote = origin\n` | exit 0, `[branch "Topic"]\n\tremote = origin\n` |
| x10 | `[branch "topic"] remote = origin\n[other]\n\tx = 1\n` | exit 0, `[other]\n\tx = 1\n` |
| x11 | `[branch "topic"]\n\tdescription = a\\\nb\n[other]\n\tx = 1\n` | exit 0, `[other]\n\tx = 1\n` |
| x12 | `[branch "topic"]\r\n\tremote = origin\r\n[other]\r\n\tx = 1\r\n` | exit 0, `[other]\r\n\tx = 1\r\n` |
| x13 | `[branch "topic"]\n\tremote = origin` | exit 0, (empty) |
| x14 | `[branch "topic"]\n` | exit 0, (empty) |
| x15 | `[branch "topic"]` | exit 0, (empty) |
| x16 | `[branch "topic.x"]\n\tremote = origin\n` | exit 0, `[branch "topic.x"]\n\tremote = origin\n` |
| x17 | `[branch "topic"]\n\tremote = o\n[branch "new"]\n\tremote = p\n` | exit 0, `[branch "new"]\n\tremote = p\n` |
| x18 | `[branch  "topic"]\n\tremote = origin\n` | exit 0, (empty) |
| x19 | `[branch "to\\pic"]\n\tremote = origin\n` | exit 0, (empty) |
| x20 | `[other]\n\tx = 1\n\n[branch "topic"]\n\tremote = origin\n\n\n` | exit 0, `[other]\n\tx = 1\n\n` |
| x21 | `[branch "topic"]\n\tremote = origin\n\n# at the end\n` | exit 0, (empty) |
| x22 | `[branch "topic"]\n\tremote = origin\n[branch "topic"]\n\tremote = again\n` | exit 0, (empty) |
| x23 | `[branch "topic/sub"]\n\tremote = origin\n` | exit 0, `[branch "topic/sub"]\n\tremote = origin\n` |
| x24 | `[branch.Topic]\n\tremote = origin\n` | exit 0, `[branch.Topic]\n\tremote = origin\n` |

## Renaming a branch

`git branch -m topic new`, the same.

| id | what follows the settings of a new repository | Git: exit, then what stands there afterwards |
| --- | --- | --- |
| r01 | `[branch "topic"]\n\tremote = origin\n\tmerge = refs/heads/topic\n` | exit 0, `[branch "new"]\n\tremote = origin\n\tmerge = refs/heads/topic\n` |
| r02 | `[branch "topic"] # said\n\tremote = origin\n` | exit 0, `[branch "new"]\n\t# said\n\tremote = origin\n` |
| r03 | `# about topic\n[branch "topic"]\n\tremote = origin\n` | exit 0, `# about topic\n[branch "new"]\n\tremote = origin\n` |
| r04 | `[branch "topic"]\n\tremote = origin\n# about other\n[other]\n\tx = 1\n` | exit 0, `[branch "new"]\n\tremote = origin\n# about other\n[other]\n\tx = 1\n` |
| r05 | `[branch "topic"]\n\tremote = origin\n\t# inside\n\n[other]\n\tx = 1\n` | exit 0, `[branch "new"]\n\tremote = origin\n\t# inside\n\n[other]\n\tx = 1\n` |
| r06 | `[branch "topic"]\n\tremote = a\n[other]\n\tx = 1\n[branch "topic"]\n\tmerge = b\n` | exit 0, `[branch "new"]\n\tremote = a\n[other]\n\tx = 1\n[branch "new"]\n\tmerge = b\n` |
| r07 | `[branch.topic]\n\tremote = origin\n` | exit 0, `[branch "new"]\n\tremote = origin\n` |
| r08 | `[Branch "topic"]\n\tremote = origin\n` | exit 0, `[Branch "topic"]\n\tremote = origin\n` |
| r09 | `[branch "Topic"]\n\tremote = origin\n` | exit 0, `[branch "Topic"]\n\tremote = origin\n` |
| r10 | `[branch "topic"] remote = origin\n[other]\n\tx = 1\n` | exit 0, `[branch "new"]\n\tremote = origin\n[other]\n\tx = 1\n` |
| r11 | `[branch "topic"]\n\tdescription = a\\\nb\n[other]\n\tx = 1\n` | exit 0, `[branch "new"]\n\tdescription = a\\\nb\n[other]\n\tx = 1\n` |
| r12 | `[branch "topic"]\r\n\tremote = origin\r\n[other]\r\n\tx = 1\r\n` | exit 0, `[branch "new"]\n\tremote = origin\r\n[other]\r\n\tx = 1\r\n` |
| r13 | `[branch "topic"]\n\tremote = origin` | exit 0, `[branch "new"]\n\tremote = origin` |
| r14 | `[branch "topic"]\n` | exit 0, `[branch "new"]\n` |
| r15 | `[branch "topic"]` | exit 0, `[branch "new"]\n` |
| r16 | `[branch "topic.x"]\n\tremote = origin\n` | exit 0, `[branch "topic.x"]\n\tremote = origin\n` |
| r17 | `[branch "topic"]\n\tremote = o\n[branch "new"]\n\tremote = p\n` | exit 0, `[branch "new"]\n\tremote = o\n[branch "new"]\n\tremote = p\n` |
| r18 | `[branch  "topic"]\n\tremote = origin\n` | exit 0, `[branch "new"]\n\tremote = origin\n` |
| r19 | `[branch "to\\pic"]\n\tremote = origin\n` | exit 0, `[branch "new"]\n\tremote = origin\n` |
| r20 | `[other]\n\tx = 1\n\n[branch "topic"]\n\tremote = origin\n\n\n` | exit 0, `[other]\n\tx = 1\n\n[branch "new"]\n\tremote = origin\n\n\n` |
| r21 | `[branch "topic"]\n\tremote = origin\n\n# at the end\n` | exit 0, `[branch "new"]\n\tremote = origin\n\n# at the end\n` |
| r22 | `[branch "topic"]\n\tremote = origin\n[branch "topic"]\n\tremote = again\n` | exit 0, `[branch "new"]\n\tremote = origin\n[branch "new"]\n\tremote = again\n` |
| r23 | `[branch "topic/sub"]\n\tremote = origin\n` | exit 0, `[branch "topic/sub"]\n\tremote = origin\n` |
| r24 | `[branch.Topic]\n\tremote = origin\n` | exit 0, `[branch.Topic]\n\tremote = origin\n` |

## Where the engine differs

No line of the sheet differs. Outside it, on purpose: in a file whose lines end in CRLF, Git loses the CR of a blank line
beside a change (`[one]\r\n\tkey = 1\r\n\r\n\tother = 2\r\n`, `--unset one.key`), and it puts the first section of a file
that holds only a byte order mark before the mark. The engine keeps both as they are.
