//! The person's own ssh program as the transport, for what libssh2 (network_ssh.rs) cannot do: `GIT_SSH_COMMAND`,
//! `core.sshCommand` and `GIT_SSH` name a program, and some settings of ssh_config (`ProxyJump`, `ProxyCommand`,
//! `Match exec`, ...) are read by OpenSSH only. Every other connection stays with libssh2.
//!
//! libgit2 keeps the protocol; the program's pipes are the connection, as with Git (artifacts/nogit/design/ssh-behaviour.md; what
//! an address becomes is in network_ssh_address.rs). libgit2 finds this transport through an address of a scheme of its own that
//! names the connection (`sgd-ssh-program://<number>/`): nothing in libgit2 changes, and two operations at once have
//! nothing in common.
//!
//! Two differences from Git. libgit2 speaks protocol 0, so the command line is the one Git has with `protocol.version=0`
//! (no `-o SendEnv=GIT_PROTOCOL`). And a password in the address is refused: Git puts it on the command line, where every
//! user of the machine can read it.

use crate::Git;
use crate::cancel::Cancel;
use crate::config_value::{self, Choose};
use crate::native_write::hooks::{self, Tree};
use crate::network_error::{SshPurpose, TimedOut};
use crate::network_ssh_address::{Address, needs_a_shell, options, remote_command};
use crate::network_ssh_choice::{Choice, Start, Variant, for_the_shell};
use crate::process::git_error;
use crate::program_lookup::{Folders, names_a_folder};
use crate::ssh_askpass::Questions;
use anyhow::Result;
use git2::Config;
use git2::transport::{Service, SmartSubtransport, Transport};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once, OnceLock, Weak};
use std::time::{Duration, Instant};

const SCHEME: &str = "sgd-ssh-program";
/// How often a wait looks at the operation's `Cancel` (killing the program ends most waits sooner).
const SLICE: Duration = Duration::from_millis(50);
/// How long a program may take to end once its input is closed.
const GRACE: Duration = Duration::from_secs(3);
/// What is kept of the program's error output: the last part.
const MOST_WORDS: usize = 64 * 1024;
/// How long a program may take to say whether it knows `-G`.
const LONGEST_QUESTION: Duration = Duration::from_secs(10);
/// How long `ssh -G` may take at the end, and the most it may say.
const LONGEST_CHECK: Duration = Duration::from_secs(2);
const MOST_SETTINGS: usize = 1 << 20;
/// What waits between the program and libgit2, for each direction.
const MOST_WAITING: usize = 1024 * 1024;

// ------------------------------------------------------------------------------------------------- which program

/// The program that a setting names, in Git's order. (An empty value counts as none, as it always has here.)
pub(crate) fn named(git: &Git, config: &Config) -> Result<Option<(String, bool)>> {
    let filled = |value: Option<String>| value.filter(|text| !text.trim().is_empty());
    if let Some(command) = filled(config_value::variable(git, "GIT_SSH_COMMAND").refused()?) {
        return Ok(Some((command, true)));
    }
    if let Some(command) = filled(config_value::text(config, "core.sshCommand").refused()?) {
        may_start_what_the_settings_name()?;
        return Ok(Some((command, true)));
    }
    Ok(filled(config_value::variable(git, "GIT_SSH").refused()?).map(|program| (program, false)))
}

/// Whether a program named by `core.sshCommand` may be started. The setting can be the repository's own. It is followed as
/// Git follows it, and as the repository's hooks are: the operation has just opened this repository (a submodule: its own),
/// and libgit2 opens none that belongs to somebody else and is not in `safe.directory`. A question to the person would
/// belong here.
fn may_start_what_the_settings_name() -> Result<()> {
    Ok(())
}

pub(crate) fn is_installed(git: &Git) -> bool {
    find(git, "ssh", None).is_some()
}

/// A program in the folders of `PATH` (this `Git` value's), on Windows then where the system and Git for Windows keep it.
/// `working` is the folder it will start in.
pub(crate) fn find(git: &Git, program: &str, working: Option<&Path>) -> Option<PathBuf> {
    let mut more = Vec::new();
    if cfg!(windows) {
        more.extend(git.variable_os("SystemRoot").map(|root| PathBuf::from(root).join("System32").join("OpenSSH")));
        let roots = crate::config_context::git_for_windows_roots_in(&|name| git.variable(name));
        more.extend(roots.into_iter().map(|root| root.join("usr").join("bin")));
    }
    Folders::of(git, working, [], more).find(program)
}

// ------------------------------------------------------------------------------------------------- the command line

const ENDED_TOO_EARLY: &str = "The SSH connection ended too early. Check the remote's address, and that the server lets \
                               your key or account use this repository.";

/// How OpenSSH and plink say that they needed an answer, or were not let in without one.
const WORDS_AFTER_NO_ANSWER: [&str; 4] =
    ["Permission denied", "Host key verification failed", "in batch mode", "No supported authentication methods"];

const NO_QUESTIONS: &str = "\n\nThe app cannot pass on questions of your SSH program (a password, a passphrase, an unknown \
                            server).";
/// (Not where the app itself has no helper that starts: a newer program would not change that.)
const A_NEWER_ONE_CAN: &str = " It can with OpenSSH 8.5 or newer.";
const WITHOUT_QUESTIONS: &str = " Load the key into your SSH agent, or connect to the server once in a terminal, and try \
                                 again.";

/// For a program of the kind `simple`: nothing is known of its options.
const MAY_HAVE_ASKED: &str = "\n\nThe app takes your SSH program for a simple one (ssh.variant, GIT_SSH_VARIANT, or its answer \
                              to -G) and cannot keep it from asking. If OpenSSH is behind it, it may have sent the server \
                              empty passwords: set ssh.variant to ssh.";

