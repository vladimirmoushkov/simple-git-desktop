# What Git 2.56.1 does with an ssh address and a program for ssh

For whoever writes the code that takes the address apart and starts the program. Everything here was seen in runs of `git fetch` with stand-in programs that write down their arguments, on Linux. Nothing was run on Windows or macOS. The names in brackets are the twins: each does its cases with Git and with the engine. Those without a file name are in `crates/sgd_core/tests/native_ssh_behaviour.rs`; (P) stands for `native_ssh_program.rs`.

Arguments are written `[like this]`. A program for ssh gets, in this order: the words after its name in the setting, options, `[user@host]` as one argument, and one argument with the command for the server: `git-upload-pack '<path>'` (a push: `git-receive-pack '<path>'` (P) [the_program_and_its_arguments_are_gits]).

## 1. From the address to host, port and path [what_an_address_becomes]

| Address | host | port | path |
|---|---|---|---|
| `ssh://h/a`, `git+ssh://h/a`, `ssh+git://h/a` | `h` | none | `/a` |
| `ssh://h/`, `ssh://h//a` | `h` | none | `/`, `//a` |
| `ssh://h/~ann/a` | `h` | none | `~ann/a` |
| `ssh://h/a?b#c`, `ssh://h/-a` | `h` | none | `/a?b#c`, `/-a` |
| `ssh://u%40x@h/a` | `u@x@h` | none | `/a` |
| `ssh://h%2ex/a` | `h.x` | none | `/a` |
| `ssh://h/a%2Fb%20c`, `ssh://h/a%0ab` | `h` | none | `/a/b c`, `/a`, line end, `b` |
| `ssh://h/a+b` | `h` | none | `/a+b` |
| `%00`, and a `%` without two hexadecimal digits after it (`%zz`, `%4`, `%`) | | | stay as written |
| `ssh://h:22/a` | `h` | `22` | `/a` |
| `ssh://h:/a` | `h` | none | `/a` |
| `ssh://h:0/a`, `ssh://h:+22/a` | `h` | `0`, `+22` | `/a` |
| `ssh://h:99999/a`, `ssh://h:-1/a`, `ssh://h:22x/a` | `h:99999`, `h:-1`, `h:22x` | none | `/a` |
| `ssh://u@[::1]/a` | `u@::1` | none | `/a` |
| `ssh://[::1]:22/a` | `::1` | `22` | `/a` |
| `ssh://[h]/a` | `h` | none | `/a` |
| `ssh://[h:22]/a` | `h` | `22` | `/a` |
| `ssh://[u@h]:22/a` | `u@h` | `22` | `/a` |
| `h:a`, `h:/a`, `h:` | `h` | none | `a`, `/a`, nothing |
| `h:~ann/a`, `h:/~ann/a` | `h` | none | `~ann/a` |
| `h:22/a` | `h` | none | `22/a` |
| `h:a%20b` | `h` | none | `a%20b` (the short form is not decoded) |
| `[h]:a` | `h` | none | `a` |
| `[h:22]:a` | `h` | `22` | `a` |
| `[::1]:a`, `u@[::1]:a`, `[u@::1]:a` | `::1`, `u@::1`, `u@::1` | none | `a` |

Seen in runs with some 20,000 addresses put together by chance [generated_addresses_become_what_they_become_in_git]:
- An address of `ssh://` is decoded first and taken apart then: `ssh://h%2Fx/a` has the host `h` and the path `/x/a`, `ssh://h%3A22/a` has port 22.
- A port may begin with blanks and a sign, and is a number up to 65535. With a second colon outside of brackets there is no port: `ssh://h:22:33/a` has the host `h:22:33`.
- Brackets count behind the first `@[`, and otherwise at the beginning. What stands between `]` and the path is dropped, except for a port of `ssh://`: `ssh://[::1]x:22/a` is `::1` with port 22. That port comes before one in the brackets: `ssh://[h:22]:33/a` has the host `h:22`.
- Without `ssh://` it is ssh when a colon comes before any slash. Not with `://` anywhere (`h:a://b` is refused: `fatal: protocol 'h:a' is not supported`), and not in `name::address` when the name is empty or has only letters, digits, `+`, `-`, `.` and begins with a letter or a digit.
- A tilde in the second place of the path drops the character before it, whatever it is: `h:a~b` asks the server for `~b`.

Nothing is started, exit 128:

| Address | Message |
|---|---|
| `-h:a`, `[-h]:a`, `ssh://-h/a` | `fatal: strange hostname '-h' blocked` |
| `ssh://-u@h/a` | `fatal: strange hostname '-u@h' blocked` |
| `h:-a` | `fatal: strange pathname '-a' blocked` |
| `ssh://h` | `fatal: no path specified; see 'git help pull' for valid url syntax` |

`u@-h:a` is not blocked by Git: host `u@-h`, path `a` (by the engine it is, section 7).

