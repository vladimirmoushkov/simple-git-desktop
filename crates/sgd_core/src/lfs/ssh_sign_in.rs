//! The sign-in for large files that a server gives over SSH: `git-lfs-authenticate <path> upload|download`, run on the server
//! by the person's own ssh program, prints an address and the headers to send there (docs/api/authentication.md of git-lfs has
//! it; what git-lfs 3.8.1 asks and does was measured, `native_lfs_ssh` has the twins).
//!
//! The answer is as good as a password. It is kept in memory for one operation in one direction, its headers go to the origin
//! it names and to no other, and nothing of it is in a message, a log or a `Debug` text but the name of that server.

use super::batch::{self, Way};
use super::endpoint::{self, Endpoint};
use super::http::Headers;
use crate::network_conn::{ForACommand, program_for_a_command};
use crate::network_error::refused;
use crate::network_ssh_program::Said;
use crate::process::git_error;
use crate::{Cancel, Git, GitAuthentication};
use anyhow::Result;
use git2::Repository;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

/// What the server is asked for.
const PROGRAM: &str = "git-lfs-authenticate";
/// No sign-in is longer.
const MOST_SAID: usize = 64 * 1024;
/// A sign-in that ends so soon is renewed before the next question. (Longer than what counts as run out for an object, which
/// is what leads to that question.)
const EARLY: Duration = Duration::from_secs(10);

/// How many sign-ins before the current one are remembered, so that no message repeats one. (One question is asked at a time, so
/// none still runs with an older one.)
const MOST_BEFORE: usize = 16;

/// What the server gave.
pub(crate) struct Given {
    /// Where the large files are, without a slash at the end.
    pub url: String,
    origin: String,
    pub headers: Headers,
    pub until: Option<SystemTime>,
}

#[cfg(test)]
impl Given {
    pub(super) fn new(url: &str, headers: Headers, until: Option<SystemTime>) -> Given {
        let origin = crate::network_auth::origin_of(url).unwrap();
        Given { url: url.to_string(), origin, headers, until }
    }
}

// (the headers are as good as a password)
impl std::fmt::Debug for Given {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Given").field("headers", &self.headers.len()).finish_non_exhaustive()
    }
}

/// How the question over SSH ended.
#[derive(Debug)]
pub(crate) enum Went {
    Given(Given),
    /// The server has no such command: it is asked over https, and nobody has to hear of it.
    NoCommand,
    /// The person's ssh program can't ask, though the connection itself was possible. The server is asked over https, and this
    /// says why.
    Not(String),
}

/// Asks the server. It gets the secrets of the answers before, which no message may repeat.
pub(super) type Ask = Box<dyn Fn(&[String]) -> Result<Went> + Send + Sync>;

/// A sign-in that the threads of an operation share.
pub(crate) struct SignIn {
    ask: Ask,
    now: Mutex<Now>,
}

struct Now {
    given: Arc<Given>,
    /// The last ones before it, [`MOST_BEFORE`] at most.
    before: VecDeque<Arc<Given>>,
}

impl Now {
    fn secrets(&self) -> Vec<String> {
        self.before.iter().chain([&self.given]).flat_map(|given| secrets_of(&given.headers)).collect()
    }
}

// (the secrets are as good as a password)
impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignIn")
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn secrets_of(headers: &Headers) -> impl Iterator<Item = String> + '_ {
    headers.iter().flat_map(|(_, value)| value.split_whitespace().map(String::from))
}

impl SignIn {
    pub(crate) fn current(&self) -> Arc<Given> {
        lock(&self.now).given.clone()
    }

    pub(crate) fn secrets(&self) -> Vec<String> {
        lock(&self.now).secrets()
    }

    /// The sign-in for the next question: a new one when this one ends in a moment.
    pub(crate) fn fresh(&self) -> Result<Arc<Given>> {
        let mut now = lock(&self.now);
        if now.given.until.is_some_and(|until| until < SystemTime::now() + EARLY) {
            self.renew(&mut now)?;
        }
        Ok(now.given.clone())
    }