/// What a connection starts, and what became of it. libgit2 asks for it by its number.
pub(crate) struct Program {
    number: u64,
    choice: Choice,
    address: Address,
    folder: Mutex<Option<PathBuf>>,
    git: Git,
    cancel: Cancel,
    host: String,
    port: u16,
    limit: Duration,
    /// The process of the connection that is open, or was the last one.
    process: Mutex<Option<Arc<Process>>>,
    /// Why there is no connection, when it is not for the program's words to say.
    failure: Mutex<Option<anyhow::Error>>,
    /// An end with an error that counts, of any of its connections.
    bad_end: Arc<Mutex<Option<ExitStatus>>>,
    /// The ear for the program's questions, while it runs.
    questions: Mutex<Option<Arc<Questions>>>,
    /// The program was told not to ask.
    was_kept_quiet: AtomicBool,
    /// The app named no helper for the questions, or it does not start.
    has_no_helper: AtomicBool,
    /// Questions go to the app's helper, also where the person has one ([`Program::asks_through_the_app`]).
    has_the_apps_helper: AtomicBool,
    did_not_start: AtomicBool,
    /// It cannot be told that: nothing is known of its options.
    is_simple: AtomicBool,
}

/// What a command on the server printed ([`Program::ask`]).
pub(crate) enum Said {
    /// It ended well.
    Answer(Vec<u8>),
    /// It ended with an error; `words` is what it and the program said of it.
    Ended {
        code: Option<i32>,
        text: Vec<u8>,
        words: String,
    },
    TooMuch,
    Silent,
    /// The program itself did not start.
    NotStarted(anyhow::Error),
}

/// Those that are being asked whether they are a master.
static ASKED: Mutex<Vec<Arc<Process>>> = Mutex::new(Vec::new());
static OPEN: Mutex<Option<HashMap<u64, Weak<Program>>>> = Mutex::new(None);

impl Program {
    /// `host` and `port` are for messages.
    pub(crate) fn new(git: &Git, choice: Choice, url: &str, host: &str, cancel: &Cancel) -> Result<Arc<Program>> {
        static REGISTERED: Once = Once::new();
        // SAFETY: libgit2's list of transports is not locked. Every connection of the engine begins in `Link::new`, which
        // registers this one before libgit2 looks for a transport.
        REGISTERED.call_once(|| unsafe {
            let made = git2::transport::register(SCHEME, |remote| {
                let program = remote.url().ok().and_then(of_address);
                let program = program.ok_or_else(|| git2::Error::from_str("the connection is no longer wanted"))?;
                Transport::smart(remote, false, Subtransport(program))
            });
            made.expect("a transport of its own scheme can be registered");
        });
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let address = Address::read(url)?.for_a_program()?;
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let program = Arc::new(Program {
            number,
            choice,
            folder: Mutex::new(None),
            git: git.clone(),
            cancel: cancel.clone(),
            host: host.to_string(),
            port: address.port.as_ref().and_then(|port| port.parse().ok()).unwrap_or(22),
            address,
            limit: git.network_read_timeout(),
            process: Mutex::new(None),
            failure: Mutex::new(None),
            bad_end: Arc::default(),
            questions: Mutex::new(None),
            was_kept_quiet: AtomicBool::new(false),
            has_no_helper: AtomicBool::new(false),
            has_the_apps_helper: AtomicBool::new(false),
            did_not_start: AtomicBool::new(false),
            is_simple: AtomicBool::new(false),
        });
        end_with_the_app();
        OPEN.lock().unwrap().get_or_insert_default().insert(number, Arc::downgrade(&program));
        Ok(program)
    }

    /// How the program ended a connection that did all it was asked to: Git counts an error there too, for a fetch only
    /// when it asked for objects.
    pub(crate) fn ended_badly(&self) -> Option<String> {
        let process = self.process.lock().unwrap().clone()?;
        process.finish();
        let status = *self.bad_end.lock().unwrap();
        let status = status?;
        let how = match status.code() {
            Some(code) => format!("with exit code {code}"),
            None => format!("early ({status})"),
        };
        Some(format!("{}error: the SSH program ended {how}", process.said()))
    }

    /// The address libgit2 connects to.
    pub(crate) fn connect_url(&self) -> String {
        format!("{SCHEME}://{}/", self.number)
    }

    /// The folder the program starts in: Git's, the top of the worktree or the bare repository.
    pub(crate) fn start_in(&self, folder: &Path) {
        *self.folder.lock().unwrap() = Some(folder.to_path_buf());
    }

    /// What a failed connection means for the person, when it is the program's failure: what kept it from starting or
    /// stopped it here, or that it ended before libgit2 had everything. In that case its own words come first, since only
    /// they tell a wrong name from a wrong key.
    pub(crate) fn explain(&self) -> Option<anyhow::Error> {
        if let Some(failure) = self.failure.lock().unwrap().take() {
            return Some(failure);
        }
        let questions = self.questions.lock().unwrap();
        if let Some(question) = questions.as_ref().and_then(|questions| questions.unanswered()) {
            return Some(question);
        }
        let process = self.process.lock().unwrap().clone()?;
        if !process.was_lost.load(Ordering::Relaxed) {
            return None;
        }
        let said = process.said();
        let has_answered = process.has_answered.load(Ordering::Relaxed);
        if let Some(questions) = &*questions
            && !has_answered
            && said.contains("Permission denied")
        {
            questions.was_refused();
        }
        // (Git's two first lines, which tell a refused login from a connection that broke later)
        let what = match has_answered {
            true => "the remote end hung up unexpectedly",
            false => "Could not read from remote repository.",
        };
        let mut text = format!("{said}fatal: {what}\n\n{ENDED_TOO_EARLY}");
        if WORDS_AFTER_NO_ANSWER.iter().any(|words| said.contains(words)) {
            if self.is_simple.load(Ordering::Relaxed) {
                text.push_str(MAY_HAVE_ASKED);
            } else if self.was_kept_quiet.load(Ordering::Relaxed) {
                text.push_str(NO_QUESTIONS);
                if !self.has_no_helper.load(Ordering::Relaxed) {
                    text.push_str(A_NEWER_ONE_CAN);
                }
                text.push_str(WITHOUT_QUESTIONS);
            }
        }
        Some(git_error(text, 128))
    }

