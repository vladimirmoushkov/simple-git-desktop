//! Signed commits: the person's own signing program, as Git runs it (Git 2.56.1: gpg-interface.c, commit.c).
//!
//! [`Signer::prepare`] reads every setting and finds the program before the caller writes anything. [`create_commit`]
//! makes the commit's bytes, has them signed and writes the object only after a good signature: a program that fails, a
//! Cancel or a kill leaves no object and no lock. The program can wait for a person for minutes (a passphrase, a hardware
//! key). Callers hold no lock of the repository meanwhile, and nothing is committed when what the commit was made from
//! changed in that time ([`Watched`]).
//!
//! No secret passes through here: gpg asks through its agent, ssh-keygen through the SSH agent, the person's own
//! `SSH_ASKPASS` or the application's helper ([`crate::ssh_askpass`]). With that one a question ends ssh-keygen, the
//! application asks the person ([`crate::SigningQuestion`]) and only ssh-keygen starts again: what the operation did
//! before it is not done twice. The program's standard output and what is signed are never logged or shown.
//!
//! Differences from Git, each on purpose: settings that stop Git at the signature are found before the first change; a
//! program that says it signed and gives no whole signature is an error (Git makes a commit that is unsigned or that
//! nobody can verify); the output of
//! `gpg.ssh.defaultKeyCommand` is not repeated in an error; on macOS, whose apps get a short `PATH` from the Dock, a program
//! named without a folder is looked for in the folders of the package managers last.

use super::hooks::{self, os};
use super::path_removal::reason;
use super::refs::HeadState;
use super::stand::Digest;
use crate::config_value::{self, Choose as _};
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use crate::program_arguments;
use crate::program_lookup::Folders;
use crate::progress::Progress;
use crate::ssh_askpass::{self, Questions};
use crate::{Cancel, Git, NeedsPassphrase, SigningPassphrases, SshPurpose};
use anyhow::Result;
use git2::{Commit, ObjectType, Oid, Repository, Signature, Tree};
use std::ffi::OsString;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

/// Looked in after `PATH`, for a name without a folder.
const MORE_FOLDERS: &[&str] =
    if cfg!(target_os = "macos") { &["/usr/local/bin", "/opt/homebrew/bin", "/opt/local/bin"] } else { &[] };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    OpenPgp,
    X509,
    Ssh,
}

impl Kind {
    fn named(name: &str) -> Option<Kind> {
        match name {
            "openpgp" => Some(Kind::OpenPgp),
            "x509" => Some(Kind::X509),
            "ssh" => Some(Kind::Ssh),
            _ => None,
        }
    }

    fn default_program(self) -> &'static str {
        match self {
            Kind::OpenPgp => "gpg",
            Kind::X509 => "gpgsm",
            Kind::Ssh => "ssh-keygen",
        }
    }

    /// The settings that name its program: the later one of them counts.
    fn program_settings(self) -> &'static [&'static str] {
        match self {
            Kind::OpenPgp => &["gpg.program", "gpg.openpgp.program"],
            Kind::X509 => &["gpg.x509.program"],
            Kind::Ssh => &["gpg.ssh.program"],
        }
    }
}

/// The program did not sign. The text is Git's, with what the program said; the caller adds how its operation ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotSigned {
    pub said: String,
    /// What the person can do, in the application's own words. It comes first, as a paragraph of its own (the status row
    /// shows that one).
    pub advice: Option<String>,
}

impl NotSigned {
    fn text(&self, end: &str) -> String {
        let advice = self.advice.as_ref().map(|advice| format!("{advice}\n\n")).unwrap_or_default();
        format!("{advice}{}\n{end}: failed to write commit object", self.said.trim_end())
    }
}

impl std::fmt::Display for NotSigned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text("error"))
    }
}

impl std::error::Error for NotSigned {}

impl From<String> for NotSigned {
    fn from(said: String) -> NotSigned {
        NotSigned { said, advice: None }
    }
}

fn not_signed(said: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(NotSigned { said: said.into(), advice: None })
}

fn not_signed_but(said: String, advice: Option<&str>) -> anyhow::Error {
    anyhow::Error::new(NotSigned { said, advice: advice.map(str::to_string) })
}

/// What the commit was to be made from is another one now: the text says what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChangedMeanwhile(pub String);

impl std::fmt::Display for ChangedMeanwhile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ChangedMeanwhile {}

/// The error of an operation that ends with Git's `fatal: failed to write commit object` when the commit is not signed.
/// Another error stays what it is.
pub(crate) fn fatal_if_not_signed(error: anyhow::Error) -> anyhow::Error {
    if let Some(ChangedMeanwhile(what)) = error.downcast_ref() {
        return crate::parse::look_again(what);
    }
    match error.downcast_ref::<NotSigned>() {
        Some(not_signed) => git_error(not_signed.text("fatal"), 128),
        None => error,
    }
}

/// How the commits of one operation are signed.
pub(crate) struct Signer {
    kind: Kind,
    /// As the settings name it, for Git's words.
    named: String,
    program: PathBuf,
    /// `user.signingKey`, or the key the operation was asked for with. None: the default of the kind.
    key: Option<String>,
    default_key_command: Option<Vec<String>>,
    /// What `default_key_command` gave.
    default_key: OnceLock<String>,
    place: Place,
    git: Git,
    /// What the person typed to unlock a key lives as long as the operation's signer: asked for once, then gone.
    _passphrases: SigningPassphrases,
}

