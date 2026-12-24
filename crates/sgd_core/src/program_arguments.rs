//! The arguments of an outside program (a hook, `sh`, `ssh`, a program that signs).
//!
//! Windows hands a program one line of text, and each program takes it apart by itself. Two families do it differently:
//! programs built with Microsoft's C runtime, and those of Git for Windows that are built for MSYS (`sh`, `ssh`,
//! `ssh-keygen`, `gpg`). For the second a single quote is a quote too, and it replaces `*`, `?`, `[a]`, `{a,b}`, `~` and
//! `@file` by the names of files, all of it only outside of double quotes. Rust puts double quotes around an argument
//! only when it is empty or has a blank or a tab. So an argument is written here, always in double quotes, such that both
//! read the same, and one for which there is no such writing is refused before the program starts.
//!
//! Which characters mean something inside of double quotes:
//! - Microsoft: `\"` is a quote, and before a quote (the closing one too) two backslashes are one. Other backslashes stand
//!   for themselves.
//! - MSYS: `\"` is a quote, and two backslashes are one **everywhere**. One before anything else stands for itself.
//!
//! So two backslashes in a row that no quote follows (`\\server\share`) cannot be put in double quotes for both. When
//! nothing else in the argument has a meaning for either, it goes without quotes, as Rust writes it. A line that `sh` is to
//! run can hold them anywhere (`C:\\Windows\\ssh.exe -v`): it goes in a variable then ([`add_line`]).
//!
//! The program's own path is always in double quotes (Rust does that), and no path on Windows holds one.

use std::ffi::OsStr;
use std::process::Command;

/// Adds `arguments` to `command`. The error, for one that cannot be handed over: nothing is to be started then.
pub(crate) fn add<A: AsRef<OsStr>>(
    command: &mut Command,
    arguments: impl IntoIterator<Item = A>,
) -> std::io::Result<()> {
    #[cfg(not(windows))]
    command.args(arguments);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use std::os::windows::process::CommandExt;
        // (`cmd` reads the line of a batch file by a third set of rules; Rust knows them, and refuses what they cannot
        // carry. A raw argument would go past that)
        let batch = is_batch(command.get_program());
        for argument in arguments {
            if batch {
                command.arg(argument);
                continue;
            }
            let units: Vec<u16> = argument.as_ref().encode_wide().collect();
            let line = written(&units).map_err(|why| {
                let argument = argument.as_ref();
                std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("the argument {argument:?} {why}"))
            })?;
            command.raw_arg(std::ffi::OsString::from_wide(&line));
        }
    }
    Ok(())
}

