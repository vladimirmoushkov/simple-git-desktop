//! Port of `Desktop/Platform/Shell/TerminalCommand.cs`.
//!
//! Runs a command in a new terminal window that stays open afterwards (R32's "Show commit in Terminal", which ran
//! `git show` in PowerShell). Arguments are quoted for the one shell that interprets them; nothing is built from user
//! text other than paths and object IDs.
//!
//! Deviation: the C# starts the terminal in the same function that builds the command line. Here `plan` only builds
//! it, for any OS and with a probe, so every OS's command line is unit tested on any machine and no test starts a
//! terminal; `PlannedShellLauncher::run_in_terminal` runs the attempts. As in C#, Windows is the verified one: Linux
//! and macOS are built from the same rules but have not been run.

use sgd_workspace::platform::{LaunchStep, OsFamily, OsPaths, ShellLaunchError, SystemProbe};

/// One way to start the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalAttempt {
    /// Through the OS shell (Windows ShellExecute): the console program gets its own window.
    ShellOpen { target: String, parameters: String, working_directory: String },
    /// Start a program with arguments passed one by one.
    Start(LaunchStep),
}

/// What to try, in order (the first that starts wins), and what to say when none does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalPlan {
    pub attempts: Vec<TerminalAttempt>,
    pub failure_message: String,
}

pub struct TerminalCommand;

impl TerminalCommand {
    /// `directory` is an existing folder (`require_folder`).
    pub fn plan(
        os: OsFamily,
        probe: &dyn SystemProbe,
        directory: &str,
        program: &str,
        arguments: &[String],
    ) -> Result<TerminalPlan, ShellLaunchError> {
        match os {
            OsFamily::Windows => Self::windows(probe, directory, program, arguments),
            OsFamily::MacOs => Ok(Self::mac(directory, program, arguments)),
            OsFamily::Linux => Ok(Self::linux(probe, directory, program, arguments)),
        }
    }

    /// PowerShell with an encoded command: `Set-Location`, then the program with single-quoted arguments.
    fn windows(
        probe: &dyn SystemProbe,
        directory: &str,
        program: &str,
        arguments: &[String],
    ) -> Result<TerminalPlan, ShellLaunchError> {
        let mut script =
            format!("Set-Location -LiteralPath {}; & {}", powershell_quote(directory), powershell_quote(program));
        for argument in arguments {
            script.push(' ');
            script.push_str(&powershell_quote(argument));
        }
        let utf16le: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let shell = OsPaths::find_on_path(probe, "pwsh.exe")
            .or_else(|| OsPaths::find_on_path(probe, "powershell.exe"))
            .ok_or_else(|| ShellLaunchError::new("PowerShell was not found."))?;
        // ShellExecute gives the console program its own window when started from a GUI process.
        Ok(TerminalPlan {
            attempts: vec![TerminalAttempt::ShellOpen {
                target: shell,
                parameters: format!("-NoLogo -NoProfile -NoExit -EncodedCommand {}", base64(&utf16le)),
                working_directory: directory.to_string(),
            }],
            failure_message: "PowerShell was not found.".into(),
        })
    }

    /// The first terminal found, running `sh -c` that runs the program and then the user's shell.
    fn linux(probe: &dyn SystemProbe, directory: &str, program: &str, arguments: &[String]) -> TerminalPlan {
        let mut command: Vec<String> =
            vec!["sh".into(), "-c".into(), "\"$0\" \"$@\"; exec \"${SHELL:-sh}\"".into(), program.into()];
        command.extend(arguments.iter().cloned());
        let terminals: [(&str, &[&str]); 7] = [
            ("x-terminal-emulator", &["-e"]),
            ("gnome-terminal", &["--"]),
            ("konsole", &["-e"]),
            ("xfce4-terminal", &["-x"]),
            ("alacritty", &["-e"]),
            ("kitty", &[]),
            ("xterm", &["-e"]),
        ];
        let attempts = terminals
            .iter()
            .filter_map(|(name, prefix)| {
                let executable = OsPaths::find_on_path(probe, name)?;
                let mut line: Vec<String> = prefix.iter().map(|argument| argument.to_string()).collect();
                line.extend(command.iter().cloned());
                Some(TerminalAttempt::Start(LaunchStep::owned(executable, line).in_directory(directory)))
            })
            .collect();
        TerminalPlan {
            attempts,
            failure_message: "No terminal was found. Install a terminal such as GNOME Terminal, Konsole or xterm."
                .into(),
        }
    }

    /// Terminal.app through AppleScript: `cd` to the folder, then the program with single-quoted arguments.
    fn mac(directory: &str, program: &str, arguments: &[String]) -> TerminalPlan {
        let mut shell = format!("cd {} && {}", sh_quote(directory), sh_quote(program));
        for argument in arguments {
            shell.push(' ');
            shell.push_str(&sh_quote(argument));
        }
        let script = format!(
            "tell application \"Terminal\" to do script \"{}\"",
            shell.replace('\\', "\\\\").replace('"', "\\\"")
        );
        TerminalPlan {
            attempts: vec![TerminalAttempt::Start(LaunchStep::new(
                "/usr/bin/osascript",
                &["-e", &script, "-e", "tell application \"Terminal\" to activate"],
            ))],
            failure_message: "Terminal could not be started.".into(),
        }
    }
}

fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Standard base64 with padding (PowerShell's `-EncodedCommand` takes UTF-16LE in it). Too small to need a crate.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value =
            (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        encoded.push(ALPHABET[(value >> 18) as usize & 63] as char);
        encoded.push(ALPHABET[(value >> 12) as usize & 63] as char);
        encoded.push(if chunk.len() > 1 { ALPHABET[(value >> 6) as usize & 63] as char } else { '=' });
        encoded.push(if chunk.len() > 2 { ALPHABET[value as usize & 63] as char } else { '=' });
    }
    encoded
}

#[cfg(test)]
mod tests {
    use sgd_workspace::platform::fake_probe::FakeProbe;

    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn base64_matches_the_standard_encoding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn windows_runs_an_encoded_powershell_command_in_its_own_window() {
        let probe = FakeProbe::new(OsFamily::Windows)
            .with_files([
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            ])
            .with_env("PATH", r"C:\Program Files\PowerShell\7;C:\Windows\System32\WindowsPowerShell\v1.0");
        let plan = TerminalCommand::plan(
            OsFamily::Windows,
            &probe,
            r"C:\dev\o'brien",
            "git",
            &args(&["show", "--stat", "it's"]),
        )
        .unwrap();
        let [TerminalAttempt::ShellOpen { target, parameters, working_directory }] = &plan.attempts[..] else {
            panic!("one shell-open attempt: {plan:?}");
        };
        assert_eq!(target, r"C:\Program Files\PowerShell\7\pwsh.exe");
        assert_eq!(working_directory, r"C:\dev\o'brien");
        let encoded = parameters.strip_prefix("-NoLogo -NoProfile -NoExit -EncodedCommand ").expect("the flags");
        // "Set-Location -LiteralPath 'C:\dev\o''brien'; & 'git' 'show' '--stat' 'it''s'" in UTF-16LE.
        let expected = "Set-Location -LiteralPath 'C:\\dev\\o''brien'; & 'git' 'show' '--stat' 'it''s'";
        let bytes: Vec<u8> = expected.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(encoded, base64(&bytes));

        // Windows PowerShell when PowerShell 7 is missing; an error when there is neither.
        let only_windows_powershell = FakeProbe::new(OsFamily::Windows)
            .with_files([r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"])
            .with_env("PATH", r"C:\Windows\System32\WindowsPowerShell\v1.0");
        let plan = TerminalCommand::plan(OsFamily::Windows, &only_windows_powershell, r"C:\dev", "git", &[]).unwrap();
        assert!(
            matches!(&plan.attempts[0], TerminalAttempt::ShellOpen { target, .. } if target.ends_with("powershell.exe"))
        );
        let none = TerminalCommand::plan(OsFamily::Windows, &FakeProbe::new(OsFamily::Windows), r"C:\dev", "git", &[]);
        assert_eq!(none.unwrap_err().message(), "PowerShell was not found.");
    }

    #[test]
    fn linux_tries_the_known_terminals_in_order_running_the_program_and_then_the_shell() {
        let probe = FakeProbe::new(OsFamily::Linux)
            .with_files(["/usr/bin/gnome-terminal", "/usr/bin/kitty", "/usr/bin/xterm"])
            .with_env("PATH", "/usr/bin");
        let plan = TerminalCommand::plan(OsFamily::Linux, &probe, "/home/alex/dev", "git", &args(&["show", "abc123"]))
            .unwrap();
        let lines: Vec<String> = plan
            .attempts
            .iter()
            .map(|attempt| match attempt {
                TerminalAttempt::Start(step) => {
                    assert_eq!(step.working_directory.as_deref(), Some("/home/alex/dev"));
                    step.to_string()
                }
                other => panic!("{other:?}"),
            })
            .collect();
        let tail = r#"sh -c "$0" "$@"; exec "${SHELL:-sh}" git show abc123"#;
        assert_eq!(
            lines,
            [
                format!("/usr/bin/gnome-terminal -- {tail}"),
                format!("/usr/bin/kitty {tail}"),
                format!("/usr/bin/xterm -e {tail}"),
            ]
        );
        let bare = TerminalCommand::plan(OsFamily::Linux, &FakeProbe::new(OsFamily::Linux), "/x", "git", &[]).unwrap();
        assert!(bare.attempts.is_empty());
        assert!(bare.failure_message.contains("No terminal was found"));
    }

    #[test]
    fn mac_runs_the_command_in_terminal_app_through_applescript() {
        let plan = TerminalCommand::plan(
            OsFamily::MacOs,
            &FakeProbe::new(OsFamily::MacOs),
            "/Users/alex/my dev",
            "git",
            &args(&["log", "-1", "it's \"x\""]),
        )
        .unwrap();
        let [TerminalAttempt::Start(step)] = &plan.attempts[..] else { panic!("{plan:?}") };
        assert_eq!(step.file_name, "/usr/bin/osascript");
        assert_eq!(
            step.arguments,
            [
                "-e",
                r#"tell application "Terminal" to do script "cd '/Users/alex/my dev' && 'git' 'log' '-1' 'it'\\''s \"x\"'""#,
                "-e",
                r#"tell application "Terminal" to activate"#,
            ]
        );
    }
}