/// Where and with what the programs run.
struct Place {
    working: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    instance: Vec<(String, String)>,
    /// Set for the programs on top of the environment.
    added: Vec<(OsString, OsString)>,
    /// The author of the commit that is signed now, for the programs' environment ([`NewCommit::author_is_told`]).
    author: Mutex<Vec<(OsString, OsString)>>,
    /// Where the program that is started next asks.
    questions: Mutex<Option<Arc<Questions>>>,
    programs: Folders,
    shell: Option<PathBuf>,
    home: Option<PathBuf>,
    temporary: PathBuf,
}

fn invalid(setting: &str, value: &str) -> anyhow::Error {
    git_error(
        format!(
            "error: invalid value for '{setting}': '{value}'\nfatal: bad config variable '{setting}'; nothing was changed"
        ),
        128,
    )
}

impl Signer {
    /// The signer that `commit.gpgSign` asks for; None when it is off. Nothing was written yet when this refuses.
    pub(crate) fn from_config(git: &Git, repo: &Repository, operation: &str) -> Result<Option<Signer>> {
        let config = repo.config()?;
        match config_value::flag(&config, "commit.gpgSign").unsupported(operation)? {
            Some(true) => Signer::prepare(git, repo, &config, None, operation).map(Some),
            _ => Ok(None),
        }
    }

    /// For the commits of a cherry-pick: `asked` is the `gpg-sign` it was started with (`sequencer/opts`), which counts
    /// whatever `commit.gpgSign` says now. An empty one: the key of the settings.
    pub(crate) fn for_picks(
        git: &Git,
        repo: &Repository,
        asked: Option<&str>,
        operation: &str,
    ) -> Result<Option<Signer>> {
        match asked {
            Some(key) => Signer::prepare(git, repo, &repo.config()?, Some(key), operation).map(Some),
            None => Signer::from_config(git, repo, operation),
        }
    }

    /// `asked`: a key that counts instead of `user.signingKey`.
    fn prepare(
        git: &Git,
        repo: &Repository,
        config: &git2::Config,
        asked: Option<&str>,
        operation: &str,
    ) -> Result<Signer> {
        // Git reads them all when it signs, and stops at the first that says nothing, also when a later one would count
        let all = |names: &[&str]| -> Result<Vec<String>> {
            config_value::any_of(config, names)
                .and_then(|found| found.iter().map(|one| one.text().map(str::to_string)).collect())
                .unsupported(operation)
        };
        let mut kind = Kind::OpenPgp;
        for value in all(&["gpg.format"])? {
            kind = Kind::named(&value).ok_or_else(|| invalid("gpg.format", &value))?;
        }
        for value in all(&["gpg.minTrustLevel"])? {
            let known = ["undefined", "never", "marginal", "fully", "ultimate"];
            if !known.iter().any(|level| level.eq_ignore_ascii_case(&value)) {
                return Err(invalid("gpg.minTrustLevel", &value));
            }
        }
        all(&["gpg.ssh.allowedSignersFile", "gpg.ssh.revocationFile"])?;
        let place = Place::of(git, repo);
        let refused = |setting: &str, why: String| {
            unsupported_error(
                operation.to_string(),
                format!("{setting} cannot be followed ({why}); nothing was changed"),
            )
        };
        let mut named = kind.default_program().to_string();
        for other in [Kind::OpenPgp, Kind::X509, Kind::Ssh] {
            for value in all(other.program_settings())? {
                let path = place.expanded(&value, false).map_err(|why| refused(other.program_settings()[0], why))?;
                if let (true, Some(path)) = (other == kind, path) {
                    named = path;
                }
            }
        }
        let key = match asked.filter(|key| !key.is_empty()) {
            Some(key) => Some(key.to_string()),
            None => all(&["user.signingKey"])?.pop(),
        };
        let command = all(&["gpg.ssh.defaultKeyCommand"])?.pop();
        let mut default_key_command = None;
        if kind == Kind::Ssh {
            match &key {
                Some(key) if key.is_empty() => {
                    return Err(git_error(
                        "error: user.signingKey needs to be set for ssh signing\nfatal: failed to write commit object; \
                         nothing was changed",
                        128,
                    ));
                }
                Some(key) if literal_key(key).is_none() => {
                    place.expanded(key, true).map_err(|why| refused("user.signingKey", why))?;
                }
                Some(_) => {}
                None => {
                    let Some(command) = command else {
                        return Err(git_error(
                            "fatal: either user.signingkey or gpg.ssh.defaultKeyCommand needs to be configured; nothing \
                             was changed",
                            128,
                        ));
                    };
                    default_key_command = Some(crate::command_words::split(&command).map_err(|why| {
                        git_error(
                            format!(
                                "fatal: malformed build-time gpg.ssh.defaultKeyCommand: {}; nothing was changed",
                                why.text()
                            ),
                            128,
                        )
                    })?);
                }
            }
        }
        let program = place.programs.find(&named).ok_or_else(|| {
            let after = if kind == Kind::Ssh { "" } else { "error: gpg failed to sign the data:\n(no gpg output)\n" };
            git_error(
                format!(
                    "error: cannot run {named}: No such file or directory\n{after}fatal: failed to write commit object; \
                     nothing was changed"
                ),
                128,
            )
        })?;
        if place.needs_shell(&program) && place.shell.is_none() {
            return Err(refused(kind.program_settings()[0], "it is a script, and `sh` was not found".to_string()));
        }
        Ok(Signer {
            kind,
            named,
            program,
            key,
            default_key_command,
            default_key: OnceLock::new(),
            place,
            git: git.clone(),
            _passphrases: git.signing_passphrases(),
        })
    }

    /// Whether each commit is signed with the key of its own committer, since no setting names one.
    pub(crate) fn key_is_the_committers(&self) -> bool {
        self.key.is_none() && self.kind != Kind::Ssh
    }