## 2. The path in the command for the server [how_the_path_is_quoted_for_the_server]
- It stands in single quotes. `'` in it becomes `'\''`, `!` becomes `'\!'`.
- Everything else is as it was: `"`, `\`, `$`, a backquote, blanks, tabs, `*?[~;&|<>()#`, and characters outside ASCII.

## 3. Which options a program gets

| Kind | with port 22 | without a port |
|---|---|---|
| ssh | `[-p] [22]` | none |
| plink, putty | `[-P] [22]` | none |
| tortoiseplink | `[-batch] [-P] [22]` | `[-batch]` |
| simple | nothing is started: `fatal: ssh variant 'simple' does not support setting port`, exit 128 | none |

Which kind a program is, by its name [the_name_of_the_program_says_which_options_it_takes]:
- The last part of its path counts, in capitals or not, with `.exe` or without: `ssh`, `plink`, `tortoiseplink`.
- Any other name (`tool`): the program is first started with `[-G]`, then the options of ssh, then the host, without a command for the server. Exit 0: it is of the kind ssh. Otherwise it is simple. (P) [the_program_and_its_arguments_are_gits]
- In `core.sshCommand` and `GIT_SSH_COMMAND` the first word is the name, read with its quotes: `'/x/plink' -v`, `"/a folder/plink" -v`, `/a\ folder/plink -v` are plink. `X=1 /x/plink` is not: its name is `X=1`, so it is asked with `-G`.
- With a quote that is never closed nothing is started, also when it comes after the name; with a port the message is that of a simple program.

Which kind it is, by a setting [a_named_variant_comes_before_the_name]:
- `GIT_SSH_VARIANT` comes before `ssh.variant`, and both before the name.
- `ssh`, `plink`, `putty`, `tortoiseplink`, `simple`: that kind. `auto`: by the name, also when the other setting names a kind.
- Any other word, one in capitals (`Plink`) and an empty value: ssh.
- A program whose kind is set is not asked with `-G`.

Git adds more where the engine has nothing to compare [what_git_adds_for_a_newer_protocol_and_a_chosen_network]:
- `protocol.version` 1 or 2: `[-o] [SendEnv=GIT_PROTOCOL]` for the kind ssh only.
- `git fetch -4` and `-6`: `[-4]` and `[-6]` for ssh, plink and tortoiseplink, before the other options (`[-4] [-batch]`). Simple: asked with `[-G] [-4]`, then `fatal: ssh variant 'simple' does not support -4`.

## 4. Which program, and when a shell reads the setting
- `GIT_SSH_COMMAND` comes before `core.sshCommand`, that before `GIT_SSH`; (P) [the_program_and_its_arguments_are_gits]. Without any of them it is `ssh` from `PATH` [what_git_starts_without_a_setting_and_in_which_surroundings].
- `GIT_SSH` is a file name, whatever is in it. No shell takes part. [which_characters_bring_in_a_shell]
- In a command line, one of these brings in a shell: blank, tab, line end, and ``" # $ % & ' ( ) * ; < = > ? [ \ ` | ~``. These do not: `! + , - . / : @ ] ^ _ { }` and letters outside ASCII. [which_characters_bring_in_a_shell]
- With a shell, all of the line is the shell's: variables and quotes are its own, and the arguments come after the line's own words. (P) ["a command for the shell"]
- A program that is not there: without a shell `fatal: cannot exec '<program>': No such file or directory` and `fatal: unable to fork`; with one, the shell's own words and then the text of section 6. A program of an unknown name is asked first, so Git says `cannot exec` twice.

## 5. How a command line becomes words where Git splits it itself
Seen with `gpg.ssh.defaultKeyCommand`, which no shell reads. Runs and twin are the signing lane's: [a_command_line_is_split_as_git_splits_it] in `native_signing_behaviour.rs`. For ssh only the first word can be seen (section 3).

| After the program's name | Arguments |
|---|---|
| `a b`; the same with a line end between them | `[a] [b]` |
| two blanks, `a`, tab, `b`, two blanks | `[a] [b] []`: blanks at the end add an empty word |
| blanks only | `[]` |
| `'a b' c`, `"a b" c` | `[a b] [c]` |
| `x'a b'y`, `x"a b"y` | `[xa by]` |
| `a\ b` | `[a b]` |
| `"a\"b"`, `"a\\b"`, `"a\nb"` | `[a"b]`, `[a\b]`, `[anb]` |
| `'a\b'`, `'a'\''b'` | `[a\b]`, `[a'b]` |
| `"" b`, `''` | `[] [b]`, `[]` |
| `$HOME *`, `a;b`, `a\|b`, `~/x`, `#c` | as written |
| a backslash at the end, a quote never closed | an error, exit 128: `cmdline ends with \`, `unclosed quote` |
| the whole setting is blanks | an error, exit 128: `error: cannot run : No such file or directory` |

## 6. Around it (P) [the_program_and_its_arguments_are_gits] [what_git_starts_without_a_setting_and_in_which_surroundings]
- Folder: the top of the checkout, also when Git was started in a folder below it.
- Not set for the program: `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE` (even when Git itself was given them), `GIT_PREFIX`, `GIT_CONFIG_COUNT`, `GIT_CONFIG_PARAMETERS`, and with protocol 0 `GIT_PROTOCOL`. With protocol 2 `GIT_PROTOCOL=version=2` is set.
- The program ends without having said anything: its own error output, then `fatal: Could not read from remote repository.`, an empty line, `Please make sure you have the correct access rights` and `and the repository exists.`; exit 128.

## 7. Where the engine differs
On purpose [what_the_engine_does_not_do_as_git]:
- `ssh://user:password@host/a`: Git puts `user:password@host` on the command line. The engine starts nothing and refuses the address by name.
- A control character (a line break, for example) in the user, the host or the port, typed or encoded: Git hands it to the program. The engine starts nothing, refuses the address by name and does not repeat the character: the address can come from a `.gitmodules` of somebody else, and the name goes into commands of the ssh configuration (`%h`) and into questions. [a_control_character_in_the_name_of_the_server_starts_nothing] A NUL, in the path as well, is refused in the same way. [a_nul_is_refused_by_name]
- Characters that mean something to a shell, in the name of the server or the user: Git hands them to the program. The engine starts nothing, whatever the kind of the program, and names the character. It is what a current OpenSSH refuses itself; an older one lets them through to a `ProxyCommand` with `%h` or `%r`. The built-in connection has no shell and is not concerned. [a_name_that_a_shell_could_act_on_starts_nothing]

| Part | Refused by OpenSSH 8.9p1 of Ubuntu (3ubuntu0.18), at the beginning, inside and at the end |
|---|---|
| server | blank `"` `$` `&` `'` `(` `)` `,` `;` `<` `>` `\` `` ` `` `{` `\x7c` `}`, and `-` at the beginning |
| user | the same without the blank and the comma |

  Seen by running it with every printable ASCII character in each place and a `ProxyCommand` that writes a file: the file was written for all the others and for `ä`. OpenSSH's release notes name the rule from 9.6 on, the comma in 10.0, and `$` and `\` in a user in 10.6. So a Windows account as the user (`DOMAIN\name@host`) has to stand in the ssh configuration (`User`).
- `h:/a` and `h:\a` with a host of one letter: a folder of Windows to the engine on every system, ssh to Git outside of Windows.
- `SSH://h/a`: to Git no address (`git: 'remote-SSH' is not a git command`), to the engine the same as `ssh://h/a`.
- `ssh:///a`: Git starts the program with an empty host. The engine starts nothing.
- An empty `GIT_SSH_COMMAND`: to Git it is a setting, and the fetch fails with `error: cannot run : No such file or directory`. The engine takes it as not set.
- A program of an unknown name that is not there: Git says `cannot exec` twice, once for the question and once for the start. The engine says it once: the second line tells the person nothing new.
- plink gets `[-batch]` from the engine: it would ask its questions on the pipe that belongs to the protocol. The twins take it out before they compare.
- An OpenSSH that nobody can answer gets `[-o] [BatchMode=yes]` from the engine. The twins name a helper for questions, so it is not added there.

## 8. Which operations take such an address [every_operation_takes_an_address_in_the_same_way]
Git does the same with an address in every operation, and so does the engine. Five of them:

| Address | Program for clone, fetch, connection check (`ls-remote`), submodule add; push has `git-receive-pack` |
|---|---|
| `ssh://h:+22/a` | `[-p] [+22] [h] [git-upload-pack '/a']` |
| `ssh://h:99999/a` | `[h:99999] [git-upload-pack '/a']` |
| `ssh://h:-1/a` | `[h:-1] [git-upload-pack '/a']` |
| `ssh://h:22x/a` | `[h:22x] [git-upload-pack '/a']` |
| `[::1]:a` | `[::1] [git-upload-pack 'a']` |

- `remote add`, `remote set-url`: the address is saved as it was typed, nothing is started, exit 0. All five are accepted.
- A clone that fails leaves no folder. A submodule add that fails leaves no folder, no `.gitmodules` and nothing staged.
- `submodule add` says, after the text of section 6, `fatal: clone of '<address>' into submodule path '<path>' failed`.
- `clone` without a folder's name takes `a` for all five (seen in runs, no twin: the engine is always given a folder).
- A folder that has the address for its name (`[::1]:a`, `h:a`): `clone` takes the folder, `fetch` the server. [a_folder_with_the_name_of_an_address_is_taken_by_a_clone_only] `./[::1]:a` is always the folder (seen in runs, no twin).

## 9. Not found out
Windows (names, `.exe`, a backslash in a path, where the shell is), macOS, a real plink, `ssh -G` of an old OpenSSH.