/// Makes `shell` (a `sh`) run `line`, which calls itself `name` in its complaints, with `arguments` in its `"$@"`.
pub(crate) fn add_line<A: AsRef<OsStr>>(
    shell: &mut Command,
    line: &OsStr,
    name: &str,
    arguments: impl IntoIterator<Item = A>,
) -> std::io::Result<()> {
    if cfg!(windows) && (line.as_encoded_bytes().windows(2).any(|two| two == br"\\") || name.contains(r"\\")) {
        // (a name is only shown)
        let mut shown = name.to_string();
        while shown.contains(r"\\") {
            shown = shown.replace(r"\\", r"\");
        }
        add_in_variable(shell, line, &shown)?;
    } else {
        add(shell, [OsStr::new("-c"), line, OsStr::new(name)])?;
    }
    add(shell, arguments)
}

/// The line stands in a variable that is gone when it begins; `$0`, `"$@"`, its exit status and its words stay the same.
fn add_in_variable(shell: &mut Command, line: &OsStr, name: &str) -> std::io::Result<()> {
    shell.env("SGD_LINE", line);
    add(shell, ["-c", r#"eval "unset SGD_LINE; $SGD_LINE""#, name])
}

/// A batch file, by the end of its name, as Rust and Windows tell it (blanks and dots at the end do not count).
#[cfg(any(windows, test))]
fn is_batch(program: &OsStr) -> bool {
    let mut name = program.as_encoded_bytes();
    while let [rest @ .., b' ' | b'.'] = name {
        name = rest;
    }
    name.last_chunk::<4>().is_some_and(|end| [b".bat", b".cmd"].iter().any(|batch| end.eq_ignore_ascii_case(*batch)))
}

/// `argument` (UTF-16) as it stands in the line. The error: why it cannot.
#[cfg(any(windows, test))]
fn written(argument: &[u16]) -> Result<Vec<u16>, &'static str> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    if argument.contains(&0) {
        return Err("holds a zero byte");
    }
    let mut line = vec![QUOTE];
    let mut at = 0;
    while at < argument.len() {
        let backslashes = argument[at..].iter().take_while(|unit| **unit == BACKSLASH).count();
        at += backslashes;
        let next = argument.get(at);
        match next {
            // before a quote, and before the one that ends it, both read two as one
            None | Some(&QUOTE) => line.extend(std::iter::repeat_n(BACKSLASH, 2 * backslashes)),
            Some(_) if backslashes > 1 => {
                return match means_nothing(argument) {
                    true => Ok(argument.to_vec()),
                    false => {
                        Err("has two backslashes in a row, and programs on Windows do not agree on how that is read")
                    }
                };
            }
            Some(_) => line.extend(std::iter::repeat_n(BACKSLASH, backslashes)),
        }
        if let Some(unit) = next {
            if *unit == QUOTE {
                line.push(BACKSLASH);
            }
            line.push(*unit);
            at += 1;
        }
    }
    line.push(QUOTE);
    Ok(line)
}

/// No character of it ends an argument, quotes, or stands for file names, for either family: letters, digits and what is
/// in ordinary paths and addresses.
#[cfg(any(windows, test))]
fn means_nothing(argument: &[u16]) -> bool {
    char::decode_utf16(argument.iter().copied())
        .all(|c| c.is_ok_and(|c| c.is_alphanumeric() || matches!(c, '\\' | '/' | ':' | '.' | '_' | '-' | '$')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(argument: &str) -> String {
        let units: Vec<u16> = argument.encode_utf16().collect();
        written(&units)
            .map_or_else(|error: &str| format!("refused: {error}"), |line| String::from_utf16(&line).unwrap())
    }

    /// The first argument of `line` by Microsoft's rules (they are documented: "Parsing C command-line arguments").
    fn read_by_microsoft(line: &str) -> String {
        let (mut read, mut quoted) = (String::new(), false);
        let mut rest = line.chars().peekable();
        while let Some(c) = rest.next() {
            match c {
                '\\' => {
                    let mut count = 1;
                    while rest.next_if_eq(&'\\').is_some() {
                        count += 1;
                    }
                    if rest.peek() == Some(&'"') {
                        read.push_str(&"\\".repeat(count / 2));
                        if count % 2 == 1 {
                            read.push(rest.next().unwrap());
                        }
                    } else {
                        read.push_str(&"\\".repeat(count));
                    }
                }
                '"' => quoted = !quoted,
                ' ' | '\t' if !quoted => break,
                c => read.push(c),
            }
        }
        assert!(!quoted, "{line}");
        read
    }

    /// The same by the rules for MSYS at the top of this file. None: outside of double quotes there is something that it
    /// may give a meaning.
    fn read_by_msys(line: &str) -> Option<String> {
        let (mut read, mut quoted) = (String::new(), false);
        let mut rest = line.chars().peekable();
        while let Some(c) = rest.next() {
            match c {
                '\\' if quoted => read.push(rest.next_if(|next| matches!(next, '"' | '\\')).unwrap_or('\\')),
                '"' => quoted = !quoted,
                c if quoted || c.is_alphanumeric() || "\\/:._-$".contains(c) => read.push(c),
                _ => return None,
            }
        }
        (!quoted).then_some(read)
    }

    #[test]
    fn each_argument_is_in_double_quotes() {
        for (argument, expected) in [
            ("", r#""""#),
            ("plain", r#""plain""#),
            ("two words", r#""two words""#),
            ("$HOME;'", r#""$HOME;'""#),
            ("C:/Users/O'Brien/key", r#""C:/Users/O'Brien/key""#),
            ("*.txt", r#""*.txt""#),
            ("{a,b}", r#""{a,b}""#),
            ("~", r#""~""#),
            ("@x", r#""@x""#),
            ("[a]?", r#""[a]?""#),
            ("größe-日本-😀", r#""größe-日本-😀""#),
            (r"C:\dir\file", r#""C:\dir\file""#),
            (r"\'", r#""\'""#),
            (r#"say "x""#, r#""say \"x\"""#),
            (r#"a\"b"#, r#""a\\\"b""#),
            (r#"a\\"b"#, r#""a\\\\\"b""#),
            (r"C:\dir\", r#""C:\dir\\""#),
            (r"end\\", r#""end\\\\""#),
            ("a\nb\t", "\"a\nb\t\""),
        ] {
            assert_eq!(line(argument), expected, "{argument}");
        }
    }

    #[test]
    fn two_backslashes_in_a_row_go_without_quotes_or_are_refused() {
        for argument in [r"\\server\C$\repo.git", r"C:\\dir", r"\\größe\x\"] {
            assert_eq!(line(argument), argument);
        }
        for argument in [r"\\server\a b", r"\\server\O'Brien", r"s/\\/x/;", r"\\s\*", r"\\s\~x", r#"\\s"x"#, r"a\\{b}"]
        {
            assert!(line(argument).contains("two backslashes in a row"), "{argument}: {}", line(argument));
        }
        assert!(line("a\0b").contains("zero byte"), "{}", line("a\0b"));
    }

    /// All arguments of up to five of these characters: both families read what was meant, or it is refused.
    #[test]
    fn both_families_read_what_is_written() {
        const LETTERS: [char; 9] = ['a', '\\', '"', '\'', ' ', '*', '~', '@', 'ü'];
        let mut all = vec![String::new()];
        let mut from = 0;
        for _ in 0..5 {
            let until = all.len();
            for at in from..until {
                for letter in LETTERS {
                    let longer = format!("{}{letter}", all[at]);
                    all.push(longer);
                }
            }
            from = until;
        }
        let mut refused = 0;
        for argument in &all {
            let line = line(argument);
            if line.starts_with("refused: ") {
                assert!(argument.contains(r"\\"), "{argument}");
                refused += 1;
                continue;
            }
            assert_eq!(&read_by_microsoft(&line), argument, "{line}");
            assert_eq!(read_by_msys(&line).as_ref(), Some(argument), "{line}");
        }
        assert!(refused > 0 && refused < all.len() / 10, "{refused} of {}", all.len());
    }

    #[test]
    fn a_batch_file_is_told_by_its_name() {
        for name in ["plink.bat", r"C:\x\SIGN.CMD", "x.cmd. "] {
            assert!(is_batch(OsStr::new(name)), "{name}");
        }
        for name in ["ssh.exe", "bat", "x.bat.exe", "command"] {
            assert!(!is_batch(OsStr::new(name)), "{name}");
        }
    }

    /// What `sh` and a program of Windows (this test) get, on every system: a script in a folder with an apostrophe hands on
    /// what it was given.
    #[test]
    fn sh_gets_each_argument_as_it_is() {
        use crate::native_write::hooks::find_shell;
        let roots = crate::config_context::git_for_windows_roots_in(&|name| std::env::var(name).ok());
        let shell = find_shell(&roots).expect("sh");
        let folder = std::env::temp_dir().join(format!("sgd O'Brien {{a,b}} {}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&folder).unwrap();
        // (names that `*`, `?`, `[ab]` and `@x` would find)
        for name in ["a", "b", "x"] {
            std::fs::write(folder.join(name), "found\n").unwrap();
        }
        let script = folder.join("it's");
        std::fs::write(&script, "#!/bin/sh\nprintf '<%s>' \"$0\" \"$@\"\n").unwrap();
        let arguments = [
            "",
            "a b",
            "it's",
            "'",
            "$HOME;'",
            "*",
            "?",
            "[ab]",
            "{a,b}",
            "~",
            "~/x",
            "@x",
            "größe",
            r"a\b",
            r"a\'b",
            r"C:\dir\file",
            r"end\",
            "say \"x\"",
            r#"a\"b"#,
            r#"a\\"b"#,
            "x\ny",
            r"\\server\C$\repo.git",
            r"C:\\dir",
            r"C:\dir\",
        ];
        let mut command = Command::new(&shell);
        command.current_dir(&folder);
        let path = script.to_str().unwrap().replace('\\', "/");
        add(&mut command, ["-c", r#". "$0""#].map(OsStr::new).into_iter().chain([OsStr::new(&path)])).unwrap();
        add(&mut command, arguments).unwrap();
        let ran = command.output().unwrap();
        let expected: String = std::iter::once(path.as_str())
            .chain(arguments.iter().copied())
            .map(|argument| format!("<{argument}>"))
            .collect();
        let read = String::from_utf8_lossy(&ran.stdout).into_owned();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(read, expected, "{ran:?}");
    }

    /// The other family: this test, started again, gets what was meant.
    #[test]
    fn a_program_of_this_system_gets_each_argument_as_it_is() {
        let arguments = ["it's", "a b", "*", "{a,b}", "~", "@x", "größe", r#"a\"b"#, r"end\", r"\\server\C$\x", ""];
        let mut command = Command::new(std::env::current_exe().unwrap());
        add(&mut command, ["--exact", "program_arguments::tests::shows_its_arguments", "--nocapture", "--"]).unwrap();
        add(&mut command, arguments).unwrap();
        let ran = command.env("SGD_SHOW_ARGUMENTS", "1").output().unwrap();
        let read = String::from_utf8_lossy(&ran.stdout).into_owned();
        assert!(read.contains(&format!("{arguments:?}")), "{ran:?}");
    }

    /// Not a test of its own: the program.
    #[test]
    fn shows_its_arguments() {
        if std::env::var_os("SGD_SHOW_ARGUMENTS").is_some() {
            let all: Vec<String> = std::env::args().collect();
            let from = all.iter().position(|argument| argument == "--").unwrap() + 1;
            println!("{:?}", &all[from..]);
        }
    }

    fn sh() -> Command {
        let roots = crate::config_context::git_for_windows_roots_in(&|name| std::env::var(name).ok());
        Command::new(crate::native_write::hooks::find_shell(&roots).expect("sh"))
    }

    /// A line that is handed over in a variable does what it does as an argument.
    #[test]
    fn a_line_in_a_variable_runs_as_one_that_is_an_argument() {
        for (line, code, shown) in [
            (r#"printf '<%s>' "$0" "$@"; exit 5"#, 5, "<hook.x><a b><it's>"),
            ("printf '%s' \"${SGD_LINE-none}\"\n#", 0, "none"),
            ("echo one\necho two; false", 1, "one\ntwo\n"),
            ("set -- c; printf '%s' \"$@\" #", 0, "c"),
            ("sgd-is-not-there", 127, ""),
            ("sh -c 'exit 7'", 7, ""),
        ] {
            let [plain, other] = [false, true].map(|in_variable| {
                let mut command = sh();
                if in_variable {
                    add_in_variable(&mut command, OsStr::new(line), "hook.x").unwrap();
                } else {
                    add(&mut command, ["-c", line, "hook.x"]).unwrap();
                }
                add(&mut command, ["a b", "it's"]).unwrap();
                command.output().unwrap()
            });
            assert_eq!((plain.status.code(), other.status.code()), (Some(code), Some(code)), "{line}: {other:?}");
            assert_eq!(String::from_utf8_lossy(&plain.stdout), shown, "{line}");
            assert_eq!(plain.stdout, other.stdout, "{line}");
            // (`dash` names `eval` in its complaint)
            let said = |out: &std::process::Output| String::from_utf8_lossy(&out.stderr).replace("eval: ", "");
            assert_eq!(said(&plain), said(&other), "{line}");
        }
    }

    /// `core.sshCommand = C:\\Windows\\…` and a hook with `s/\\/x/`: two backslashes reach `sh` as they are.
    #[test]
    fn a_line_with_two_backslashes_reaches_sh() {
        let mut command = sh();
        let line = r#"printf '<%s>' 'a\\b c' C:\\x\\y "$0" "$@""#;
        add_line(&mut command, OsStr::new(line), r"C:\\x", ["it's *"]).unwrap();
        let ran = command.output().unwrap();
        let name = if cfg!(windows) { r"C:\x" } else { r"C:\\x" };
        let expected = format!(r"<a\\b c><C:\x\y><{name}><it's *>");
        assert_eq!(String::from_utf8_lossy(&ran.stdout), expected, "{ran:?}");
    }

    /// Why two backslashes are not put in double quotes: `sh` of Git for Windows reads them as one. (When this fails, the
    /// refusal is not needed.)
    #[cfg(windows)]
    #[test]
    fn sh_reads_two_backslashes_in_double_quotes_as_one() {
        use std::os::windows::process::CommandExt;
        let roots = crate::config_context::git_for_windows_roots_in(&|name| std::env::var(name).ok());
        let mut command = Command::new(crate::native_write::hooks::find_shell(&roots).expect("sh"));
        command.raw_arg(r#""-c" "printf '<%s>' \"$@\"" "x" "a\\b" "\\server\x" "C:\\x" "C:\dir\\""#);
        let ran = command.output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), r"<a\b><\server\x><C:\x><C:\dir\>", "{ran:?}");
    }
}