    /// The signature of `data` with LF line ends. `committer`: whose key it is when no setting names one.
    fn sign(&self, data: &[u8], committer: &Signature<'_>, cancel: &Cancel) -> Result<Vec<u8>> {
        cancel.check()?;
        let signature = match self.kind {
            Kind::OpenPgp | Kind::X509 => self.sign_with_gpg(data, committer, cancel)?,
            Kind::Ssh => self.sign_and_ask(data, cancel)?,
        };
        let mut signature = without_cr_before_lf(&signature);
        if !is_whole_signature(&signature) || signature.contains(&0) {
            let said = format!("error: {} gave no whole signature", self.named);
            return Err(not_signed_but(said, Some(what_is_wrong(&signature))));
        }
        // Without its last line end the first line of the message would become a header, and the commit could not be
        // verified. Git makes such a commit; a known difference
        // (`a_signature_without_its_last_line_end_costs_no_line_of_the_message`).
        if !signature.ends_with(b"\n") {
            signature.push(b'\n');
            signature = without_cr_before_lf(&signature);
        }
        Ok(signature)
    }

    /// The signature is what gpg prints. It says on its error output, in a line for programs, that it made one.
    fn sign_with_gpg(&self, data: &[u8], committer: &Signature<'_>, cancel: &Cancel) -> Result<Vec<u8>> {
        let whose: OsString = match &self.key {
            Some(key) => key.into(),
            None => {
                let (name, email) = (committer.name_bytes(), committer.email_bytes());
                argument_of(&[name, b" <", email, b">"].concat())
            }
        };
        let told =
            self.place.run(&self.program, &["--status-fd=2".into(), "-bsau".into(), whose], Some(data), cancel)?;
        Ok(printed_signature(&self.named, told)?)
    }

    /// ssh-keygen works with files: what it reads and what it writes is in one folder that goes when this returns.
    fn sign_with_ssh(&self, data: &[u8], cancel: &Cancel) -> Result<Vec<u8>> {
        let key = match &self.key {
            Some(setting) => SshKey::of(setting),
            None => SshKey::Text(self.key_of_the_command(cancel)?),
        };
        let no_file =
            |error: std::io::Error| not_signed(format!("error: could not create temporary file: {}", reason(&error)));
        let folder = PrivateFolder::new(&self.place.temporary).map_err(no_file)?;
        let text = folder.write(TEXT, data).map_err(no_file)?;
        let mut words: Vec<OsString> = ["-Y", "sign", "-n", "git"].map(OsString::from).into();
        words.extend(match key {
            SshKey::File(typed) => {
                // (a key is never "optional": `:(optional)` before it is a part of its name, as with Git)
                let path = self.place.expanded(&typed, true).map_err(|why| not_signed(format!("error: {why}")))?;
                vec!["-f".into(), path.unwrap_or(typed).into()]
            }
            SshKey::Text(key) => {
                vec!["-f".into(), folder.write(KEY, key.as_bytes()).map_err(no_file)?.into(), "-U".into()]
            }
        });
        words.push(text.into());
        let told = self.place.run(&self.program, &words, None, cancel)?;
        Ok(signed_file(&self.named, told, || std::fs::read(folder.path(SIGNATURE)))?)
    }

    /// Has `data` signed by the ssh program, and asks the person what the program wants to know (a passphrase, a PIN) until
    /// it signs, fails for another reason or the person cancels.
    fn sign_and_ask(&self, data: &[u8], cancel: &Cancel) -> Result<Vec<u8>> {
        let ask = self.git.network().signing_question().filter(|_| !ssh_askpass::person_has_a_helper(&self.git));
        let Some(ask) = ask else { return self.sign_with_ssh(data, cancel) };
        if self.key.is_none() {
            // (now, so that the questions are the signing program's alone; it is remembered)
            self.key_of_the_command(cancel)?;
        }
        let key_file =
            self.key.as_deref().filter(|key| literal_key(key).is_none()).map(|key| {
                self.place.expanded(key, true).ok().flatten().map_or_else(|| PathBuf::from(key), PathBuf::from)
            });
        let mut given: Option<PathBuf> = None;
        loop {
            let Some(questions) = Questions::listen(&self.git, SshPurpose::Sign, "", 0, cancel).map(Arc::new) else {
                return self.sign_with_ssh(data, cancel);
            };
            if let Some(key_file) = &key_file {
                questions.signs_with(key_file.clone());
            }
            *self.place.questions.lock().unwrap() = Some(questions.clone());
            let signed = self.sign_with_ssh(data, cancel);
            *self.place.questions.lock().unwrap() = None;
            questions.close();
            cancel.check()?;
            let Err(failed) = signed else { return signed };
            let question = match (questions.unanswered(), given.take()) {
                (Some(question), _) => question,
                // ssh-keygen asks once: that the answer was wrong is only in its last words
                (None, Some(key_path)) if is_wrong_passphrase(&failed) => {
                    self.git.set_signing_passphrase(&key_path, None);
                    NeedsPassphrase { key_path, rejected: true, purpose: SshPurpose::Sign }.into()
                }
                _ => return Err(failed),
            };
            given = question.downcast_ref::<NeedsPassphrase>().map(|needed| needed.key_path.clone());
            let answered = ask(question, cancel);
            cancel.check()?;
            if !answered {
                return Err(crate::Cancelled.into());
            }
        }
    }

    /// The key that `gpg.ssh.defaultKeyCommand` names. It is asked once for all commits of the signer.
    fn key_of_the_command(&self, cancel: &Cancel) -> Result<String> {
        if let Some(known) = self.default_key.get() {
            return Ok(known.clone());
        }
        let (name, rest) = match self.default_key_command.as_deref() {
            Some([name, rest @ ..]) => (name.as_str(), rest),
            _ => ("", &[][..]),
        };
        let words: Vec<OsString> = rest.iter().map(OsString::from).collect();
        let told = match self.place.programs.find(name) {
            Some(program) => self.place.run(&program, &words, None, cancel)?,
            None => Err(std::io::Error::other("No such file or directory")),
        };
        let key = printed_key(name, told)?;
        Ok(self.default_key.get_or_init(|| key).clone())
    }
}

