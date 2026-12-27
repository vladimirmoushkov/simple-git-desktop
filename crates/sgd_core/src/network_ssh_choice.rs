//! Which program for ssh is started, of which kind it is, and how a command line of the person becomes a process.
//!
//! What Git does with the settings was seen in runs (artifacts/nogit/design/ssh-behaviour.md, sections 3 and 4). The twins
//! are tests/native_ssh_program.rs and tests/native_ssh_behaviour.rs.

use crate::Git;
use crate::command_words;
use crate::config_value::{self, Choose};
use crate::native_write::hooks::find_shell;
use crate::network_error::refused;
use crate::network_ssh_program::{find, named};
use crate::transport::{GitAuthentication, GitAuthenticationKind};
use anyhow::Result;
use git2::Config;
use std::path::Path;
use std::process::Command;

/// The kinds of command line that ssh programs understand (`ssh.variant`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Variant {
    Ssh,
    Simple,
    Plink,
    Putty,
    TortoisePlink,
}

/// A program and why it is the one to start.
#[derive(Debug)]
pub(crate) struct Choice {
    /// A command for the shell, or one program.
    pub(crate) command: String,
    pub(crate) is_command_line: bool,
    /// Arguments that come before Git's own (a sign-in profile's key).
    pub(crate) own: Vec<String>,
    /// What the person or the program's name says; None: the program is asked (`-G`).
    pub(crate) variant: Option<Variant>,
}

/// The program of a connection, or None when the built-in ssh makes it: no setting names a program, and nothing
/// (`needs_openssh`, the refusal of the built-in ssh) asks for OpenSSH. A sign-in profile of the app says what is started
/// in place of the settings, but it is no reason of its own to start a program.
pub(crate) fn choose(
    git: &Git,
    config: &Config,
    profile: Option<&GitAuthentication>,
    needs_openssh: Option<anyhow::Error>,
) -> Result<Option<Choice>> {
    let setting = named(git, config)?;
    if setting.is_none() && needs_openssh.is_none() {
        return Ok(None);
    }
    if let Some((usual, mut choice)) = profile.and_then(of_profile) {
        if choice.command.is_empty() {
            choice.command = installed(git, usual, needs_openssh)?;
        }
        return Ok(Some(choice));
    }
    let (command, is_command_line) = match (setting, needs_openssh) {
        (Some(setting), _) => setting,
        (None, refusal) => (installed(git, "ssh", refusal)?, false),
    };
    let variant = match kind_setting(git, config)? {
        Kind::Is(variant) => Some(variant),
        Kind::ByName => kind_by_name(&command, is_command_line),
    };
    Ok(Some(Choice { command, is_command_line, own: Vec::new(), variant }))
}

/// The program for a command of its own on the server, where the built-in ssh makes the connections: the one that `choose` takes
/// when something needs OpenSSH. None: it is not on this computer.
pub(crate) fn beside_the_built_in(
    git: &Git,
    config: &Config,
    profile: Option<&GitAuthentication>,
) -> Result<Option<Choice>> {
    let usual = match profile.and_then(of_profile) {
        Some((_, choice)) if !choice.command.is_empty() => None,
        Some((usual, _)) => Some(usual),
        None => Some("ssh"),
    };
    if usual.is_some_and(|name| find(git, name, None).is_none()) {
        return Ok(None);
    }
    choose(git, config, profile, Some(crate::network_error::refused("ssh", "OpenSSH is needed")))
}

/// The client of a profile with its key, and the name of the usual client for a profile that names none. (Whether the key
/// is there is checked with the rest of the profile.)
fn of_profile(profile: &GitAuthentication) -> Option<(&'static str, Choice)> {
    let (variant, own) = match profile.kind {
        GitAuthenticationKind::GitDefaults | GitAuthenticationKind::HttpsGcm => return None,
        GitAuthenticationKind::OpenSshAgent => (Variant::Ssh, Vec::new()),
        GitAuthenticationKind::OpenSshKey => {
            let key = profile.key_path.clone().unwrap_or_default();
            (Variant::Ssh, vec!["-o".to_string(), "IdentitiesOnly=yes".to_string(), "-i".to_string(), key])
        }
        GitAuthenticationKind::Pageant => (Variant::Plink, vec!["-agent".to_string(), "-batch".to_string()]),
    };
    let command = profile.client_path.clone().unwrap_or_default();
    let usual = if variant == Variant::Plink { "plink" } else { "ssh" };
    Some((usual, Choice { command, is_command_line: false, own, variant: Some(variant) }))
}