    /// Another one than `refused`, which the server did not accept. One that another thread has got meanwhile will do.
    pub(crate) fn after(&self, refused: &Arc<Given>) -> Result<Arc<Given>> {
        let mut now = lock(&self.now);
        if Arc::ptr_eq(&now.given, refused) {
            self.renew(&mut now)?;
        }
        Ok(now.given.clone())
    }

    /// (Under the lock: the others wait for this one.)
    fn renew(&self, now: &mut Now) -> Result<()> {
        let Went::Given(given) = (self.ask)(&now.secrets())? else {
            return Err(no_sign_in("The server gives no sign-in for the large files over SSH any more"));
        };
        // (what is known of that server, its proxy and the person's settings for it, was looked up for the first one)
        if given.origin != now.given.origin {
            return Err(no_sign_in("The server named another server for the large files than before"));
        }
        let before = std::mem::replace(&mut now.given, Arc::new(given));
        now.before.push_back(before);
        if now.before.len() > MOST_BEFORE {
            now.before.pop_front();
        }
        Ok(())
    }
}

fn no_sign_in(what: &str) -> anyhow::Error {
    git_error(format!("fatal: Git LFS: {what}."), 128)
}

/// The sign-ins of one operation, one for each address and direction. The server is asked once.
#[derive(Default)]
pub(crate) struct SignIns(Mutex<HashMap<(String, bool), Found>>);

#[derive(Clone)]
struct Found {
    endpoint: Option<Endpoint>,
    sign_in: Option<Arc<SignIn>>,
    note: Option<String>,
}

/// Where the large files are, once the server was asked over SSH.
#[derive(Debug)]
pub(crate) struct Reached {
    pub endpoint: Endpoint,
    /// None: nothing was given, or an address without a header. The person's own sign-ins count.
    pub sign_in: Option<Arc<SignIn>>,
    /// The person's ssh program could not do what the built-in connection did: the words for a notice.
    pub note: Option<String>,
}

impl SignIns {
    /// `endpoint` as it is, unless it was made of an SSH address of the person's.
    pub(crate) fn reached(&self, endpoint: Endpoint, way: Way, ask: impl FnOnce(String) -> Ask) -> Result<Reached> {
        let Some(address) = endpoint.ssh.clone() else {
            return Ok(Reached { endpoint, sign_in: None, note: None });
        };
        let mut all = lock(&self.0);
        let key = (address.clone(), way == Way::Up);
        let found = match all.get(&key) {
            Some(found) => found.clone(),
            None => {
                let ask = ask(address.clone());
                let found = match ask(&[])? {
                    Went::Given(given) => {
                        let there = Endpoint {
                            url: given.url.clone(),
                            origin: given.origin.clone(),
                            user_info: None,
                            asked_by_repository: false,
                            ssh: Some(address),
                        };
                        let has_one = !given.headers.is_empty();
                        let now = Mutex::new(Now { given: Arc::new(given), before: VecDeque::new() });
                        let sign_in = has_one.then(|| Arc::new(SignIn { ask, now }));
                        Found { endpoint: Some(there), sign_in, note: None }
                    }
                    Went::NoCommand => Found { endpoint: None, sign_in: None, note: None },
                    Went::Not(why) => {
                        let host = super::http::host_of(&endpoint.url);
                        let note = format!(
                            "{host} was asked for the large files over HTTPS: {why}, so there was no sign-in for them over SSH"
                        );
                        Found { endpoint: None, sign_in: None, note: Some(note) }
                    }
                };
                all.insert(key, found.clone());
                found
            }
        };
        let Found { endpoint: there, sign_in, note } = found;
        Ok(Reached { endpoint: there.unwrap_or(endpoint), sign_in, note })
    }

    /// What the person has to hear after an operation that went well.
    pub(crate) fn notes(&self) -> Vec<String> {
        lock(&self.0).values().filter_map(|found| found.note.clone()).collect()
    }
}