/// OpenSSH's words, which are not translated.
const WRONG_PASSPHRASE: &str = "incorrect passphrase supplied";

const LOAD_THE_KEY: &str = "Your SSH key has a passphrase and nothing could ask for it. Load the key into your SSH agent \
                            (ssh-add) and try again.";

fn is_wrong_passphrase(error: &anyhow::Error) -> bool {
    error.downcast_ref::<NotSigned>().is_some_and(|failed| failed.said.contains(WRONG_PASSPHRASE))
}

/// The names in the folder for ssh-keygen. It puts the signature beside the text, under its name with `.sig`.
const TEXT: &str = "commit";
const SIGNATURE: &str = "commit.sig";
const KEY: &str = "key.pub";

/// Bytes of a commit as an argument or a variable.
fn argument_of(bytes: &[u8]) -> OsString {
    crate::paths::from_bytes(bytes).unwrap_or_default().into_os_string()
}

/// What ssh-keygen is to sign with.
enum SshKey {
    /// Where the key is, as the setting says it.
    File(String),
    /// A public key; the private one is in the person's agent.
    Text(String),
}

impl SshKey {
    fn of(setting: &str) -> SshKey {
        match literal_key(setting) {
            Some(key) => SshKey::Text(key.to_string()),
            None => SshKey::File(setting.to_string()),
        }
    }
}

// What became of a program, judged from what it told: one function for each kind. They start nothing.