    /// The person's own helper for questions is passed over: the app has asked them already.
    pub(crate) fn asks_through_the_app(&self) {
        self.has_the_apps_helper.store(true, Ordering::Relaxed);
    }

    /// Runs a command of its own on the server, given the path of the address, and says what it printed. It gets no input. At
    /// most `most` bytes are taken, and it may be silent for `limit`. With `may_ask_a_person` that begins with its first output, as
    /// for a connection ([`Stream::go_on`]). No process is left when this returns. A question that has no answer yet is the error
    /// that the transport has for it.
    pub(crate) fn ask(
        &self,
        command: impl FnOnce(&[u8]) -> Result<OsString>,
        most: usize,
        limit: Duration,
        may_ask_a_person: bool,
    ) -> Result<Said> {
        let mut since = (!may_ask_a_person).then(Instant::now);
        let process = match self.start_command(command(&self.address.path)?, false) {
            Err(error) if self.did_not_start.load(Ordering::Relaxed) => return Ok(Said::NotStarted(error)),
            started => started?,
        };
        *self.process.lock().unwrap() = Some(process.clone());
        process.input.close();
        let (mut text, mut bytes) = (Vec::new(), [0; 4096]);
        let (mut is_read, mut ended) = (false, None);
        let early = loop {
            if self.cancel.is_cancelled() || since.is_some_and(|since| since.elapsed() > limit) {
                break Some(Said::Silent);
            }
            if text.len() > most {
                break Some(Said::TooMuch);
            }
            if is_read {
                ended = process.ended_within(SLICE);
                if ended.is_some() {
                    break None;
                }
            } else {
                match process.output.take(&mut bytes, SLICE) {
                    Some(0) => {}
                    Some(count) => {
                        text.extend(&bytes[..count]);
                        since = Some(Instant::now());
                    }
                    None => {
                        is_read = true;
                        since = Some(Instant::now());
                    }
                }
            }
        };
        if early.is_some() {
            process.kill();
            process.ended_within(GRACE);
        }
        self.cancel.check()?;
        let questions = self.questions.lock().unwrap();
        if let Some(question) = questions.as_ref().and_then(|questions| questions.unanswered()) {
            return Err(question);
        }
        if let Some(early) = early {
            return Ok(early);
        }
        if ended.is_some_and(|status| status.success()) {
            return Ok(Said::Answer(text));
        }
        let words = process.said();
        if let Some(questions) = &*questions
            && words.contains("Permission denied")
        {
            questions.was_refused();
        }
        Ok(Said::Ended { code: ended.and_then(|status| status.code()), text, words })
    }

    fn start(&self, service: &str) -> Result<Arc<Process>> {
        self.start_command(remote_command(service, &self.address.path)?, service == "git-receive-pack")
    }

    fn start_command(&self, command: OsString, is_push: bool) -> Result<Arc<Process>> {
        self.cancel.check()?;
        let variant = match self.choice.variant {
            Some(variant) => variant,
            None => self.ask_for_the_variant()?,
        };
        let mut arguments: Vec<OsString> = self.choice.own.iter().map(OsString::from).collect();
        *self.questions.lock().unwrap() = self.listen_for_questions(variant)?;
        arguments.extend(self.no_questions(variant).iter().map(OsString::from));
        arguments.extend(options(variant, self.address.port.as_deref())?.into_iter().map(OsString::from));
        arguments.push(OsString::from(&self.address.host));
        arguments.push(command);
        let mut command = self.command(&arguments)?;
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let questions = self.questions.lock().unwrap();
        command.envs(questions.iter().flat_map(|questions| questions.variables()));
        let process = Process::start(command).map_err(|error| self.not_started(&error))?;
        if variant == Variant::Ssh {
            *process.is_master.lock().unwrap() = Some(self.question_for_a_master()?);
        }
        if let Some(questions) = &*questions {
            let _ = process.questions.set(questions.clone());
            let asking = Arc::downgrade(&process);
            questions.end_with(move || {
                if let Some(process) = asking.upgrade() {
                    process.end_unanswered();
                }
            });
        }
        let _ = process.bad_end.set((self.bad_end.clone(), is_push));
        Ok(process)
    }

    /// The app answers an OpenSSH that marks the questions a server words itself, when the person has no helper of their
    /// own.
    fn listen_for_questions(&self, variant: Variant) -> Result<Option<Arc<Questions>>> {
        let is_named = self.git.network().askpass_helper().is_some();
        self.has_no_helper.store(!is_named, Ordering::Relaxed);
        if variant != Variant::Ssh || self.has_a_helper() || !is_named {
            return Ok(None);
        }
        Questions::prove_helper(&self.git, &self.cancel);
        let mut command = self.command(&[OsString::from("-V")])?;
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        let Ok(process) = Process::start(command) else { return Ok(None) };
        let since = Instant::now();
        while process.ended_within(SLICE).is_none() {
            if self.cancel.is_cancelled() || since.elapsed() > LONGEST_QUESTION {
                process.kill();
                self.cancel.check()?;
                return Ok(None);
            }
        }
        if !crate::ssh_askpass::tells_whose_questions(&process.said()) {
            return Ok(None);
        }
        let questions = Questions::listen(&self.git, SshPurpose::Connect, &self.host, self.port, &self.cancel);
        self.has_no_helper.store(questions.is_none(), Ordering::Relaxed);
        Ok(questions.map(Arc::new))
    }