/// What the question to the server needs.
pub(crate) struct Asker<'a> {
    pub git: &'a Git,
    pub repo: &'a Repository,
    pub profile: Option<&'a GitAuthentication>,
    /// The key file that signed in when the app made the connection itself.
    pub key: Option<PathBuf>,
    pub cancel: &'a Cancel,
}

impl Asker<'_> {
    pub(crate) fn over_ssh(self, way: Way) -> impl FnOnce(String) -> Ask {
        let (git, cancel) = (self.git.clone(), self.cancel.clone());
        let (git_dir, profile, key) = (self.repo.path().to_path_buf(), self.profile.cloned(), self.key);
        move |address| {
            Box::new(move |secrets| {
                let repo = Repository::open(&git_dir).map_err(|error| crate::native_write::fatal(&error))?;
                let config = repo.config().and_then(|mut config| config.snapshot());
                let config = config.map_err(|error| crate::native_write::fatal(&error))?;
                if super::settings::only_over_ssh(&config)? {
                    return Err(refused(
                        "lfs.sshtransfer",
                        "lfs.sshtransfer is always: the large files are to go over SSH, which Simple Git Desktop does not do \
                         yet. Nothing was sent.",
                    ));
                }
                let found = program_for_a_command(&git, &config, &address, profile.as_ref(), key.as_deref(), &cancel)?;
                let Some(found) = found else { return Ok(Went::Not("no ssh program was found".to_string())) };
                ask(&git, &found, repo.workdir().unwrap_or(repo.path()), way, secrets)
            })
        }
    }
}

fn ask(git: &Git, found: &ForACommand, folder: &Path, way: Way, secrets: &[String]) -> Result<Went> {
    let ForACommand { program, host, beside_the_built_in } = found;
    program.start_in(folder);
    // (the person's own program may have a question of its own, which takes as long as the person does)
    let may_ask_a_person = !beside_the_built_in;
    let said = program.ask(|path| command(path, way), MOST_SAID, git.network_read_timeout(), may_ask_a_person)?;
    let over =
        |what: &str| no_sign_in(&format!("{host} was asked over SSH for a sign-in for the large files, and {what}"));
    match said {
        Said::Answer(text) => match read(&text, SystemTime::now()) {
            Ok(went) => Ok(went),
            Err(NotUsed::WithoutEncryption) => Err(refused(
                "Git LFS",
                format!(
                    "{host} names an address without encryption (http) for the large files. Simple Git Desktop sends no sign-in \
                     there. No large file was asked for or sent."
                ),
            )),
            Err(NotUsed::Because(what)) => Err(over(what)),
        },
        Said::Ended { code: Some(code), words, .. } if code != 255 && names_no_command(&words) => Ok(Went::NoCommand),
        // (a shell's word for a command that it does not find: the server's, or the one that starts the person's program)
        Said::Ended { code: Some(127), words, text } => match shown(&words, &text, secrets) {
            words if words.is_empty() || words.contains(PROGRAM) => Ok(Went::NoCommand),
            words => {
                let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
                Ok(Went::Not(format!("your ssh program ended with \"{words}\"")))
            }
        },
        Said::Ended { code: Some(255), .. } if *beside_the_built_in => {
            Ok(Went::Not("your ssh program was not let in".to_string()))
        }
        Said::Ended { words, text, .. } => {
            let words = shown(&words, &text, secrets);
            let what = if words.is_empty() { "gave none".to_string() } else { format!("gave none.\n{words}") };
            Err(over(what.trim_end_matches('.')))
        }
        Said::NotStarted(_) if *beside_the_built_in => Ok(Went::Not("your ssh program does not start".to_string())),
        Said::NotStarted(error) => Err(error),
        Said::TooMuch => Err(over("answered with far more than a sign-in")),
        Said::Silent => Err(over("did not answer in time")),
    }
}

/// The program's error output for a message. Without it when it repeats anything that may be a secret.
fn shown(words: &str, text: &[u8], secrets: &[String]) -> String {
    let text = String::from_utf8_lossy(text);
    let parts = text.split(|c: char| c.is_whitespace() || "\"',{}".contains(c)).filter(|part| part.len() > 7);
    let mut secrets = secrets.iter().map(String::as_str).filter(|secret| secret.len() > 3).chain(parts);
    if secrets.any(|secret| words.contains(secret)) {
        return String::new();
    }
    batch::shortened(words.trim().to_string())
}