/// Starts the script `program` through `shell`, which leaves it to the script's first line who runs it: `exec` starts the
/// interpreter named there, where `sh <script>` would read a script for Python or Perl as its own. With slashes, so that
/// `dirname "$0"` in the script finds its folder.
fn by_its_first_line(shell: &Path, program: &Path) -> std::io::Result<Command> {
    let mut command = Command::new(shell);
    let words = ["-c".into(), r#"exec "$0" "$@""#.into(), hooks::with_slashes(program)];
    program_arguments::add(&mut command, words)?;
    Ok(command)
}

/// Git's words for a program that did not start.
fn no_start(name: &str, error: &std::io::Error) -> String {
    format!("error: cannot run {name}: {}\n", reason(error))
}

/// gpg's and gpgsm's signature.
fn printed_signature(name: &str, told: std::io::Result<Ran>) -> std::result::Result<Vec<u8>, NotSigned> {
    const NO_OUTPUT: &str = "(no gpg output)";
    let (before, errors, asked_in_vain) = match told {
        Ok(ran) => {
            let made = |line: &[u8]| line.starts_with(b"[GNUPG:] SIG_CREATED ");
            if ran.success && ran.stderr.split(|byte| *byte == b'\n').any(made) {
                return Ok(ran.stdout);
            }
            (died(name, &ran), shown(&ran.stderr), could_not_ask(&ran.stderr))
        }
        Err(error) => (no_start(name, &error), String::new(), false),
    };
    let errors = if errors.is_empty() { NO_OUTPUT } else { &errors };
    Err(NotSigned {
        said: format!("{before}error: gpg failed to sign the data:\n{errors}"),
        advice: asked_in_vain.then(|| NO_WINDOW_TO_ASK.to_string()),
    })
}

/// ssh-keygen's signature: `file` reads it, once the program has ended well.
fn signed_file(
    name: &str,
    told: std::io::Result<Ran>,
    file: impl FnOnce() -> std::io::Result<Vec<u8>>,
) -> std::result::Result<Vec<u8>, NotSigned> {
    let ran = told.map_err(|error| no_start(name, &error))?;
    if ran.success {
        // (without the file's name: it was a temporary one)
        return file()
            .map_err(|error| format!("error: failed reading ssh signing data buffer: {}", reason(&error)).into());
    }
    let errors = shown(&ran.stderr);
    let too_old = if errors.contains("usage:") {
        "error: ssh-keygen -Y sign is needed for ssh signing (available in openssh version 8.2p1+)\n"
    } else {
        ""
    };
    let mut refused = NotSigned::from(format!("{}{too_old}error: {errors}", died(name, &ran)));
    if refused.said.contains(WRONG_PASSPHRASE) {
        refused.advice = Some(LOAD_THE_KEY.to_string());
    }
    Err(refused)
}

/// The key in the first line that `gpg.ssh.defaultKeyCommand` printed. What it printed is in no error: it may hold more than
/// a key.
fn printed_key(name: &str, told: std::io::Result<Ran>) -> std::result::Result<String, NotSigned> {
    let why = match told {
        Err(error) => format!("{}warning: gpg.ssh.defaultKeyCommand failed:\n", no_start(name, &error)),
        Ok(ran) => {
            let line = ran.stdout.split(|byte| *byte == b'\n').next().and_then(|line| std::str::from_utf8(line).ok());
            match line.and_then(literal_key) {
                Some(key) if ran.success => return Ok(key.to_string()),
                _ => {
                    let what = if ran.success { "succeeded but returned no keys" } else { "failed" };
                    let errors = shown(&ran.stderr);
                    format!("{}warning: gpg.ssh.defaultKeyCommand {what}: {errors}\n", died(name, &ran))
                }
            }
        }
    };
    Err(format!("{why}error: user.signingKey needs to be set for ssh signing").into())
}

/// The variables Git gives a program for the author of `commit`, from its author line: the name, the address, and the time
/// as `@<seconds> <zone>`.
fn author_variables(commit: &[u8]) -> Vec<(OsString, OsString)> {
    let line = commit.split(|byte| *byte == b'\n').find_map(|line| line.strip_prefix(b"author "));
    let place = |of: u8| line.and_then(|line| line.iter().rposition(|byte| *byte == of));
    let (Some(line), Some(open), Some(close)) = (line, place(b'<'), place(b'>')) else { return Vec::new() };
    let date = [b"@", line[close + 1..].trim_ascii()].concat();
    [
        ("GIT_AUTHOR_NAME", line[..open].trim_ascii()),
        ("GIT_AUTHOR_EMAIL", &line[open + 1..close]),
        ("GIT_AUTHOR_DATE", &date),
    ]
    .map(|(name, value)| (name.into(), argument_of(value)))
    .into()
}

/// Git's line for a program that a signal ended.
fn died(name: &str, ran: &Ran) -> String {
    ran.died.map(|signal| format!("error: {name} died of signal {signal}\n")).unwrap_or_default()
}

/// What a program said on its error output, for a person.
fn shown(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim_end().to_string()
}

/// The key itself, where the setting holds one instead of the name of a file: what follows `key::`, or a public key as
/// `ssh-keygen` writes it, from its `ssh-` on.
fn literal_key(text: &str) -> Option<&str> {
    match text.split_once("::") {
        Some(("key", key)) => Some(key),
        _ => text.starts_with("ssh-").then_some(text),
    }
}

fn without_cr_before_lf(bytes: &[u8]) -> Vec<u8> {
    let kept = |at: &usize| !(bytes[*at] == b'\r' && bytes.get(at + 1) == Some(&b'\n'));
    (0..bytes.len()).filter(kept).map(|at| bytes[at]).collect()
}

/// The commit as it is stored: `signature` is a header of its own behind the others. A header goes on in the next line when
/// that begins with a space, so every line of the signature gets one.
fn with_signature(commit: &[u8], signature: &[u8], ids: Format) -> Vec<u8> {
    let name: &[u8] = match ids {
        Format::Sha1 => b"gpgsig",
        Format::Sha256 => b"gpgsig-sha256",
    };
    let end = commit.windows(2).position(|pair| pair == b"\n\n").map_or(commit.len(), |at| at + 1);
    let mut signed = commit[..end].to_vec();
    signed.extend_from_slice(name);
    for line in signature.split_inclusive(|byte| *byte == b'\n') {
        signed.push(b' ');
        signed.extend_from_slice(line);
    }
    signed.extend_from_slice(&commit[end..]);
    signed
}

/// A folder only this person can read, removed with what is in it on every way out. What a killed process leaves holds
/// the text of one commit, its signature and a public key, under a name nobody uses again. (A private key is never written.)
struct PrivateFolder(PathBuf);

impl PrivateFolder {
    fn new(parent: &Path) -> std::io::Result<PrivateFolder> {
        // (the keys of a `RandomState` are the system's random numbers: nobody can have made a folder of that name before)
        let random = || RandomState::new().build_hasher().finish();
        let path = parent.join(format!(".sgd_signing_{:016x}{:016x}", random(), random()));
        #[allow(unused_mut)]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // (fails when anything has that name)
        builder.create(&path)?;
        Ok(PrivateFolder(path))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
        let path = self.path(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        crate::written::finish(options.open(&path)?, bytes, &path)?;
        Ok(path)
    }
}

impl Drop for PrivateFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Ran {
    success: bool,
    /// The signal that ended it, for Git's words (Git is silent about three of them).
    died: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Place {
    fn of(git: &Git, repo: &Repository) -> Place {
        let working = repo.workdir().unwrap_or_else(|| repo.path()).to_path_buf();
        let home = crate::config_context::home_directory(&|name| git.variable(name));
        let roots = crate::config_context::git_for_windows_roots_in(&|name| git.variable(name));
        let mut added = Vec::new();
        let mut before = Vec::new();
        if cfg!(windows) {
            // what Git for Windows puts before PATH: its own gpg and ssh-keygen come first
            for root in &roots {
                for inside in ["ucrt64", "mingw64", "clangarm64", "mingw32", "usr"] {
                    let folder = root.join(inside).join("bin");
                    if folder.is_dir() {
                        before.push(folder);
                    }
                }
            }
            before.extend(home.iter().map(|home| home.join("bin")));
        }
        let programs = Folders::of(git, Some(&working), before, MORE_FOLDERS.iter().map(PathBuf::from));
        if cfg!(any(windows, target_os = "macos"))
            && let Ok(path) = std::env::join_paths(programs.list())
        {
            added.push(("PATH".into(), path));
        }
        if cfg!(windows) {
            if let (None, Some(home)) = (git.variable_os("HOME"), &home) {
                added.push(("HOME".into(), home.clone().into()));
            }
            if git.variable_os("MSYS").is_none() {
                added.push(("MSYS".into(), "disable_pcon".into()));
            }
        }
        let temporary = git.variable_os("TMPDIR").filter(|folder| !folder.is_empty()).map(PathBuf::from);
        Place {
            git_dir: repo.path().to_path_buf(),
            common_dir: repo.commondir().to_path_buf(),
            instance: git.instance_variables().to_vec(),
            added,
            author: Mutex::default(),
            questions: Mutex::default(),
            programs,
            shell: hooks::find_shell(&roots),
            home,
            temporary: working.join(temporary.unwrap_or_else(std::env::temp_dir)),
            working,
        }
    }

    /// A path of a setting (`interpolate_path`). None: it is optional and not there. `real`: links in the home folder
    /// are followed.
    fn expanded(&self, value: &str, real: bool) -> std::result::Result<Option<String>, String> {
        // (`user.signingKey` is no path setting: it has no such prefix)
        let (value, optional) = match value.strip_prefix(":(optional)") {
            Some(rest) if !real => (rest, true),
            _ => (value, false),
        };
        if value.starts_with("%(prefix)/") {
            return Err(format!("{value} is in the folder of a Git installation"));
        }
        let path = match value.strip_prefix('~') {
            None => value.to_string(),
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                let home = self.home.as_ref().ok_or("it is in the home folder, and HOME is not set")?;
                let home = if real { super::resolved_folder(home) } else { home.clone() };
                let home = hooks::with_slashes(&home).into_string().map_err(|_| "the home folder is not UTF-8 text")?;
                home + rest
            }
            Some(_) => return Err(format!("{value} is in another user's folder")),
        };
        if optional && std::fs::symlink_metadata(self.working.join(&path)).is_err() {
            return Ok(None);
        }
        Ok(Some(path))
    }

    /// Windows starts no script by itself: one that names its interpreter in its first line goes through `sh`.
    fn needs_shell(&self, program: &Path) -> bool {
        let mut start = [0; 2];
        cfg!(windows)
            && std::fs::File::open(program).is_ok_and(|mut file| file.read_exact(&mut start).is_ok())
            && start == *b"#!"
    }

    fn command(&self, program: &Path, arguments: &[OsString]) -> std::io::Result<Command> {
        let mut command = match &self.shell {
            Some(shell) if self.needs_shell(program) => by_its_first_line(shell, program)?,
            _ => Command::new(program),
        };
        program_arguments::add(&mut command, arguments)?;
        command.current_dir(&self.working);
        hooks::repository_environment(&mut command, &self.instance, &self.working, &self.git_dir, &self.common_dir);
        command.envs(self.added.iter().cloned()).envs(self.author.lock().unwrap().iter().cloned());
        Ok(command)
    }

    /// Runs one of the programs. The inner error: it did not start. (A script without `#!` is run by `sh`: the system's own
    /// `execvp` does that, in the same process, for a file whose format it does not know and for no other reason.)
    fn run(
        &self,
        program: &Path,
        arguments: &[OsString],
        stdin: Option<&[u8]>,
        cancel: &Cancel,
    ) -> Result<std::io::Result<Ran>> {
        let questions = self.questions.lock().unwrap().clone();
        let mut command = match self.command(program, arguments) {
            Ok(command) => command,
            Err(why) => return Ok(Err(why)),
        };
        if let Some(questions) = &questions {
            command.envs(questions.variables());
        }
        run_in_session(command, stdin, questions.as_deref(), cancel)
    }
}

fn signal_of(status: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(status);
    #[cfg(not(unix))]
    let signal = {
        let _ = status;
        None
    };
    // (SIGINT, SIGQUIT, SIGPIPE)
    signal.filter(|signal| ![2, 3, 13].contains(signal))
}

/// Whether gpg's status lines say that its agent could not ask for the passphrase: there is no pinentry, or only one
/// that needs a terminal (GPG_ERR_NO_PIN_ENTRY, GPG_ERR_ENOTTY; the lower 16 bits of the error).
fn could_not_ask(status: &[u8]) -> bool {
    status.split(|byte| *byte == b'\n').any(|line| {
        let code = line.strip_prefix(b"[GNUPG:] FAILURE sign ").and_then(|code| std::str::from_utf8(code).ok());
        code.and_then(|code| code.trim().parse::<u32>().ok()).is_some_and(|code| [85, 32870].contains(&(code & 0xffff)))
    })
}

const NO_WINDOW_TO_ASK: &str = "gpg needs the passphrase of your key and has no window to ask for it. Install a pinentry \
                                program with a window (pinentry-gnome3 or pinentry-qt, on macOS pinentry-mac), or unlock \
                                the key in a terminal first, and try again.";

/// Why `text`, which is no whole signature, is none.
fn what_is_wrong(text: &[u8]) -> &'static str {
    let has = |part: &[u8]| text.windows(part.len()).any(|found| found == part);
    if text.trim_ascii().is_empty() {
        "Your signing program reported no error but gave no signature, so no commit was made."
    } else if has(b"-----BEGIN ") && has(b"-----END ") {
        "Your signing program printed other text together with the signature. Nobody could verify such a commit, so no \
         commit was made. If the program is a script of yours, let it print that text to its error output."
    } else {
        "What your signing program gave is not a whole signature, so no commit was made."
    }
}

/// Whether `text` is one whole signature and nothing else: the line that begins a kind which `git verify-commit` can check,
/// and at the end the line that closes the same kind.
fn is_whole_signature(text: &[u8]) -> bool {
    let kinds: [&[u8]; 4] = [b"PGP SIGNATURE", b"PGP MESSAGE", b"SIGNED MESSAGE", b"SSH SIGNATURE"];
    let line = |start: &[u8], kind: &[u8]| [start, kind, b"-----"].concat();
    kinds.iter().any(|kind| {
        text.starts_with(&[&line(b"-----BEGIN ", kind)[..], b"\n"].concat())
            && text.trim_ascii_end().ends_with(&[&b"\n"[..], &line(b"-----END ", kind)].concat())
    })
}

/// The programs that run now. One that waits for a person would outlive an application that is closed meanwhile, and ask
/// for a commit that nobody makes any more: it goes with the application.
static WAITED_FOR: Mutex<Vec<(u32, hooks::Tree)>> = Mutex::new(Vec::new());

struct WaitedFor(u32);

impl WaitedFor {
    fn add(tree: &hooks::Tree, id: u32) -> WaitedFor {
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn atexit(callback: extern "C" fn()) -> i32;
            }
            extern "C" fn end_all() {
                // (nothing here may wait: another thread can hold the lock for ever by now)
                let Ok(all) = WAITED_FOR.try_lock() else { return };
                all.iter().for_each(|(id, tree)| hooks::kill_it(tree, *id));
            }
            static REGISTERED: std::sync::Once = std::sync::Once::new();
            // SAFETY: the callback waits for nothing and does not unwind.
            REGISTERED.call_once(|| unsafe {
                atexit(end_all);
            });
        }
        WAITED_FOR.lock().unwrap().push((id, tree.clone()));
        WaitedFor(id)
    }
}