    /// The option that keeps the program from asking, where nobody would see its question. Without a terminal and without a
    /// helper OpenSSH takes an empty text for the answer and sends it to the server as a password, three times; plink
    /// waits for an answer on the pipe that is libgit2's. Git leaves both to the person's terminal, which there is none of.
    fn no_questions(&self, variant: Variant) -> &'static [&'static str] {
        let can_ask = self.has_a_helper() || self.questions.lock().unwrap().is_some();
        let options: &[&str] = match variant {
            Variant::Ssh if !can_ask => &["-o", "BatchMode=yes"],
            Variant::Plink if !self.choice.own.iter().any(|option| option == "-batch") => &["-batch"],
            _ => &[],
        };
        self.is_simple.store(variant == Variant::Simple, Ordering::Relaxed);
        self.was_kept_quiet.store(!options.is_empty(), Ordering::Relaxed);
        options
    }

    /// Whether OpenSSH would start the person's own `SSH_ASKPASS` for a question.
    fn has_a_helper(&self) -> bool {
        !self.has_the_apps_helper.load(Ordering::Relaxed) && crate::ssh_askpass::person_has_a_helper(&self.git)
    }

    /// Where the program listens for other sessions when it is a master, by the settings `ssh -G` names. (`-G` never
    /// connects. `-O check` does, with `ControlMaster yes`.)
    fn question_for_a_master(&self) -> Result<MasterQuestion> {
        let mut arguments: Vec<OsString> = self.choice.own.iter().map(OsString::from).collect();
        arguments.push(OsString::from("-G"));
        arguments.extend(options(Variant::Ssh, self.address.port.as_deref())?.into_iter().map(OsString::from));
        arguments.push(OsString::from(&self.address.host));
        // The second one for a folder that is gone, where nothing starts: a Cancel takes a clone's away at once.
        let mut commands = [self.command(&arguments)?, self.command(&arguments)?];
        commands[1].current_dir(std::path::MAIN_SEPARATOR_STR);
        Ok(Box::new(move || control_path(&commands.into_iter().find_map(settings_said_by)?)))
    }

    /// Git's question to a program of an unknown name: one that takes `-G` is an OpenSSH.
    fn ask_for_the_variant(&self) -> Result<Variant> {
        let mut arguments = vec![OsString::from("-G")];
        arguments.extend(options(Variant::Ssh, self.address.port.as_deref())?.into_iter().map(OsString::from));
        arguments.push(OsString::from(&self.address.host));
        let mut command = self.command(&arguments)?;
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // (one that cannot be started is no OpenSSH either, and fails when it is started to connect)
        let Ok(process) = Process::start(command) else { return Ok(Variant::Simple) };
        let since = Instant::now();
        loop {
            if let Some(status) = process.ended_within(SLICE) {
                return Ok(if status.success() { Variant::Ssh } else { Variant::Simple });
            }
            if self.cancel.is_cancelled() {
                process.kill();
                self.cancel.check()?;
            }
            // (Git waits for ever; one that says nothing is no OpenSSH)
            if since.elapsed() > LONGEST_QUESTION {
                process.kill();
                return Ok(Variant::Simple);
            }
        }
    }

    fn not_started(&self, error: &std::io::Error) -> anyhow::Error {
        self.did_not_start.store(true, Ordering::Relaxed);
        let name = &self.choice.command;
        // Git's words: without Rust's " (os error 2)", and other ones for a path than for a name that PATH does not have
        let error = error.to_string();
        let error = error.split(" (os error").next().unwrap_or_default();
        let what = if name.contains('/') {
            format!("fatal: cannot exec '{name}': {error}")
        } else {
            format!("error: cannot run {name}: {error}")
        };
        git_error(format!("{what}\nfatal: unable to fork"), 128)
    }

    /// The program with `arguments`, through a shell where Git uses one.
    fn command(&self, arguments: &[OsString]) -> Result<Command> {
        let name = &self.choice.command;
        let folder = self.folder.lock().unwrap().clone();
        let start = if self.choice.is_command_line && needs_a_shell(name) {
            for_the_shell(&self.git, name)?
        } else {
            Start::Program(name.clone(), Vec::new())
        };
        let mut command = match start {
            Start::Shell(command) => command,
            Start::Program(name, words) => {
                let program = if names_a_folder(&name) {
                    // (seen from the folder it starts in, on every system)
                    folder.as_deref().map_or_else(|| PathBuf::from(&name), |folder| folder.join(&name))
                } else {
                    let missing = || self.not_started(&std::io::Error::from_raw_os_error(2));
                    find(&self.git, &name, folder.as_deref()).ok_or_else(missing)?
                };
                let mut command = Command::new(program);
                crate::program_arguments::add(&mut command, words).map_err(|why| self.not_started(&why))?;
                command
            }
        };
        crate::program_arguments::add(&mut command, arguments).map_err(|why| self.not_started(&why))?;
        if let Some(folder) = &folder {
            command.current_dir(folder);
        }
        for (key, value) in self.git.instance_variables() {
            command.env(key, value);
        }
        // as with Git (the variables of `git rev-parse --local-env-vars`): what is about this repository is not for the
        // other side
        for name in [
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_OBJECT_DIRECTORY",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_IMPLICIT_WORK_TREE",
            "GIT_GRAFT_FILE",
            "GIT_INDEX_FILE",
            "GIT_NO_REPLACE_OBJECTS",
            "GIT_REPLACE_REF_BASE",
            "GIT_PREFIX",
            "GIT_SHALLOW_FILE",
            "GIT_COMMON_DIR",
            // (ssh_config may send it on: the server would answer in a protocol libgit2 does not speak)
            "GIT_PROTOCOL",
        ] {
            command.env_remove(name);
        }
        command.env("LC_ALL", "C");
        Ok(command)
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        if let Some(open) = &mut *OPEN.lock().unwrap() {
            open.remove(&self.number);
        }
    }
}

/// A program that waits for a silent server outlives an app that is closed meanwhile: it goes with it. (Windows: the
/// job does that, see [`hooks::Kind`].)
fn end_with_the_app() {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn atexit(callback: extern "C" fn()) -> i32;
        }
        extern "C" fn end_all() {
            // (nothing here may wait: another thread can hold a lock for ever by now)
            if let Ok(asked) = ASKED.try_lock() {
                asked.iter().for_each(|process| process.kill_now());
            }
            let Ok(open) = OPEN.try_lock() else { return };
            for program in open.iter().flat_map(HashMap::values).filter_map(Weak::upgrade) {
                if let Ok(process) = program.process.try_lock()
                    && let Some(process) = &*process
                {
                    process.kill_now();
                }
                if let Ok(questions) = program.questions.try_lock()
                    && let Some(questions) = &*questions
                {
                    questions.close();
                }
                std::mem::forget(program); // its end would wait for the program's
            }
        }
        static REGISTERED: Once = Once::new();
        // SAFETY: the callback waits for nothing and does not unwind.
        REGISTERED.call_once(|| unsafe {
            atexit(end_all);
        });
    }
}

