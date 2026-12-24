//! The questions of an OpenSSH program the engine starts. OpenSSH asks them through `SSH_ASKPASS`, which is here the app
//! itself: ssh starts it once per question, it hands the question to the running app over a private channel and prints the
//! answer.
//!
//! It fits the sign-in flow (fail, ask the person, run again). A question whose answer the person has given already gets
//! it. Any other one ends the program at once and becomes a typed error. (A helper that merely fails is not enough:
//! OpenSSH then sends the server an empty password, three times.)
//!
//! What an answer may be given to:
//! - "yes" to an unknown host key only when the host, the port, the key's type and its fingerprint are all what the
//!   person approved, and the text is word for word OpenSSH's;
//! - a passphrase and a password only to the same question. A server can word a question itself (keyboard-interactive);
//!   from OpenSSH 8.5 on it begins with `(user@host) ` and cannot pass for one of ssh's own. Older ones are not asked
//!   through the app at all ([`tells_whose_questions`]);
//! - the answer to any other question once.
//!
//! The channel (a socket, on Windows a named pipe) is this user's alone, wants a token that only the started program has,
//! and is gone when the program has ended. No answer is ever in a variable, an argument, a log or an error.

use crate::network_error::{NeedsPassphrase, SshPurpose, SshQuestion, SshQuestionKind, UnknownHostKey};
use crate::network_ssh_program::showable;
use crate::{Cancel, Git};
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg_attr(unix, path = "ssh_askpass/socket.rs")]
#[cfg_attr(windows, path = "ssh_askpass/pipe.rs")]
mod channel;
#[path = "ssh_askpass/proof.rs"]
mod proof;
pub(crate) use proof::Proof;

/// Where the running app listens. Its presence is what makes the app answer as a helper.
const CHANNEL: &str = "SIMPLE_GIT_DESKTOP_ASKPASS";
const TOKEN: &str = "SIMPLE_GIT_DESKTOP_ASKPASS_TOKEN";
const NOT_REWRITTEN: &str = "MSYS2_ARG_CONV_EXCL";
/// The most of a question that is taken, and shown.
const MOST_ASKED: usize = 16 * 1024;
const MOST_SHOWN: usize = 1000;

// ------------------------------------------------------------------------------------------------- what is asked

/// A question as OpenSSH words it.
#[derive(Debug, PartialEq, Eq)]
enum Question {
    HostKey { host: String, port: u16, key_type: String, fingerprint: String },
    Passphrase { key: PathBuf },
    Password { user: String, host: String },
    Other,
}

fn read_question(text: &str) -> Question {
    host_key(text).or_else(|| passphrase(text)).or_else(|| password(text)).unwrap_or(Question::Other)
}

/// The question about an unknown host key, read by its parts: it begins with the server's name, ends with the question
/// itself, and one line between them has the fingerprint. OpenSSH words that line in more than one way, and other lines
/// around it come and go with the version and the settings. (What a server words itself has a mark at its beginning, so
/// nothing may stand before the first line.) A text that says more than that the key is new stays the program's own.
fn host_key(text: &str) -> Option<Question> {
    let mut lines: Vec<&str> = text.trim_end().lines().map(str::trim_end).collect();
    let first = (!lines.is_empty()).then(|| lines.remove(0))?.strip_prefix("The authenticity of host '")?;
    let first = first.strip_suffix('.').unwrap_or(first).strip_suffix("' can't be established")?;
    if lines.pop()? != "Are you sure you want to continue connecting (yes/no/[fingerprint])?" {
        return None;
    }
    // `name (address)`; a name that holds more than a host name is not one
    let (name, address) = first.strip_suffix(')')?.split_once(" (")?;
    let is_plain =
        |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "._-:[]%<> ".contains(c));
    if !is_plain(name) || name.contains(' ') || !is_plain(address) {
        return None;
    }
    let (host, port) = match name.strip_prefix('[').and_then(|name| name.split_once("]:")) {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (name, 22),
    };
    let is_fingerprint = |line: &&str| line.contains("fingerprint is") || line.contains("SHA256:");
    let (named, others): (Vec<&str>, Vec<&str>) = lines.into_iter().partition(is_fingerprint);
    let [line] = named[..] else { return None };
    let is_a_warning = |line: &&str| {
        let line = line.to_ascii_lowercase();
        ["warning", "changed", "different", "revoked", "attack"].iter().any(|word| line.contains(word))
    };
    // (the names of the person's own known_hosts are set in, and may hold any word)
    if others.iter().filter(|line| !line.starts_with("    ")).any(is_a_warning) {
        return None;
    }
    let (key_type, fingerprint) = line.split_once(" key fingerprint is")?;
    let fingerprint = fingerprint.strip_prefix(':').unwrap_or(fingerprint).strip_prefix(' ')?;
    let fingerprint = fingerprint.strip_suffix('.').unwrap_or(fingerprint);
    let digits = fingerprint.strip_prefix("SHA256:")?;
    let is_type =
        !key_type.is_empty() && key_type.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-');
    if !is_type || digits.len() != 43 || !digits.chars().all(|c| c.is_ascii_alphanumeric() || "+/".contains(c)) {
        return None;
    }
    Some(Question::HostKey {
        host: host.to_string(),
        port,
        key_type: key_type.to_string(),
        fingerprint: fingerprint.to_string(),
    })
}