impl Drop for WaitedFor {
    fn drop(&mut self) {
        WAITED_FOR.lock().unwrap().retain(|(id, _)| *id != self.0);
    }
}

/// Runs a program that may ask a person something. On Unix it gets a session of its own: in a group of its own, a program
/// that asks on the terminal the application was started from is stopped by the system and never ends. A Cancel ends the
/// whole tree, and so does one of `questions` that has no answer yet. (gpg's agent has a session of its own and is not
/// ours.)
fn run_in_session(
    mut command: Command,
    stdin: Option<&[u8]>,
    questions: Option<&Questions>,
    cancel: &Cancel,
) -> Result<std::io::Result<Ran>> {
    os::prepare_session(&mut command);
    command
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Ok(Err(error)),
    };
    let tree = hooks::adopt_as(&child, hooks::Kind::Signer);
    let id = child.id();
    let waited_for = WaitedFor::add(&tree, id);
    // None: it runs. Some(true): it was ended by us. Some(false): it has ended, and its id may be another's.
    let ended = Arc::new(Mutex::new(None));
    let end = {
        let (tree, ended) = (tree.clone(), ended.clone());
        move || {
            let mut ended = ended.lock().unwrap();
            if ended.is_none() {
                *ended = Some(true);
                hooks::kill_it(&tree, id);
            }
        }
    };
    if let Some(questions) = questions {
        questions.end_with(end.clone());
    }
    let registration = cancel.on_cancel(end);
    let (sender, outputs) = mpsc::channel::<(bool, Vec<u8>)>();
    let read = |is_error: bool, mut pipe: Box<dyn Read + Send>| {
        let sender = sender.clone();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            let _ = sender.send((is_error, bytes));
        });
    };
    read(false, Box::new(child.stdout.take().expect("piped")));
    read(true, Box::new(child.stderr.take().expect("piped")));
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let data = data.to_vec();
        // (a program that ends without reading it all is judged by its exit code)
        std::thread::spawn(move || drop(pipe.write_all(&data)));
    }
    let status = child.wait();
    ended.lock().unwrap().get_or_insert(false);
    drop(waited_for);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut left = 2;
    // to the end of both, as Git waits: a part of a signature is none
    while left > 0 {
        match outputs.recv_timeout(Duration::from_millis(200)) {
            Ok((is_error, bytes)) => {
                *(if is_error { &mut stderr } else { &mut stdout }) = bytes;
                left -= 1;
            }
            Err(_) if cancel.is_cancelled() => break,
            Err(_) => {}
        }
    }
    drop(registration);
    os::release(&tree);
    cancel.check()?;
    Ok(status.map(|status| Ran { success: status.success(), died: signal_of(&status), stdout, stderr }))
}