fn of_address(url: &str) -> Option<Arc<Program>> {
    let number = url.strip_prefix(SCHEME)?.strip_prefix("://")?.trim_end_matches('/').parse().ok()?;
    OPEN.lock().unwrap().as_ref()?.get(&number)?.upgrade()
}

// ------------------------------------------------------------------------------------------------- the process

/// Bytes on their way between two threads.
#[derive(Default)]
struct Queue {
    inner: Mutex<(VecDeque<u8>, bool)>,
    changed: Condvar,
}

impl Queue {
    fn close(&self) {
        self.inner.lock().unwrap().1 = true;
        self.changed.notify_all();
    }

    fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().1
    }

    /// Adds some of `bytes`, or waits a slice for room. 0: there is none yet. None: nobody takes them any more.
    fn put(&self, bytes: &[u8], slice: Duration) -> Option<usize> {
        let mut inner = self.inner.lock().unwrap();
        if inner.0.len() >= MOST_WAITING && !inner.1 {
            inner = self.changed.wait_timeout(inner, slice).unwrap().0;
        }
        if inner.1 {
            return None;
        }
        let count = bytes.len().min(MOST_WAITING.saturating_sub(inner.0.len()));
        inner.0.extend(&bytes[..count]);
        self.changed.notify_all();
        Some(count)
    }

    /// Takes what is there, or waits a slice for it. 0: nothing yet. None: nothing will come.
    fn take(&self, into: &mut [u8], slice: Duration) -> Option<usize> {
        let mut inner = self.inner.lock().unwrap();
        if inner.0.is_empty() && !inner.1 {
            inner = self.changed.wait_timeout(inner, slice).unwrap().0;
        }
        if inner.0.is_empty() {
            return if inner.1 { None } else { Some(0) };
        }
        let count = inner.0.read(into).unwrap_or(0);
        self.changed.notify_all();
        Some(count)
    }
}

/// Where a program listens for other sessions, when it is one that does.
type MasterQuestion = Box<dyn FnOnce() -> Option<PathBuf> + Send>;

struct Process {
    child: Mutex<(Child, Option<ExitStatus>)>,
    tree: Tree,
    id: u32,
    input: Arc<Queue>,
    output: Arc<Queue>,
    words: Arc<Queue>,
    has_answered: AtomicBool,
    /// The program ended while libgit2 still had something to read or write.
    was_lost: AtomicBool,
    /// For an OpenSSH: asks whether it is the master that other sessions of the person go through (`ControlMaster`).
    is_master: Mutex<Option<MasterQuestion>>,
    /// That is being asked: whoever asks ends it or leaves it.
    is_asked: AtomicBool,
    /// It is a master, and no longer ours to end.
    was_left: AtomicBool,
    /// It was ended from here: how it ended says nothing.
    was_killed: AtomicBool,
    /// The ear for its questions, for as long as it runs: one that is asked after a Cancel still ends it. With nobody there
    /// OpenSSH would send the server an empty password.
    questions: OnceLock<Arc<Questions>>,
    /// How much libgit2 has said to it. A fetch that wants nothing ends with the four bytes of a flush.
    written: AtomicU64,
    /// Where an end with an error is noted, and whether this is a push.
    bad_end: OnceLock<(Arc<Mutex<Option<ExitStatus>>>, bool)>,
}

impl Process {
    fn start(mut command: Command) -> std::io::Result<Arc<Process>> {
        prepare(&mut command);
        let mut child = command.spawn()?;
        let tree = hooks::adopt_as(&child, hooks::Kind::Transfer);
        let (input, output, words) =
            (Arc::new(Queue::default()), Arc::new(Queue::default()), Arc::new(Queue::default()));
        if let Some(mut pipe) = child.stdin.take() {
            let queue = input.clone();
            std::thread::spawn(move || {
                let mut bytes = vec![0; 64 * 1024];
                while let Some(count) = queue.take(&mut bytes, SLICE) {
                    if pipe.write_all(&bytes[..count]).is_err() {
                        break;
                    }
                }
                queue.close();
            });
        }
        if let Some(mut pipe) = child.stdout.take() {
            let queue = output.clone();
            std::thread::spawn(move || {
                let mut bytes = vec![0; 64 * 1024];
                'reading: while let Ok(count) = pipe.read(&mut bytes) {
                    let mut rest = &bytes[..count];
                    if rest.is_empty() {
                        break;
                    }
                    while !rest.is_empty() {
                        let Some(taken) = queue.put(rest, SLICE) else { break 'reading };
                        rest = &rest[taken..];
                    }
                }
                queue.close();
            });
        }
        if let Some(mut pipe) = child.stderr.take() {
            let queue = words.clone();
            std::thread::spawn(move || {
                let mut bytes = [0; 4096];
                while let Ok(count) = pipe.read(&mut bytes) {
                    if count == 0 {
                        break;
                    }
                    let mut inner = queue.inner.lock().unwrap();
                    inner.0.extend(&bytes[..count]);
                    let over = inner.0.len().saturating_sub(MOST_WORDS);
                    inner.0.drain(..over);
                }
                queue.close();
            });
        }
        let id = child.id();
        let child = Mutex::new((child, None));
        let (has_answered, was_lost) = (AtomicBool::new(false), AtomicBool::new(false));
        let (written, bad_end) = (AtomicU64::new(0), OnceLock::new());
        Ok(Arc::new(Process {
            child,
            tree,
            id,
            input,
            output,
            words,
            has_answered,
            was_lost,
            is_master: Mutex::new(None),
            is_asked: AtomicBool::new(false),
            was_left: AtomicBool::new(false),
            was_killed: AtomicBool::new(false),
            questions: OnceLock::new(),
            written,
            bad_end,
        }))
    }

