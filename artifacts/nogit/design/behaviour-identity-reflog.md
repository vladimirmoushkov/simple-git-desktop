# Names, e-mails and the text of a stash entry, as Git 2.56.1 records them

Every line was recorded by running Git 2.56.1 on Linux in disposable repositories; nothing here comes from Git's source.
Text in backticks is bytes: `\n` a line end, `\t` a tab, `\r` a carriage return, `\xNN` any other byte, `\x7c` a vertical
bar, `\\` one backslash.

Tests: `crates/sgd_core/tests/native_sheet_identity.rs`; the id of a line is the id of its case. The committer line came out
the same as the author line wherever the two were given the same.

## A name from the variables

`GIT_AUTHOR_NAME` and `GIT_COMMITTER_NAME` are the given text, the e-mail is `a@example.com`; `git commit`.

| id | given | Git: exit, then the author line of the commit without its time |
| --- | --- | --- |
| i01 | `A U Thor` | exit 0, `A U Thor <a@example.com>` |
| i02 | ` A ` | exit 0, `A <a@example.com>` |
| i03 | `.A.` | exit 0, `.A. <a@example.com>` |
| i04 | `A.` | exit 0, `A. <a@example.com>` |
| i05 | `A, B.` | exit 0, `A, B. <a@example.com>` |
| i06 | `<A>` | exit 0, `A <a@example.com>` |
| i07 | `A<b>c` | exit 0, `Abc <a@example.com>` |
| i08 | `A\nB` | exit 0, `AB <a@example.com>` |
| i09 | `A\n` | exit 0, `A <a@example.com>` |
| i10 | `\nA` | exit 0, `A <a@example.com>` |
| i11 | `A\tB` | exit 0, `A\tB <a@example.com>` |
| i12 | `A  B` | exit 0, `A  B <a@example.com>` |
| i13 | `\tA\t` | exit 0, `A <a@example.com>` |
| i14 | `,;:"\\'` | exit 128, no commit |
| i15 | `'A'` | exit 0, `A <a@example.com>` |
| i16 | `"A"` | exit 0, `A <a@example.com>` |
| i17 | `\\A\\` | exit 0, `A <a@example.com>` |
| i18 | `:A:` | exit 0, `A <a@example.com>` |
| i19 | `;A;` | exit 0, `A <a@example.com>` |
| i20 | (empty) | exit 128, no commit |
| i21 | ` ` | exit 128, no commit |
| i22 | `...` | exit 0, `... <a@example.com>` |
| i23 | `<>` | exit 128, no commit |
| i24 | `\xc3\xa9` | exit 0, `\xc3\xa9 <a@example.com>` |
| i25 | `\xc2\xa0A\xc2\xa0` | exit 0, `\xc2\xa0A\xc2\xa0 <a@example.com>` |
| i26 | `A\r` | exit 0, `A <a@example.com>` |
| i27 | `\x01A\x01` | exit 0, `A <a@example.com>` |
| i28 | `A\x0b` | exit 0, `A <a@example.com>` |
| i29 | `A\x7f` | exit 0, `A\x7f <a@example.com>` |
| i30 | `A (B)` | exit 0, `A (B) <a@example.com>` |
| i31 | `-A-` | exit 0, `-A- <a@example.com>` |
| i32 | `_A_` | exit 0, `_A_ <a@example.com>` |
| i33 | `A >` | exit 0, `A <a@example.com>` |
| i34 | `> A` | exit 0, `A <a@example.com>` |
| i35 | `A.\n.` | exit 0, `A.. <a@example.com>` |

## An e-mail from the variables

The name is `A`, `GIT_AUTHOR_EMAIL` and `GIT_COMMITTER_EMAIL` are the given text. The environment of these tests also has a configured `user.email`.

| id | given | Git: exit, then the author line of the commit without its time |
| --- | --- | --- |
| m01 | `a@example.com` | exit 0, `A <a@example.com>` |
| m02 | ` a@example.com ` | exit 0, `A <a@example.com>` |
| m03 | `<a@example.com>` | exit 0, `A <a@example.com>` |
| m04 | `.a@example.com.` | exit 0, `A <.a@example.com.>` |
| m05 | `a<b>@example.com` | exit 0, `A <ab@example.com>` |
| m06 | `a@example.com\n` | exit 0, `A <a@example.com>` |
| m07 | `a @ example.com` | exit 0, `A <a @ example.com>` |
| m08 | (empty) | exit 0, `A <>` |
| m09 | ` ` | exit 0, `A <>` |
| m10 | `"a"@example.com` | exit 0, `A <a"@example.com>` |
| m11 | `'a@example.com'` | exit 0, `A <a@example.com>` |
| m12 | `a@example.com,` | exit 0, `A <a@example.com>` |
| m13 | `;a@example.com:` | exit 0, `A <a@example.com>` |
| m14 | `a\\@example.com\\` | exit 0, `A <a\\@example.com>` |
| m15 | `...` | exit 0, `A <...>` |
| m16 | `a\tb@example.com` | exit 0, `A <a\tb@example.com>` |
| m17 | `\xc3\xa9@example.com` | exit 0, `A <\xc3\xa9@example.com>` |
| m18 | `no-at-sign` | exit 0, `A <no-at-sign>` |