/// `Enter passphrase for key '<file>': ` (ssh), `Enter passphrase for <file>: ` (ssh-keygen).
fn passphrase(text: &str) -> Option<Question> {
    let name = text.strip_prefix("Enter passphrase for ")?.strip_suffix(": ")?;
    let name = name.strip_prefix("key ").unwrap_or(name);
    let bare = ['\'', '"'].iter().find_map(|quote| name.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(name);
    (!bare.is_empty() && !bare.contains(char::is_control)).then(|| Question::Passphrase { key: PathBuf::from(bare) })
}

/// `<user>@<host>'s password: `. (A server's own question begins with a parenthesis.)
fn password(text: &str) -> Option<Question> {
    let (user, host) = text.strip_suffix("'s password: ")?.rsplit_once('@')?;
    let is_plain =
        |text: &str| !text.is_empty() && !text.contains(|c: char| c.is_control() || c.is_whitespace() || c == '(');
    (is_plain(user) && is_plain(host)).then(|| Question::Password { user: user.to_string(), host: host.to_string() })
}

/// Whether this OpenSSH (the words of `ssh -V`) marks a server's own questions: 8.5 and later do.
pub(crate) fn tells_whose_questions(version: &str) -> bool {
    let number = version.trim_start().strip_prefix("OpenSSH_");
    let number = number.map(|rest| rest.strip_prefix("for_Windows_").unwrap_or(rest)).unwrap_or_default();
    let mut parts = number.split(|c: char| !c.is_ascii_digit()).map(|part| part.parse::<u32>());
    matches!((parts.next(), parts.next()), (Some(Ok(major)), Some(Ok(minor))) if (major, minor) >= (8, 5))
}

/// The text as a dialog can show it.
fn shown(text: &str) -> String {
    let clean = showable(text);
    let clean = clean.trim();
    match clean.char_indices().nth(MOST_SHOWN) {
        Some((at, _)) => format!("{}...", &clean[..at]),
        None => clean.to_string(),
    }
}

// ------------------------------------------------------------------------------------------------- the running app

struct Asked {
    git: Git,
    /// The operation's: it is told while a security key waits for a touch.
    cancel: Cancel,
    purpose: SshPurpose,
    /// The key that signs: ssh-keygen (8.9 for one) asks for its passphrase without a name.
    signs_with: Mutex<Option<PathBuf>>,
    /// The server the person's address names: an answer belongs to it.
    host: String,
    port: u16,
    token: String,
    /// (process that asked, question): a program that asks the same again did not take the answer.
    before: Mutex<HashSet<(u32, String)>>,
    unanswered: Mutex<Option<anyhow::Error>>,
    kill: Mutex<Option<Box<dyn Fn() + Send>>>,
    is_over: AtomicBool,
}

enum Reply {
    Say(String),
    /// Nothing to say: the program shows that it waits for a touch, and ends the helper itself.
    Wait,
    No,
}

impl Asked {
    fn reply(&self, process: u32, hint: &str, text: &str) -> Reply {
        match hint {
            "none" => return Reply::Wait,
            "confirm" => return Reply::No,
            _ => {}
        }
        let network = self.git.network();
        let again = !self.before.lock().unwrap().insert((process, text.to_string()));
        let question = match (read_question(text), &*self.signs_with.lock().unwrap()) {
            (Question::Other, Some(key)) if text == "Enter passphrase: " => Question::Passphrase { key: key.clone() },
            (question, _) => question,
        };
        let error: anyhow::Error = match question {
            Question::HostKey { host, port, key_type, fingerprint } => {
                if !again && network.is_ssh_host_approved(&host, port, &key_type, &fingerprint) {
                    return Reply::Say("yes".to_string());
                }
                UnknownHostKey {
                    host,
                    port,
                    key_type,
                    fingerprint,
                    key: Vec::new(),
                    known_key_types: Vec::new(),
                    known_hosts_file: PathBuf::new(),
                    alias: None,
                    strict: false,
                }
                .into()
            }
            Question::Passphrase { key } => {
                let known = match self.purpose {
                    SshPurpose::Connect => network.passphrase(&key),
                    SshPurpose::Sign => network.signing_passphrase(&key),
                };
                match known {
                    Some(answer) if !again => return Reply::Say(answer),
                    _ if self.purpose == SshPurpose::Sign => self.git.set_signing_passphrase(&key, None),
                    _ => self.git.set_ssh_passphrase(&key, None),
                }
                NeedsPassphrase { key_path: key, rejected: again, purpose: self.purpose }.into()
            }
            question => {
                let kind = match question {
                    Question::Password { user, host } => SshQuestionKind::Password { user, host },
                    _ => SshQuestionKind::Other,
                };
                let question = SshQuestion {
                    host: self.host.clone(),
                    port: self.port,
                    text: shown(text),
                    asked: text.to_string(),
                    rejected: again,
                    kind,
                };
                if again {
                    network.forget_ssh_answer(&question);
                } else if let Some(answer) = network.ssh_answer(&question) {
                    return Reply::Say(answer);
                }
                question.into()
            }
        };
        self.unanswered.lock().unwrap().get_or_insert(error);
        Reply::No
    }
}

/// Whether OpenSSH would start the person's own `SSH_ASKPASS` for a question: then that one is asked.
pub(crate) fn person_has_a_helper(git: &Git) -> bool {
    let filled = |name| git.variable_os(name).filter(|value| !value.is_empty());
    filled("SSH_ASKPASS").is_some()
        && (filled("DISPLAY").is_some() || filled("SSH_ASKPASS_REQUIRE").is_some_and(|value| value == "force"))
}

/// The app's ear for the questions of one started program. Dropped when that has ended.
pub(crate) struct Questions {
    asked: Arc<Asked>,
    channel: PathBuf,
    helper: PathBuf,
}

impl Questions {
    /// None: the app has named no helper, it does not start, or there is no way to listen. The program must then be kept from asking.
    /// `host` and `port` are those of the person's address (none for what signs).
    pub(crate) fn listen(git: &Git, purpose: SshPurpose, host: &str, port: u16, cancel: &Cancel) -> Option<Questions> {
        let helper = git.network().askpass_helper()?;
        if !git.network().askpass_proof.holds_for(&helper, cancel) {
            return None;
        }
        Self::listen_for(helper, git, purpose, host, port, cancel)
    }

    /// Finds out beside other work whether the helper starts, so that `listen` need not wait for it.
    pub(crate) fn prove_helper(git: &Git, cancel: &Cancel) {
        let (git, cancel) = (git.clone(), cancel.clone());
        std::thread::spawn(move || {
            if let Some(helper) = git.network().askpass_helper() {
                git.network().askpass_proof.holds_for(&helper, &cancel);
            }
        });
    }

    fn listen_for(
        helper: PathBuf,
        git: &Git,
        purpose: SshPurpose,
        host: &str,
        port: u16,
        cancel: &Cancel,
    ) -> Option<Questions> {
        let mut token = [0; 16];
        channel::random(&mut token)?;
        let asked = Arc::new(Asked {
            git: git.clone(),
            cancel: cancel.clone(),
            purpose,
            host: host.to_string(),
            port,
            signs_with: Mutex::default(),
            token: words(&token),
            before: Mutex::default(),
            unanswered: Mutex::default(),
            kill: Mutex::default(),
            is_over: AtomicBool::new(false),
        });
        let channel = channel::listen(asked.clone())?;
        Some(Questions { asked, channel, helper })
    }

    /// For the program's environment.
    pub(crate) fn variables(&self) -> Vec<(OsString, OsString)> {
        let mut variables: Vec<(OsString, OsString)> = vec![
            ("SSH_ASKPASS".into(), self.helper.clone().into()),
            ("SSH_ASKPASS_REQUIRE".into(), "force".into()),
            (CHANNEL.into(), self.channel.clone().into()),
            (TOKEN.into(), self.asked.token.clone().into()),
        ];
        if cfg!(windows) {
            // Git for Windows' ssh rewrites what looks like a path in the arguments of a program such as this app, and a
            // question has slashes. This names the beginnings of what it is to leave alone (msys2.org, "Filesystem Paths").
            let mut kept = self.asked.git.variable_os(NOT_REWRITTEN).filter(|own| !own.is_empty()).unwrap_or_default();
            if !kept.is_empty() {
                kept.push(";");
            }
            kept.push("The authenticity of host;Enter passphrase for;(");
            variables.push((NOT_REWRITTEN.into(), kept));
        }
        variables
    }

    /// The key file of a program that signs: whose passphrase it is when the question names none.
    pub(crate) fn signs_with(&self, key: PathBuf) {
        *self.asked.signs_with.lock().unwrap() = Some(key);
    }

    /// How the program is ended when it asks something that has no answer yet.
    pub(crate) fn end_with(&self, kill: impl Fn() + Send + 'static) {
        *self.asked.kill.lock().unwrap() = Some(Box::new(kill));
    }

    /// The question that ended the program.
    pub(crate) fn unanswered(&self) -> Option<anyhow::Error> {
        self.asked.unanswered.lock().unwrap().take()
    }

    /// The server let nobody in: what was answered is not offered to it again without the person.
    pub(crate) fn was_refused(&self) {
        for (_, text) in self.asked.before.lock().unwrap().iter() {
            if let Question::Password { .. } = read_question(text) {
                self.asked.git.network().forget_ssh_answer_to(&self.asked.host, self.asked.port, text);
            }
        }
    }
}

impl Questions {
    /// The program is signed in or has ended: nothing is answered any more.
    pub(crate) fn close(&self) {
        if !self.asked.is_over.swap(true, Ordering::SeqCst) {
            channel::close(&self.channel);
        }
    }
}

impl Drop for Questions {
    fn drop(&mut self) {
        self.close();
    }
}

fn words(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One question: `token`, the process that asks, the hint, each a line, then the text up to the end. The answer is a `+`
/// and its text, or nothing.
/// `known`: who asks, where the channel knows it better than the message.
fn serve(asked: &Asked, known: Option<u32>, bytes: &[u8], stream: &mut impl Write) {
    // (a question that is no text, or was cut within a letter, is a question all the same: without a reply the program would
    // go on with an empty answer)
    let message = String::from_utf8_lossy(bytes);
    let mut parts = message.splitn(4, '\n');
    let (Some(token), Some(process), Some(hint), Some(text)) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return;
    };
    if token != asked.token {
        return;
    }
    let Some(process) = known.or_else(|| process.parse().ok()) else { return };
    match asked.reply(process, hint, text) {
        Reply::Say(answer) => {
            let mut answer = format!("+{answer}").into_bytes();
            let _ = stream.write_all(&answer);
            answer.fill(0);
        }
        Reply::Wait => {
            // (ssh ends the helper once the key was touched: then nobody takes the next byte)
            asked.cancel.waits_for_touch(true);
            while !asked.is_over.load(Ordering::Relaxed) && stream.write_all(b"~").is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
            asked.cancel.waits_for_touch(false);
        }
        Reply::No if hint == "confirm" => {}
        Reply::No => {
            // the program goes first, the helper's answer after it: no empty password is sent. (It may have asked before
            // whoever started it could say how to end it.)
            while !asked.is_over.load(Ordering::Relaxed) {
                if let Some(kill) = &*asked.kill.lock().unwrap() {
                    kill();
                    break;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------- the helper

/// The app started by ssh as its helper: answers and gives the exit code. None: this is an ordinary start. Call it before
/// everything else in `main` (no settings, no window, no log). Without a valid token it prints nothing and fails.
pub fn answer_ssh_question() -> Option<i32> {
    let channel = std::env::var_os(CHANNEL)?;
    if channel == proof::CHECK {
        let token = std::env::var(TOKEN).ok().filter(|token| !token.is_empty());
        let said = token.map(|token| std::io::stdout().write_all(format!("{token}\n").as_bytes()));
        return Some(i32::from(!matches!(said, Some(Ok(())))));
    }
    let asked = std::env::args_os().nth(1).unwrap_or_default();
    Some(match ask(&channel, &asked) {
        Some(mut answer) => {
            answer.push(b'\n');
            let mut out = std::io::stdout();
            let written = out.write_all(&answer).and_then(|()| out.flush());
            answer.fill(0);
            i32::from(written.is_err())
        }
        None => 1,
    })
}

fn ask(channel: &std::ffi::OsStr, text: &std::ffi::OsStr) -> Option<Vec<u8>> {
    let token = std::env::var(TOKEN).ok()?;
    let hint = std::env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
    if hint.contains('\n') {
        return None;
    }
    let message = format!("{token}\n{}\n{hint}\n{}", channel::who_asks(), text.to_string_lossy());
    channel::ask(channel, message.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "The authenticity of host '[h.example]:2222 ([192.0.2.1]:2222)' can't be established.\n\
        ED25519 key fingerprint is SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU.\n\
        This key is not known by any other names\n\
        Are you sure you want to continue connecting (yes/no/[fingerprint])? ";

    /// The words of the ssh in Git for Windows on GitHub's computers, December 2026.
    const NEWER: &str = "The authenticity of host '[127.0.0.1]:60014 ([127.0.0.1]:60014)' can't be established.\n\
        ED25519 key fingerprint is: SHA256:+/xyCtIDuaVi5h4UhnQ89LZRzzTtUS+FIRYAXihxw/g\n\
        This host key is known by the following other names/addresses:\n    \
            C:/Users/RUNNER~1/AppData/Local/Temp/work/known_hosts:1: [127.0.0.1]:60010\n\
        Are you sure you want to continue connecting (yes/no/[fingerprint])? ";

    #[test]
    fn a_host_key_known_by_other_names_is_the_same_question() {
        const NAMES: &str = "This host key is known by the following other names/addresses:\n    \
                             ~/.ssh/known_hosts:1: a.different.example\n    (3 additional names omitted)";
        let known = HOST.replace("This key is not known by any other names", NAMES);
        assert_eq!(read_question(&known), read_question(HOST));
        assert!(matches!(read_question(&known), Question::HostKey { .. }));
    }

    #[test]
    fn the_question_about_a_host_key_is_read_by_its_parts() {
        let expected = Question::HostKey {
            host: "h.example".into(),
            port: 2222,
            key_type: "ED25519".into(),
            fingerprint: "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU".into(),
        };
        assert_eq!(read_question(HOST), expected);
        let newer = Question::HostKey {
            host: "127.0.0.1".into(),
            port: 60014,
            key_type: "ED25519".into(),
            fingerprint: "SHA256:+/xyCtIDuaVi5h4UhnQ89LZRzzTtUS+FIRYAXihxw/g".into(),
        };
        assert_eq!(read_question(NEWER), newer);
        assert_eq!(read_question(&NEWER.replace('\n', "\r\n")), newer);
        let names = "This key is not known by any other names";
        for (from, to) in [
            ("any other names\n", "any other names.\n"),
            ("This key is not known by any other names\n", ""),
            ("established.", "established"),
            ("hSuFU.", "hSuFU"),
            ("fingerprint is SHA256", "fingerprint is: SHA256"),
            (names, "No matching host key fingerprint found in DNS.\nThis key is not known by any other names"),
            (names, "+--[ED25519 256]--+\n|  .o.   E        |\n+----[SHA256]-----+"),
            ("ED25519 key", "Another line.\nED25519 key"),
            ("[fingerprint])? ", "[fingerprint])?"),
        ] {
            assert!(HOST.contains(from), "{from}");
            assert_eq!(read_question(&HOST.replace(from, to)), expected, "{to}");
        }
    }

    #[test]
    fn what_is_not_surely_the_question_about_a_host_key_stays_the_program_s_text() {
        let again = "ED25519 key fingerprint is SHA256:57DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU.";
        for (from, to) in [
            ("established.", "established,\nbut keys of different type are already known for this host."),
            ("established.", "established.\nWARNING: something else"),
            ("This key is not known by any other names", again),
            ("This key is not known by any other names", "SHA256:57DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU"),
            ("h.example]", "h.example (x)]"),
            ("SHA256:4", "MD5:4"),
            ("SHA256:4", "SHA256:"),
            ("SHA256:4", " SHA256:4"),
            ("hSuFU.", "hSuFU.."),
            ("fingerprint is SHA256", "fingerprint is:SHA256"),
            ("fingerprint is SHA256", "fingerprint is not SHA256"),
            ("ED25519 key fingerprint is SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU.\n", ""),
            ("(yes/no/[fingerprint])? ", "(yes/no/[fingerprint])? \nmore"),
            ("The authenticity", "(git@h.example) The authenticity"),
            ("The authenticity", "(git@h.example) Welcome\nThe authenticity"),
        ] {
            assert!(HOST.contains(from), "{from}");
            assert_eq!(read_question(&HOST.replace(from, to)), Question::Other, "{to}");
        }
        assert_eq!(read_question("\n"), Question::Other);
    }

    #[test]
    fn the_other_questions() {
        let key = |name: &str| Question::Passphrase { key: name.into() };
        assert_eq!(read_question("Enter passphrase for key '/k/id': "), key("/k/id"));
        assert_eq!(read_question("Enter passphrase for /k/id: "), key("/k/id"));
        assert_eq!(read_question("Enter passphrase for \"/k/id\": "), key("/k/id"));
        let password = Question::Password { user: "git".into(), host: "h".into() };
        assert_eq!(read_question("git@h's password: "), password);
        // what a server words itself is never one of ssh's own questions
        for text in ["Enter passphrase for key '/k/id': ", "git@h's password: ", "Password: "] {
            assert_eq!(read_question(&format!("(git@h) {text}")), Question::Other, "{text}");
        }
        assert_eq!(read_question(""), Question::Other);
    }

    #[test]
    fn only_an_openssh_that_marks_a_servers_questions_is_asked_through_the_app() {
        for (words, answer) in [
            ("OpenSSH_8.9p1 Ubuntu-3, OpenSSL 3.0.2", true),
            ("OpenSSH_8.5p1", true),
            ("OpenSSH_10.0p2", true),
            ("OpenSSH_for_Windows_9.5p1, LibreSSL 3.8.2", true),
            ("OpenSSH_8.4p1", false),
            ("OpenSSH_for_Windows_8.1p1, LibreSSL 3.0.2", false),
            ("plink: Release 0.80", false),
            ("", false),
        ] {
            assert_eq!(tells_whose_questions(words), answer, "{words}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_channel_answers_only_who_has_the_token_and_ends_with_the_program() {
        use std::io::{Read, Write};
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixStream;
        use std::path::Path;

        fn ask(questions: &Questions, token: &str, process: u32, text: &str) -> String {
            let mut stream = UnixStream::connect(&questions.channel).unwrap();
            stream.write_all(format!("{token}\n{process}\n\n{text}").as_bytes()).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            answer
        }
        const KEY: &str = "Enter passphrase for key '/k': ";
        let key = Path::new("/k");
        let git = Git::native(Vec::<(String, String)>::new());
        assert!(Questions::listen(&git, SshPurpose::Connect, "h", 22, &Cancel::new()).is_none(), "no helper is named");
        git.set_ssh_question_helper(Path::new("/none/helper"));
        assert!(Questions::listen(&git, SshPurpose::Connect, "h", 22, &Cancel::new()).is_none(), "it does not start");
        git.set_ssh_passphrase(key, Some("to connect"));
        let start = |purpose| {
            let questions = Questions::listen_for("/helper".into(), &git, purpose, "h", 22, &Cancel::new()).unwrap();
            let killed = Arc::new(AtomicBool::new(false));
            let seen = killed.clone();
            questions.end_with(move || seen.store(true, Ordering::Relaxed));
            let token = questions.asked.token.clone();
            (questions, killed, token)
        };
        let (questions, killed, token) = start(SshPurpose::Connect);
        let mode = std::fs::metadata(questions.channel.parent().unwrap()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert!(questions.variables().iter().all(|(_, value)| value != "to connect"));
        for wrong in ["", &token[1..], &token.to_uppercase().replace(|c: char| c.is_ascii_digit(), "0")] {
            assert_eq!(ask(&questions, wrong, 7, KEY), "");
        }
        assert!(questions.unanswered().is_none() && !killed.load(Ordering::Relaxed));
        assert_eq!(ask(&questions, &token, 7, KEY), "+to connect");
        // another program of the same connection (a jump) uses the same key; the same one asks again when it was wrong
        assert_eq!(ask(&questions, &token, 8, KEY), "+to connect");
        assert_eq!(ask(&questions, &token, 7, KEY), "");
        assert!(killed.load(Ordering::Relaxed));
        let error = questions.unanswered().unwrap();
        assert!(crate::needs_passphrase(&error).unwrap().rejected);
        assert!(git.network().passphrase(key).is_none());

        // a passphrase is for its purpose only, and one for signing ends with the operation
        git.set_ssh_passphrase(key, Some("to connect"));
        let operation = git.signing_passphrases();
        let (signing, _, sign_token) = start(SshPurpose::Sign);
        assert_eq!(ask(&signing, &sign_token, 7, KEY), "");
        let error = signing.unanswered().unwrap();
        let needs = crate::needs_passphrase(&error).unwrap();
        assert_eq!((needs.purpose, needs.rejected), (SshPurpose::Sign, false));
        git.set_signing_passphrase(key, Some("to sign"));
        let (signing, _, sign_token) = start(SshPurpose::Sign);
        assert_eq!(ask(&signing, &sign_token, 7, KEY), "+to sign");
        assert_eq!(ask(&questions, &token, 9, KEY), "+to connect");
        // another operation, or a part of this one, that ends first takes nothing away
        drop(git.signing_passphrases());
        assert!(git.network().signing_passphrase(key).is_some());
        drop(operation);
        assert!(git.network().signing_passphrase(key).is_none());

        // a host key is accepted only when all of it was approved
        let approve = |host: &str, port, kind: &str, fingerprint: &str| {
            let key = UnknownHostKey {
                host: host.into(),
                port,
                key_type: kind.into(),
                fingerprint: fingerprint.into(),
                key: Vec::new(),
                known_key_types: Vec::new(),
                known_hosts_file: PathBuf::new(),
                alias: None,
                strict: false,
            };
            git.trust_host_key(&key).unwrap();
        };
        let print = "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU";
        approve("other", 2222, "ED25519", print);
        approve("h.example", 22, "ED25519", print);
        approve("h.example", 2222, "RSA", print);
        approve("h.example", 2222, "ED25519", "SHA256:x");
        assert_eq!(ask(&questions, &token, 7, HOST), "");
        assert!(crate::unknown_host_key(&questions.unanswered().unwrap()).is_some());
        approve("h.example", 2222, "ED25519", print);
        assert_eq!(ask(&questions, &token, 8, HOST), "+yes");

        let folder = questions.channel.parent().unwrap().to_path_buf();
        drop(questions);
        assert!(!folder.exists());
    }

    #[test]
    fn a_long_text_is_cut_and_cleaned() {
        assert_eq!(shown(" \u{1b}[31mCode\u{7}: "), "Code:");
        assert_eq!(shown(&"ä".repeat(5000)).chars().count(), MOST_SHOWN + 3);
    }
}