    fn ended_within(&self, time: Duration) -> Option<ExitStatus> {
        let until = Instant::now() + time;
        loop {
            {
                let mut child = self.child.lock().unwrap();
                if child.1.is_none() {
                    child.1 = child.0.try_wait().ok().flatten();
                    if child.1.is_some() && !self.was_killed.load(Ordering::Relaxed) {
                        // (it ended by itself: what it leaves is a shared connection, `ControlPersist`)
                        hooks::leave_running(&self.tree);
                    }
                }
                if child.1.is_some() {
                    return child.1;
                }
            }
            if Instant::now() >= until || self.was_left.load(Ordering::Relaxed) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Nothing more is read from the program or said to it, and it ends with what it started. The master of other sessions
    /// does not: without its pipes only our own session in it ends. (Asking that takes a program, so nobody waits for it
    /// here.)
    fn kill(self: &Arc<Self>) {
        self.kill_or_leave(GRACE);
    }

    /// `patience`: how long a master that is ending by itself may take for that.
    fn kill_or_leave(self: &Arc<Self>, patience: Duration) {
        self.input.close();
        self.output.close();
        let is_master = {
            let mut question = self.is_master.lock().unwrap();
            if self.is_asked.load(Ordering::Relaxed) {
                return;
            }
            self.is_asked.store(question.is_some(), Ordering::Relaxed);
            question.take()
        };
        let Some(is_master) = is_master else { return self.end() };
        ASKED.lock().unwrap().push(self.clone());
        let process = self.clone();
        std::thread::spawn(move || {
            if process.ended_within(Duration::ZERO).is_none() {
                match is_master() {
                    Some(path) if process.may_be_shared(&path, patience) => process.leave(),
                    _ => process.end(),
                }
            }
            let watched = process.clone();
            std::thread::spawn(move || {
                let since = Instant::now();
                while watched.ended_within(Duration::ZERO).is_none() && since.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let ended = watched.ended_within(Duration::ZERO);
                let ended = ended.map_or("still runs".to_string(), |status| status.to_string());
                eprintln!("SSHASK | the ssh ended | {ended} | ssh {}", watched.id);
            });
            ASKED.lock().unwrap().retain(|other| !Arc::ptr_eq(other, &process));
            // (takes note of its end, so that no dead process stays in the system's list)
            while process.was_left.load(Ordering::Relaxed) && process.ended_within(Duration::ZERO).is_none() {
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }

    /// Whether other sessions may go through the program (or one it started: a wrapper may have started the real ssh): it
    /// listens at the control socket, or nobody does. After `ssh -O stop` a master has none any more, and its sessions go on.
    /// Before the server has answered there is none yet.
    ///
    /// An ssh at its end stops listening first and removes the file of the socket after that. Killed in between, it would leave
    /// the file, and with `ControlMaster yes` OpenSSH shares no connection any more where one is. So a file at which nobody
    /// listens gives it `patience` to end by itself. (One that hangs beside a file left there earlier does not.)
    #[cfg(unix)]
    fn may_be_shared(&self, path: &Path, patience: Duration) -> bool {
        // Probe, not for joining: with SGD_PROBE_WAIT_MS (0.3, say) that long lies between the connection and the question who
        // listens, and it is asked again until the answer is another one, so that it meets the moment in which the ssh stops
        // listening.
        let asks_on = std::env::var_os("SGD_PROBE_WAIT_MS").is_some();
        let (since, mut round) = (Instant::now(), 1);
        let mut listener = Listener::at(path, self.id);
        while asks_on && listener == Listener::Itself && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_micros(50));
            listener = Listener::at(path, self.id);
            round += 1;
        }
        let (asked, why) = (since.elapsed(), PROBE_WHY.lock().unwrap().clone());
        let mut then = String::new();
        if matches!(listener, Listener::Silent | Listener::Unknown) {
            if self.ended_within(patience).is_none() {
                listener = Listener::at(path, self.id);
                then = format!(", still running after {:?}: {}", since.elapsed() - asked, PROBE_WHY.lock().unwrap());
            } else {
                then = format!(", ended by itself after {:?}", since.elapsed() - asked);
            }
        }
        let has_answered = self.has_answered.load(Ordering::Relaxed);
        let is_shared = match listener {
            Listener::Itself => true,
            Listener::Another | Listener::Unknown => false,
            Listener::None | Listener::Silent => has_answered,
        };
        let end = match (then.contains("ended by itself"), is_shared) {
            (true, _) => "ended by itself",
            (false, true) => "left",
            (false, false) => "KILLED",
        };
        eprintln!(
            "SSHASK | {why}{then} | has_answered {has_answered} | {end} | ssh {}, asked {round} times in {asked:?}",
            self.id
        );
        is_shared
    }

    #[cfg(windows)]
    fn may_be_shared(&self, _path: &Path, _patience: Duration) -> bool {
        false
    }

    fn leave(&self) {
        let _child = self.child.lock().unwrap();
        self.was_left.store(true, Ordering::Relaxed);
        hooks::leave_running(&self.tree);
        if let Some(questions) = self.questions.get() {
            questions.close();
        }
    }

    /// It asked something that has no answer yet: it goes at once. (No other session goes through it: whoever still asks
    /// is not signed in.)
    fn end_unanswered(&self) {
        self.input.close();
        self.output.close();
        self.end();
    }

    /// Ends it at once. (Not once it has ended: its number may be another process's by then.)
    fn end(&self) {
        let child = self.child.lock().unwrap();
        if child.1.is_none() && !self.was_left.load(Ordering::Relaxed) {
            self.was_killed.store(true, Ordering::Relaxed);
            hooks::kill_it(&self.tree, self.id);
        }
    }

    /// At the end of the app. An OpenSSH may listen for other sessions: asked to end, it removes the file of its socket, which
    /// would stay otherwise, and with `ControlMaster yes` keep the person's next connections from being shared.
    #[cfg(unix)]
    fn kill_now(&self) {
        if let Ok(child) = self.child.try_lock()
            && child.1.is_none()
            && !self.was_left.load(Ordering::Relaxed)
        {
            let is_openssh = self.is_asked.load(Ordering::Relaxed)
                || self.is_master.try_lock().is_ok_and(|question| question.is_some());
            if is_openssh { hooks::ask_to_end(&self.tree) } else { hooks::kill_it(&self.tree, self.id) }
        }
    }

    /// Closes its input and lets it end by itself, as Git does, but not for ever. An end that is not its own says nothing
    /// about the operation.
    fn finish(self: &Arc<Self>) {
        self.input.close();
        self.output.close();
        if self.is_asked.load(Ordering::Relaxed) {
            return; // after a Cancel nobody waits: it is ended or left in a moment
        }
        let Some(status) = self.ended_within(GRACE) else {
            // (it is ended or left when the operation is over: the app may be closed right after it. The time to end by itself
            // it has had.)
            self.kill_or_leave(SLICE);
            self.ended_within(GRACE);
            return;
        };
        if let Some((note, is_push)) = self.bad_end.get()
            && !status.success()
            && !self.was_killed.load(Ordering::Relaxed)
            && (*is_push || self.written.load(Ordering::Relaxed) > 4)
        {
            note.lock().unwrap().get_or_insert(status);
        }
    }

    /// Its error output as it can be shown, each line ended. (The connection's own background process, `ControlPersist`,
    /// keeps the pipe open: its end is not waited for.)
    fn said(&self) -> String {
        let until = Instant::now() + Duration::from_millis(500);
        while !self.words.is_closed() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        let bytes: Vec<u8> = self.words.inner.lock().unwrap().0.iter().copied().collect();
        let mut text = showable(&String::from_utf8_lossy(&bytes));
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.input.close();
        self.output.close();
        self.end();
        self.ended_within(GRACE);
        hooks::release(&self.tree);
    }
}

#[cfg(unix)]
fn prepare(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe extern "C" {
        fn setsid() -> i32;
    }
    // A session of its own: Cancel ends its whole group, and it has no terminal. (Started from one, ssh would ask its
    // questions there, where nobody looks.)
    // SAFETY: `setsid` may be called between fork and exec.
    unsafe {
        command.pre_exec(|| {
            setsid();
            Ok(())
        });
    }
}

/// What `command` (an `ssh -G`) says in the time it has. None: it did not start.
fn settings_said_by(mut command: Command) -> Option<Vec<u8>> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let question = Process::start(command).ok()?;
    let (mut settings, mut bytes) = (Vec::new(), [0; 4096]);
    let since = Instant::now();
    while let Some(count) = question.output.take(&mut bytes, SLICE) {
        settings.extend(&bytes[..count]);
        if since.elapsed() > LONGEST_CHECK || settings.len() > MOST_SETTINGS {
            return Some(Vec::new());
        }
    }
    Some(settings)
}

/// The path of the control socket, with `ControlMaster` among the `settings`.
#[cfg(unix)]
fn control_path(settings: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let value = |name: &[u8]| settings.split(|byte| *byte == b'\n').find_map(|line| line.strip_prefix(name));
    value(b"controlmaster ").filter(|value| *value != b"false")?;
    let path = value(b"controlpath ").filter(|path| *path != b"none")?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(path)))
}