/// What a commit is made from: looked at before the program runs and again after it, since a person may have worked on
/// in the meantime.
#[derive(PartialEq, Eq)]
struct Watched {
    head: HeadState,
    index: Oid,
    merge: Option<Vec<u8>>,
    pick: Option<Vec<u8>>,
}

impl Watched {
    fn look(repo: &Repository) -> Result<Watched> {
        let ids = super::format_of(repo)?;
        // (opened anew: the repository's own is not read again by itself)
        let index = ids.open_index(&repo.path().join("index")).map_err(|e| super::fatal(&e))?;
        let mut digest = Digest::new(ids);
        digest.add_entries(&index).and_then(|()| digest.end()).map_err(|e| super::fatal(&e)).and_then(|index| {
            let state = |pseudo| match crate::ref_store::pseudo_bytes(repo.path(), pseudo) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => {
                    Err(git_error(format!("fatal: the state of the repository cannot be read: {error}"), 128))
                }
            };
            let merge = match std::fs::read(repo.path().join("MERGE_HEAD")) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(git_error(format!("fatal: could not read MERGE_HEAD: {error}"), 128)),
            };
            Ok(Watched {
                head: HeadState::read(repo)?,
                index,
                merge,
                pick: state(crate::ref_store::Pseudo::CherryPickHead)?,
            })
        })
    }

    /// An error that says what is different now.
    fn same_as(&self, now: &Watched) -> Result<()> {
        let what = if self.head != now.head {
            "The branch or HEAD has moved"
        } else if self.merge != now.merge {
            "The merge in progress has changed"
        } else if self.pick != now.pick {
            "The cherry-pick in progress has changed"
        } else if self.index != now.index {
            "The staged files have changed"
        } else {
            return Ok(());
        };
        Err(anyhow::Error::new(ChangedMeanwhile(format!("{what} while your signing program was waiting."))))
    }
}

/// The content of a new commit.
pub(crate) struct NewCommit<'a> {
    pub author: &'a Signature<'a>,
    /// The signing program finds the author in its environment. Git's `commit` tells it, for whatever commit it makes; a
    /// merge, a cherry-pick or a rebase that goes through by itself does not.
    pub author_is_told: bool,
    pub committer: &'a Signature<'a>,
    pub message: &'a str,
    pub tree: &'a Tree<'a>,
    pub parents: &'a [&'a Commit<'a>],
}

/// How the program is waited for.
#[derive(Clone, Copy)]
pub(crate) struct Waiting<'a> {
    pub progress: Option<&'a dyn Fn(Progress)>,
    /// The operation can still be cancelled when the program has ended.
    pub cancellable_after: bool,
    pub cancel: &'a Cancel,
}