/// Whether the server says that it has no such command. A shell names what it did not find, and it has to be this one: a script
/// that is the person's ssh program says the same of a tool that it misses, and that is a reason the person has to hear.
/// Servers that let a person run some commands only have words of their own.
fn names_no_command(words: &str) -> bool {
    words.to_ascii_lowercase().lines().any(|line| {
        let has = |parts: &[&str]| parts.iter().any(|part| line.contains(part));
        let behind = line.split(PROGRAM).skip(1).any(|rest| {
            let rest = rest.trim_start_matches(['\'', '"']);
            [": not found", ": command not found", ": no such file", " is not recognized"]
                .iter()
                .any(|words| rest.starts_with(words))
        });
        behind
            || line.contains("command not found: git-lfs-authenticate")
            || line.contains("command") && has(&["unknown", "unrecognized", "invalid", "not a valid"])
    })
}

/// The one argument for the server's shell, in the very words of git-lfs, since some servers compare the text: a path of these
/// characters stands as it is, any other in single quotes (its `ShellQuoteSingle`).
fn command(path: &[u8], way: Way) -> Result<OsString> {
    if path.starts_with(b"-") {
        return Err(refused("remote URL", "its path begins with -, which the server would take for an option"));
    }
    let is_plain = !path.is_empty() && path.iter().all(|byte| byte.is_ascii_alphanumeric() || b"_@/.-".contains(byte));
    let mut word = Vec::with_capacity(path.len() + 2);
    if is_plain {
        word.extend(path);
    } else {
        word.push(b'\'');
        for byte in path {
            match byte {
                b'\'' => word.extend(br"'\''"),
                _ => word.push(*byte),
            }
        }
        word.push(b'\'');
    }
    let word = crate::paths::from_bytes(&word).ok_or_else(|| {
        refused("remote URL", "its path is not valid text, which this system cannot hand to a program")
    })?;
    let mut command = OsString::from(format!("{PROGRAM} "));
    command.push(word);
    command.push(if way == Way::Up { " upload" } else { " download" });
    Ok(command)
}

#[derive(Debug, PartialEq, Eq)]
enum NotUsed {
    WithoutEncryption,
    Because(&'static str),
}

/// Reads what the server printed. An error has nothing of it.
fn read(text: &[u8], now: SystemTime) -> std::result::Result<Went, NotUsed> {
    if text.trim_ascii().is_empty() {
        return Ok(Went::NoCommand);
    }
    let body: Value =
        serde_json::from_slice(text).map_err(|_| NotUsed::Because("answered with something that is no sign-in"))?;
    let href = match body.get("href") {
        None | Some(Value::Null) if body.is_object() => return Ok(Went::NoCommand),
        Some(Value::String(href)) if href.is_empty() => return Ok(Went::NoCommand),
        Some(Value::String(href)) => href,
        _ => return Err(NotUsed::Because("answered with something that is no sign-in")),
    };
    let there = endpoint::parsed(href.trim_end_matches('/')).filter(|there| there.user_info.is_none());
    let there = there.ok_or(NotUsed::Because("gave an address that can't be used"))?;
    if !there.origin.starts_with("https://") {
        return Err(NotUsed::WithoutEncryption);
    }
    let headers = batch::headers_of_a_sign_in(body.get("header"));
    let headers = headers.ok_or(NotUsed::Because("gave a header that can't be sent"))?;
    let until = batch::until(&body, now);
    if until.is_some_and(|until| until <= now) {
        return Err(NotUsed::Because(
            "gave one that has already run out. Check the date and the time of this computer",
        ));
    }
    Ok(Went::Given(Given { url: there.url, origin: there.origin, headers, until }))
}

#[cfg(test)]
#[path = "ssh_sign_in_tests.rs"]
mod tests;