/// (Windows' own OpenSSH has no `ControlMaster`.)
#[cfg(windows)]
fn control_path(_settings: &[u8]) -> Option<PathBuf> {
    None
}

#[cfg(unix)]
static PROBE_WHY: Mutex<String> = Mutex::new(String::new());

/// Who listens at a control socket.
#[cfg(unix)]
#[derive(Debug, PartialEq)]
enum Listener {
    /// The program that is asked about, or one it started.
    Itself,
    Another,
    /// There is no such file.
    None,
    /// The file is there, and nobody listens.
    Silent,
    /// Somebody did a moment ago, and the system no longer says who.
    Unknown,
}

#[cfg(unix)]
impl Listener {
    /// `first`: the program that is asked about.
    fn at(path: &Path, first: u32) -> Listener {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(socket) => {
                let wait: Option<f64> = std::env::var("SGD_PROBE_WAIT_MS").ok().and_then(|text| text.parse().ok());
                if let Some(wait) = wait {
                    std::thread::sleep(Duration::from_secs_f64(wait / 1000.0));
                }
                let behind = process_behind(&socket);
                let error = std::io::Error::last_os_error();
                let listener = Listener::behind(&socket, first);
                let error = if behind.is_none() { format!(" ({error})") } else { String::new() };
                *PROBE_WHY.lock().unwrap() = format!("connected, listener {behind:?}{error}, {listener:?}");
                listener
            }
            Err(error) => {
                *PROBE_WHY.lock().unwrap() = format!("not connected: {error}");
                if error.kind() == std::io::ErrorKind::NotFound { Listener::None } else { Listener::Silent }
            }
        }
    }

    fn behind(socket: &std::os::unix::net::UnixStream, first: u32) -> Listener {
        unsafe extern "C" {
            fn getsid(process: i32) -> i32;
        }
        // SAFETY: only asks.
        match process_behind(socket).map(|it| if it > 0 { unsafe { getsid(it) } } else { 0 }) {
            Some(session) if session == first as i32 => Listener::Itself,
            // (0: a process this system does not show us, in a container for example)
            Some(0..) => Listener::Another,
            _ => Listener::Unknown,
        }
    }
}

/// The process that listens at the other end.
#[cfg(unix)]
fn process_behind(socket: &std::os::unix::net::UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn getsockopt(socket: i32, level: i32, name: i32, value: *mut i32, length: *mut u32) -> i32;
    }
    // Linux: SOL_SOCKET, SO_PEERCRED (process, user, group). macOS: SOL_LOCAL, LOCAL_PEERPID (process; Apple's sys/un.h, and
    // the size as Rust's own `peer_cred` has it).
    let (level, name, size) = if cfg!(target_os = "linux") { (1, 17, 12) } else { (0, 2, 4) };
    let (mut value, mut length) = ([0_i32; 3], size);
    // SAFETY: `value` has room for `length` bytes, and the socket is open.
    let failed = unsafe { getsockopt(socket.as_raw_fd(), level, name, value.as_mut_ptr(), &mut length) } != 0;
    (!failed && length == size).then_some(value[0])
}