/// Writes a commit object, signed when there is a signer. No reference is moved. [`NotSigned`] when the program fails: the
/// object is not there then. `from_index`: the commit is made of what is staged, and is not made when that, HEAD, or the
/// merge or cherry-pick in progress is another one after the program has run.
pub(crate) fn create_commit(
    repo: &Repository,
    signer: Option<&Signer>,
    new: &NewCommit<'_>,
    from_index: bool,
    waiting: Waiting<'_>,
) -> Result<Oid> {
    let Waiting { progress, cancellable_after, cancel } = waiting;
    let NewCommit { author, author_is_told, committer, message, tree, parents } = *new;
    // The person is waited for before the batch begins: a Cancel there leaves none open.
    let stored = |write: &dyn Fn() -> std::result::Result<Oid, git2::Error>| -> Result<Oid> {
        let batch = super::flush::batch(repo);
        let id = write().map_err(|e| super::fatal(&e))?;
        batch.finish()?;
        Ok(id)
    };
    let Some(signer) = signer else {
        return stored(&|| repo.commit(None, author, committer, message, tree, parents));
    };
    let buffer = repo.commit_create_buffer(author, committer, message, tree, parents).map_err(|e| super::fatal(&e))?;
    let before = from_index.then(|| Watched::look(repo)).transpose()?;
    if let Some(progress) = progress {
        progress(Progress::phase(Progress::SIGNING, true));
    }
    *signer.place.author.lock().unwrap() = if author_is_told { author_variables(&buffer) } else { Vec::new() };
    let signature = signer.sign(&buffer, committer, cancel);
    if let Some(progress) = progress {
        progress(Progress::phase(Progress::FINISHING, cancellable_after));
    }
    let signature = signature?;
    cancel.check()?;
    if let Some(before) = before {
        before.same_as(&Watched::look(repo)?)?;
    }
    let signed = with_signature(&buffer, &signature, super::format_of(repo)?);
    stored(&|| repo.odb().and_then(|objects| objects.write(ObjectType::Commit, &signed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_becomes_the_last_header() {
        let commit = b"tree 1\ncommitter c\n\nsubject\n\nbody\n";
        let signature = without_cr_before_lf(b"BEGIN\r\n\r\nx\ry\r\nEND\r\n");
        assert_eq!(signature, b"BEGIN\n\nx\ry\nEND\n");
        let text = |ids| String::from_utf8(with_signature(commit, &signature, ids)).unwrap();
        assert_eq!(text(Format::Sha1), "tree 1\ncommitter c\ngpgsig BEGIN\n \n x\ry\n END\n\nsubject\n\nbody\n");
        assert!(text(Format::Sha256).contains("\ngpgsig-sha256 BEGIN\n \n"));
        // a commit without a message ends with its header
        assert_eq!(with_signature(b"tree 1\n\n", b"S\n", Format::Sha1), b"tree 1\ngpgsig S\n\n");
    }

    #[test]
    fn a_missing_window_is_told_from_a_person_who_cancels() {
        let failed = |code: &str| could_not_ask(format!("gpg: x\n[GNUPG:] FAILURE sign {code}\ngpg: y\n").as_bytes());
        assert!(failed("67108949") && failed("83918950"));
        assert!(!failed("83886179") && !failed("") && !could_not_ask(b""));
    }

    #[test]
    fn a_part_of_a_signature_is_none() {
        let whole = "-----BEGIN PGP SIGNATURE-----\n\nabc\n-----END PGP SIGNATURE-----\n";
        assert!(is_whole_signature(whole.as_bytes()));
        for length in 0..whole.len() - 1 {
            assert!(!is_whole_signature(&whole.as_bytes()[..length]), "{length}");
        }
        assert!(!is_whole_signature(whole.replace("END PGP", "END SSH").as_bytes()));
    }

    /// A script for Perl (which Git for Windows brings along), in a folder whose name has a blank.
    #[test]
    fn a_script_is_run_by_the_interpreter_it_names() {
        let shell =
            hooks::find_shell(&crate::config_context::git_for_windows_roots_in(&|name| std::env::var(name).ok()));
        let folder = PrivateFolder::new(&std::env::temp_dir()).unwrap();
        std::fs::create_dir(folder.path("a b")).unwrap();
        let script =
            folder.write("a b/signer", b"#!/usr/bin/env perl\nprint join('|', $0, @ARGV), qq(\\n);\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let mut command = by_its_first_line(&shell.expect("sh"), &script).unwrap();
        program_arguments::add(&mut command, ["-Y", "two words", "$HOME;'"]).unwrap();
        let words: Vec<OsString> = command.get_args().map(OsString::from).collect();
        let shown = hooks::with_slashes(&script).into_string().unwrap();
        // (on Windows as they stand in the line)
        let last = if cfg!(windows) { format!("\"{shown}\"") } else { shown };
        assert_eq!(words[2], OsString::from(&last), "{words:?}");
        assert!(!cfg!(windows) || !last.contains('\\'), "{words:?}");
        let ran = command.output().unwrap();
        let printed = String::from_utf8_lossy(&ran.stdout).trim_end().to_string();
        assert!(printed.ends_with("/a b/signer|-Y|two words|$HOME;'"), "{printed}, {ran:?}");
    }

    #[test]
    fn a_literal_key_is_told_from_a_file() {
        assert_eq!(literal_key("key::ecdsa-sha2 AAAA"), Some("ecdsa-sha2 AAAA"));
        assert_eq!(literal_key("ssh-ed25519 AAAA"), Some("ssh-ed25519 AAAA"));
        assert_eq!(literal_key("~/.ssh/ssh-key"), None);
    }
}