/// The program `name` of this computer as a whole path. When it is not there `refusal` says why it was needed; without one
/// the start of the program will say that it is missing. (One in a folder whose name is not text is found again by its
/// name.)
fn installed(git: &Git, name: &str, refusal: Option<anyhow::Error>) -> Result<String> {
    match (find(git, name, None), refusal) {
        (Some(found), _) => Ok(found.into_os_string().into_string().unwrap_or_else(|_| name.to_string())),
        (None, Some(refusal)) => Err(refusal),
        (None, None) => Ok(name.to_string()),
    }
}

enum Kind {
    Is(Variant),
    ByName,
}

/// The kind that a setting gives the program, whichever program it is: `GIT_SSH_VARIANT`, else `ssh.variant`. The words
/// are exact; one that nobody knows, and an empty one, mean the options of ssh.
fn kind_setting(git: &Git, config: &Config) -> Result<Kind> {
    let word = match config_value::variable(git, "GIT_SSH_VARIANT").refused()? {
        Some(word) => Some(word),
        None => config_value::text(config, "ssh.variant").refused()?,
    };
    Ok(match word.as_deref() {
        None | Some("auto") => Kind::ByName,
        Some("simple") => Kind::Is(Variant::Simple),
        Some("plink") => Kind::Is(Variant::Plink),
        Some("putty") => Kind::Is(Variant::Putty),
        Some("tortoiseplink") => Kind::Is(Variant::TortoisePlink),
        Some(_) => Kind::Is(Variant::Ssh),
    })
}

/// The kind that the program's file name tells, in capitals or not, with `.exe` or without. In a command line the first
/// word is the program, also when it is a variable for the shell (`X=1 plink` is none we know).
fn kind_by_name(command: &str, is_command_line: bool) -> Option<Variant> {
    let program =
        if is_command_line { command_words::split(command).ok()?.into_iter().next()? } else { command.to_string() };
    let name = Path::new(&program).file_name()?.to_str()?.to_ascii_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "ssh" => Some(Variant::Ssh),
        "plink" => Some(Variant::Plink),
        "tortoiseplink" => Some(Variant::TortoisePlink),
        _ => None,
    }
}

/// How a command line that is written for a shell is started; the arguments are still to be added.
pub(crate) enum Start {
    /// The shell runs the line, with the arguments behind the line's own words.
    Shell(Command),
    /// There is no shell (Windows without Git), and the line needs none: a program and its first arguments.
    Program(String, Vec<String>),
}

pub(crate) fn for_the_shell(git: &Git, line: &str) -> Result<Start> {
    let roots = crate::config_context::git_for_windows_roots_in(&|name| git.variable(name));
    if let Some(shell) = find_shell(&roots) {
        let mut command = Command::new(shell);
        // (the word after the script is the shell's name for it: its complaints begin with that)
        let whole = format!("{line} \"$@\"");
        crate::program_arguments::add_line(&mut command, whole.as_ref(), line, [""; 0])
            .map_err(|why| refused("core.sshCommand", format!("The SSH command cannot be started: {why}.")))?;
        return Ok(Start::Shell(command));
    }
    let mut words = words_without_a_shell(line).unwrap_or_default().into_iter();
    match words.next() {
        Some(program) => Ok(Start::Program(program, words.collect())),
        None => Err(refused(
            "core.sshCommand",
            format!(
                "The SSH command of your settings ({line}) needs `sh`, which was not found. Install Git for Windows, or \
                 name only the program and its options there."
            ),
        )),
    }
}