#[cfg(windows)]
fn prepare(command: &mut Command) {
    hooks::prepare(command);
}

/// `text` without what a terminal would act on: escape sequences, control characters, and marks that turn the direction of
/// text round. A server's banner is in it.
pub(crate) fn showable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next_if(|c| *c != '\n') {
                Some('[') => {
                    while chars.next_if(|c| ('\u{20}'..='\u{3f}').contains(c)).is_some() {}
                    chars.next_if(|c| ('\u{40}'..='\u{7e}').contains(c));
                }
                // (the title of a window: up to a bell or to `ESC \`, whose rest the next round takes)
                Some(']') => while chars.next_if(|c| !matches!(c, '\u{7}' | '\u{1b}' | '\n')).is_some() {},
                _ => {}
            },
            '\n' | '\t' => out.push(c),
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

// ------------------------------------------------------------------------------------------------- libgit2's side

struct Subtransport(Arc<Program>);

impl SmartSubtransport for Subtransport {
    fn action(
        &self,
        _url: &str,
        action: Service,
    ) -> Result<Box<dyn git2::transport::SmartSubtransportStream>, git2::Error> {
        let (service, is_push) = match action {
            Service::UploadPackLs | Service::UploadPack => ("git-upload-pack", false),
            Service::ReceivePackLs | Service::ReceivePack => ("git-receive-pack", true),
        };
        self.close()?;
        let process = self.0.start(service).map_err(|error| {
            *self.0.failure.lock().unwrap() = Some(error);
            git2::Error::from_str("the SSH program was not started")
        })?;
        *self.0.process.lock().unwrap() = Some(process.clone());
        let watched = process.clone();
        let kill = self.0.cancel.on_cancel(move || watched.kill());
        Ok(Box::new(Stream { program: self.0.clone(), process, is_push, has_written: false, _kill: kill }))
    }

    fn close(&self) -> Result<(), git2::Error> {
        if let Some(process) = &*self.0.process.lock().unwrap() {
            process.finish();
        }
        Ok(())
    }
}

struct Stream {
    program: Arc<Program>,
    process: Arc<Process>,
    is_push: bool,
    has_written: bool,
    _kill: crate::cancel::Registration,
}

impl Stream {
    /// Between two slices of a wait that began at `since`: whether it goes on. There is no limit before the server's first
    /// answer (the person may be at a question, or touching a key), nor while a server works: on what was pushed, or on the
    /// objects of a fetch, which it counts (`network_wait`: libgit2 tells it on this thread).
    fn go_on(&self, since: Instant, limited: bool) -> std::io::Result<()> {
        if self.program.cancel.is_cancelled() {
            self.process.kill();
            return Err(std::io::Error::other("cancelled"));
        }
        let is_over =
            || crate::network_wait::silence_allowed(self.program.limit).is_some_and(|limit| since.elapsed() > limit);
        if limited && self.process.has_answered.load(Ordering::Relaxed) && is_over() {
            self.process.kill();
            let (host, port) = (self.program.host.clone(), self.program.port);
            *self.program.failure.lock().unwrap() = Some(TimedOut { host, port }.into());
            return Err(std::io::Error::other("timed out"));
        }
        Ok(())
    }
}

impl Read for Stream {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let since = Instant::now();
        loop {
            self.go_on(since, !(self.is_push && self.has_written))?;
            match self.process.output.take(into, SLICE) {
                None => {
                    self.go_on(since, false)?;
                    self.process.was_lost.store(true, Ordering::Relaxed);
                    return Ok(0);
                }
                Some(0) if into.is_empty() => return Ok(0),
                Some(0) => {}
                Some(count) => {
                    if !self.process.has_answered.swap(true, Ordering::Relaxed)
                        && let Some(questions) = &*self.program.questions.lock().unwrap()
                    {
                        questions.close(); // signed in
                    }
                    return Ok(count);
                }
            }
        }
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.has_written = true;
        let since = Instant::now();
        loop {
            self.go_on(since, true)?;
            match self.process.input.put(bytes, SLICE) {
                None => {
                    self.go_on(since, false)?;
                    self.process.was_lost.store(true, Ordering::Relaxed);
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                }
                Some(0) if !bytes.is_empty() => {}
                Some(count) => {
                    self.process.written.fetch_add(count as u64, Ordering::Relaxed);
                    return Ok(count);
                }
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};

    /// An ssh may end between the connection to its control socket and the question who listens there. The systems say
    /// different things then, and none of them may be taken for the ssh of somebody else.
    #[test]
    fn a_listener_that_has_just_ended_is_not_somebody_elses() {
        const CHILD: &str = "SGD_LISTENER_CHILD";
        if let Some(path) = std::env::var_os(CHILD) {
            let _listener = UnixListener::bind(path).unwrap();
            std::thread::sleep(Duration::from_secs(60)); // (it is ended long before)
            return;
        }
        let path = std::env::temp_dir().join(format!("sgd-listener-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(Listener::at(&path, 1), Listener::None);
        let name = "network_ssh_program::tests::a_listener_that_has_just_ended_is_not_somebody_elses";
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", name]).env(CHILD, &path).stdin(Stdio::null()).stdout(Stdio::null());
        prepare(&mut command);
        let mut child = command.spawn().unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        let socket = loop {
            match UnixStream::connect(&path) {
                Ok(socket) => break socket,
                Err(error) => assert!(Instant::now() < until, "{error}"),
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(Listener::behind(&socket, child.id()), Listener::Itself);
        assert_eq!(Listener::behind(&socket, std::process::id()), Listener::Another);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(Listener::behind(&socket, child.id()), Listener::Unknown);
        assert_eq!(Listener::at(&path, child.id()), Listener::Silent);
        std::fs::remove_file(&path).unwrap();
    }
}
