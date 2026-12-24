# What Git 2.56.1 writes after the second `@@` of a hunk, without a diff driver

Every line was recorded by running Git 2.56.1 on Linux in disposable repositories; nothing here comes from Git's source.
Text in backticks is bytes: `\n` a line end, `\t` a tab, `\r` a carriage return, `\xNN` any other byte, `\x7c` a vertical
bar, `\\` one backslash.

Tests: `crates/sgd_core/tests/native_sheet_hunk_header.rs`; the id of a line is the id of its case. The two versions of a
file are compared with `git diff <old> <new> -- <file>`; the last column has the lines of the patch that start with `@@`.
Not covered: the `diff` attribute and `diff.<driver>.xfuncname`.

## Cases



| id | old file | new file | Git |
| --- | --- | --- | --- |
| p01 | `name\n .\n .\n .\n .\nold\n` | `name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name` |
| p02 | `Name()\n .\n .\n .\n .\nold\n` | `Name()\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ Name()` |
| p03 | `_name\n .\n .\n .\n .\nold\n` | `_name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ _name` |
| p04 | `$name\n .\n .\n .\n .\nold\n` | `$name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ $name` |
| p05 | `1name\n .\n .\n .\n .\nold\n` | `1name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p06 | ` name\n .\n .\n .\n .\nold\n` | ` name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p07 | `\tname\n .\n .\n .\n .\nold\n` | `\tname\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p08 | `{\n .\n .\n .\n .\nold\n` | `{\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p09 | `(name\n .\n .\n .\n .\nold\n` | `(name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p10 | `#define X\n .\n .\n .\n .\nold\n` | `#define X\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p11 | `@name\n .\n .\n .\n .\nold\n` | `@name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p12 | `.name\n .\n .\n .\n .\nold\n` | `.name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p13 | `-name\n .\n .\n .\n .\nold\n` | `-name\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p14 | `/* name */\n .\n .\n .\n .\nold\n` | `/* name */\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p15 | `\xc3\xa9t\xc3\xa9\n .\n .\n .\n .\nold\n` | `\xc3\xa9t\xc3\xa9\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p16 | `name   \n .\n .\n .\n .\nold\n` | `name   \n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name` |
| p17 | `name\t \t\n .\n .\n .\n .\nold\n` | `name\t \t\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name` |
| p18 | `name\r\n .\n .\n .\n .\nold\n` | `name\r\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name` |
| p19 | `name\x0c\n .\n .\n .\n .\nold\n` | `name\x0c\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name\x0c` |
| p20 | `name\x0b\n .\n .\n .\n .\nold\n` | `name\x0b\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name\x0b` |
| p21 | `a\tb  c\n .\n .\n .\n .\nold\n` | `a\tb  c\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ a\tb  c` |
| p22 | `a\n .\n .\n .\n .\nold\n` | `a\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ a` |
| p23 | `_\n .\n .\n .\n .\nold\n` | `_\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ _` |
| p24 | `name\xff\n .\n .\n .\n .\nold\n` | `name\xff\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name` |
| p25 | `a\x01b\n .\n .\n .\n .\nold\n` | `a\x01b\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ a\x01b` |
| p26 | `\x0cname\n .\n .\n .\n .\nold\n` | `\x0cname\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p27 | `\xef\xbb\xbfname\n .\n .\n .\n .\nold\n` | `\xef\xbb\xbfname\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| p28 | `na\xffme\n .\n .\n .\n .\nold\n` | `na\xffme\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ na` |
| p29 | `name \xe2\x82\n .\n .\n .\n .\nold\n` | `name \xe2\x82\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name ` |
| p30 | `name\xef\xbf\xbex\n .\n .\n .\n .\nold\n` | `name\xef\xbf\xbex\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name` |
| p31 | `name\xef\xbf\xbfx\n .\n .\n .\n .\nold\n` | `name\xef\xbf\xbfx\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name` |
| p32 | `name\xf0\x9f\xbf\xbex\n .\n .\n .\n .\nold\n` | `name\xf0\x9f\xbf\xbex\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name\xf0\x9f\xbf\xbex` |
| p33 | `name\xef\xb7\x90x\n .\n .\n .\n .\nold\n` | `name\xef\xb7\x90x\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ name\xef\xb7\x90x` |
| q01 | `first\nsecond\n .\n .\n .\n .\nold\n` | `first\nsecond\n .\n .\n .\n .\nnew\n` | `@@ -4,4 +4,4 @@ second` |
| q02 | `first\n indented\n\n}\n .\n .\n .\n .\nold\n` | `first\n indented\n\n}\n .\n .\n .\n .\nnew\n` | `@@ -6,4 +6,4 @@ first` |
| q03 | `first\n2\n .\n .\n .\n .\nold\n` | `first\n2\n .\n .\n .\n .\nnew\n` | `@@ -4,4 +4,4 @@ first` |
| q04 | ` none\n .\n .\n .\n .\nold\n` | ` none\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| q05 | ` .\n .\n .\n .\nold\n` | ` .\n .\n .\n .\nnew\n` | `@@ -2,4 +2,4 @@` |
| q06 | `}\n .\n .\n .\n .\nold\n` | `}\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@` |
| r01 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| r02 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| r03 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| r04 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| r05 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\xc3\xa9\n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\xc3\xa9\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| r06 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\xe2\x82\xac\n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\xe2\x82\xac\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| r07 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa          tail\n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa          tail\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| r08 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa   \n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa   \n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| r09 | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nold\n` | `faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n .\n .\n .\n .\nnew\n` | `@@ -3,4 +3,4 @@ faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa` |
| s01 | `top\n .\n .\n .\n .\n .\n .\n .\n .\nold\n .\n .\n .\n .\n .\n .\n .\n .\nold too\n` | `top\n .\n .\n .\n .\n .\n .\n .\n .\nnew\n .\n .\n .\n .\n .\n .\n .\n .\nnew too\n` | `@@ -7,7 +7,7 @@ top` then `@@ -16,4 +16,4 @@ old` |
| s02 | `top\n .\n .\n .\n .\nold\n .\n .\n .\n .\nmiddle\n .\n .\n .\n .\nold too\n` | `top\n .\n .\n .\n .\nnew\n .\n .\n .\n .\nmiddle\n .\n .\n .\n .\nnew too\n` | `@@ -3,7 +3,7 @@ top` then `@@ -13,4 +13,4 @@ middle` |
| s03 | `top\n .\n .\n .\n .\nold name\n` | `top\n .\n .\n .\n .\nnew name\n` | `@@ -3,4 +3,4 @@ top` |
| s04 | `top\n .\n .\n .\n .\nnear\n .\n .\nold\n` | `top\n .\n .\n .\n .\nnear\n .\n .\nnew\n` | `@@ -6,4 +6,4 @@ top` |
| s05 | `top\n .\n .\n .\n .\n .\n .\nnear\nold\n` | `top\n .\n .\n .\n .\n .\n .\nnear\nnew\n` | `@@ -6,4 +6,4 @@ top` |
| s06 | `near\n .\n .\nold\n` | `near\n .\n .\nnew\n` | `@@ -1,4 +1,4 @@` |
| s07 | `top\n .\n .\n .\n .\n` | `top\n .\n .\n .\n .\nadded\n` | `@@ -3,3 +3,4 @@ top` |

## Where the engine differs today

No line differs.