/// The words a shell would make of `line`, when blanks, quotes and backslashes are all it has to understand. None: there
/// is more in it (a variable, a pattern, a second command), or it does not end.
fn words_without_a_shell(line: &str) -> Option<Vec<String>> {
    let mut plain = String::with_capacity(line.len());
    let mut quote = None;
    let mut characters = line.trim_matches([' ', '\t']).chars();
    while let Some(c) = characters.next() {
        plain.push(c);
        match (quote, c) {
            (_, '\n' | '\r') => return None,
            (Some(open), _) if c == open => quote = None,
            (Some('\''), _) => {}
            (_, '$' | '`') => return None,
            (_, '\\') => {
                let next = characters.next().filter(|next| *next != '\n')?;
                if quote.is_some() && !matches!(next, '"' | '\\' | '$' | '`') {
                    // (between double quotes a shell keeps this backslash, `"C:\Program Files"`, and `split` does not)
                    plain.push('\\');
                    plain.push('\\');
                }
                plain.push(next);
            }
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '|' | '&' | ';' | '<' | '>' | '(' | ')' | '*' | '?' | '[' | '#' | '~') => return None,
            (None, _) => {}
        }
    }
    let words = command_words::split(&plain).ok()?;
    let program = words.first()?;
    // (`NAME=value program` sets a variable)
    (!program.is_empty() && !program.contains('=')).then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_a_program_tells_its_kind() {
        for (command, is_line, kind) in [
            ("/usr/bin/ssh", false, Some(Variant::Ssh)),
            ("/a folder/PLINK.EXE", false, Some(Variant::Plink)),
            ("/x/plink -v", false, None),
            ("/x/TortoisePlink.exe -v", true, Some(Variant::TortoisePlink)),
            ("'/a folder/plink' -v", true, Some(Variant::Plink)),
            ("/a\\ folder/plink", true, Some(Variant::Plink)),
            ("X=1 plink", true, None),
            ("plink 'x", true, None),
            ("putty", true, None),
            ("/x/ssh.sh", false, None),
            ("", false, None),
        ] {
            assert_eq!(kind_by_name(command, is_line), kind, "{command}");
        }
    }

    #[test]
    fn a_profile_names_its_client_with_its_options() {
        let made = |kind| {
            let mut profile = GitAuthentication::new(kind);
            profile.client_path = Some("/a folder/client".into());
            profile.key_path = Some("/keys/it's".into());
            of_profile(&profile).map(|(usual, choice)| {
                assert_eq!((choice.command.as_str(), choice.is_command_line), ("/a folder/client", false));
                (usual, choice.own.join(" "), choice.variant.unwrap())
            })
        };
        use GitAuthenticationKind::*;
        let options = "-o IdentitiesOnly=yes -i /keys/it's";
        assert_eq!(made(OpenSshKey), Some(("ssh", options.to_string(), Variant::Ssh)));
        assert_eq!(made(OpenSshAgent), Some(("ssh", String::new(), Variant::Ssh)));
        assert_eq!(made(Pageant), Some(("plink", "-agent -batch".to_string(), Variant::Plink)));
        assert_eq!((made(GitDefaults), made(HttpsGcm)), (None, None));
    }

    /// Without a shell a line has the words `sh` would give it, or none.
    #[test]
    fn a_line_without_a_shell_has_the_words_of_a_shell() {
        let lines = [
            "ssh -v",
            "  ssh   -v\t-o  A=b ",
            "'/a folder/ssh' -i 'C:\\keys\\id'",
            "\"C:\\Program Files\\ssh.exe\" -v",
            "\"a\\\"b\\\\c\\d\" x",
            "a\\ b c'd'\"e\" ''",
            "ssh 'a|b;$c' \"d*e?f~\"",
            "ssh a%b!c{d}",
        ];
        for line in lines {
            let words = words_without_a_shell(line).unwrap_or_else(|| panic!("{line}: no words"));
            #[cfg(unix)]
            {
                let script = format!("for word in {line}; do printf '%s\\0' \"$word\"; done");
                let said = Command::new("/bin/sh").arg("-c").arg(script).output().unwrap();
                let said = String::from_utf8(said.stdout).unwrap();
                assert_eq!(words, said.split_terminator('\0').collect::<Vec<_>>(), "{line}");
            }
            assert!(!words.is_empty());
        }
        for line in [
            "",
            " ",
            "X=1 ssh",
            "ssh $HOME",
            "ssh \"$HOME\"",
            "ssh `id`",
            "ssh; id",
            "ssh | id",
            "ssh ~/x",
            "ssh *",
            "ssh #x",
            "ssh 'x",
            "ssh \"x",
            "ssh x\\",
            "ssh\nid",
            "(ssh)",
            "ssh > x",
            "ssh & id",
            "ssh a[b]",
        ] {
            assert_eq!(words_without_a_shell(line), None, "{line:?}");
        }
    }
}