## A name from the configuration

`user.name` of the repository is the given text (stored with `git config`), no variable names anybody.

| id | given | Git: exit, then the author line of the commit without its time |
| --- | --- | --- |
| j01 | `A U Thor` | exit 0, `A U Thor <a@example.com>` |
| j02 | ` A ` | exit 0, `A <a@example.com>` |
| j03 | `.A.` | exit 0, `.A. <a@example.com>` |
| j04 | `A.` | exit 0, `A. <a@example.com>` |
| j05 | `A, B.` | exit 0, `A, B. <a@example.com>` |
| j06 | `<A>` | exit 0, `A <a@example.com>` |
| j07 | `A<b>c` | exit 0, `Abc <a@example.com>` |
| j08 | `A\nB` | exit 0, `AB <a@example.com>` |
| j09 | `A\n` | exit 0, `A <a@example.com>` |
| j10 | `\nA` | exit 0, `A <a@example.com>` |
| j11 | `A\tB` | exit 0, `A\tB <a@example.com>` |
| j12 | `A  B` | exit 0, `A  B <a@example.com>` |
| j13 | `\tA\t` | exit 0, `A <a@example.com>` |
| j14 | `,;:"\\'` | exit 128, no commit |
| j15 | `'A'` | exit 0, `A <a@example.com>` |
| j16 | `"A"` | exit 0, `A <a@example.com>` |
| j17 | `\\A\\` | exit 0, `A <a@example.com>` |
| j18 | `:A:` | exit 0, `A <a@example.com>` |
| j19 | `;A;` | exit 0, `A <a@example.com>` |
| j20 | (empty) | exit 128, no commit |
| j21 | ` ` | exit 128, no commit |
| j22 | `...` | exit 0, `... <a@example.com>` |
| j23 | `<>` | exit 128, no commit |
| j24 | `\xc3\xa9` | exit 0, `\xc3\xa9 <a@example.com>` |
| j25 | `\xc2\xa0A\xc2\xa0` | exit 0, `\xc2\xa0A\xc2\xa0 <a@example.com>` |
| j26 | `A\r` | exit 0, `A <a@example.com>` |
| j27 | `\x01A\x01` | exit 0, `A <a@example.com>` |
| j28 | `A\x0b` | exit 0, `A <a@example.com>` |
| j29 | `A\x7f` | exit 0, `A\x7f <a@example.com>` |
| j30 | `A (B)` | exit 0, `A (B) <a@example.com>` |
| j31 | `-A-` | exit 0, `-A- <a@example.com>` |
| j32 | `_A_` | exit 0, `_A_ <a@example.com>` |
| j33 | `A >` | exit 0, `A <a@example.com>` |
| j34 | `> A` | exit 0, `A <a@example.com>` |
| j35 | `A.\n.` | exit 0, `A.. <a@example.com>` |

## A stash message

`git stash push --message <given>`. The last column: the text of the entry in `logs/refs/stash` (with its line end), then the message of the stash commit. The app takes white space off both ends of a message before it hands it to either engine, so the engine is compared with Git given the trimmed text.

| id | given | Git: entry text, commit message |
| --- | --- | --- |
| g01 | `plain` | `On main: plain\n`, `On main: plain` |
| g02 | `two  spaces` | `On main: two spaces\n`, `On main: two  spaces` |
| g03 | `  around  ` | `On main: around\n`, `On main:   around  ` |
| g04 | `one\ntwo` | `On main: one two\n`, `On main: one\ntwo` |
| g05 | `one\n\ntwo` | `On main: one two\n`, `On main: one\n\ntwo` |
| g06 | `one\ttwo` | `On main: one two\n`, `On main: one\ttwo` |
| g07 | `one\r\ntwo` | `On main: one two\n`, `On main: one\r\ntwo` |
| g08 | `one\rtwo` | `On main: one two\n`, `On main: one\rtwo` |
| g09 | `one\x0btwo` | `On main: one\x0btwo\n`, `On main: one\x0btwo` |
| g10 | `one\x0ctwo` | `On main: one\x0ctwo\n`, `On main: one\x0ctwo` |
| g11 | `one\xc2\xa0two` | `On main: one\xc2\xa0two\n`, `On main: one\xc2\xa0two` |
| g12 | `one \t \n two` | `On main: one two\n`, `On main: one \t \n two` |
| g13 | `trailing\n` | `On main: trailing\n`, `On main: trailing\n` |
| g14 | `\nleading` | `On main: leading\n`, `On main: \nleading` |
| g15 | `\x0bleading and trailing\x0c` | `On main: \x0bleading and trailing\x0c\n`, `On main: \x0bleading and trailing\x0c` |
| g16 | `one\x01two` | `On main: one\x01two\n`, `On main: one\x01two` |
| g17 | `# not a comment\n# second` | `On main: # not a comment # second\n`, `On main: # not a comment\n# second` |

## Where the engine differs today

- An e-mail from the variables: m08, m09 (Git records an empty e-mail; the engine refuses it by name).
- No configured name and no stash message differs.
