//! Running Git's hooks without a Git program: finds the active hooks the way Git does and runs them with Git's `sh`
//! (owner decision 4).
//!
//! **Finding.** `core.hooksPath` when set (bytes; `~/` expanded; a relative path is relative to the folder the hooks run
//! in, the checkout's root; one that cannot be followed refuses the write), otherwise `<common dir>/hooks`. A hook is active when a file of its exact name exists there
//! (so `pre-commit.sample` never is); on Unix it must also be executable (Git ignores a hook that is not, with a
//! hint), on Windows any such file is (Git's `access(X_OK)` is an existence check there), and so is `<name>.exe`
//! (Git strips the extension when it looks for a hook there).
//!
//! **Running.** Through `sh -c 'exec "$0" "$@"' <hook> <arguments>`: the shell finds the interpreter from the hook's
//! `#!` line exactly like Git's own spawn does, so a Python hook runs under Python, not under `sh`. `sh` is
//! `/bin/sh` on Unix and `bin\sh.exe` (then `usr\bin\sh.exe`) under the Git for Windows install roots the engine's
//! configuration context finds (`git_for_windows_roots`: `%ProgramFiles%\Git` and `%LOCALAPPDATA%\Programs\Git`) on
//! Windows, looked up only when an active hook exists, with no PATH or registry search. With an active hook and no `sh`, [`HookSet::ensure_runnable`] refuses *before* the
//! caller writes anything.
//!
//! **Hooks of the configuration** (`hook.<name>.event`, `hook.<name>.command`; [`Configured`]) run before the file, one after
//! the other in the order of their last `event` line, with the same folder, arguments, input and environment
//! (artifacts/nogit/design/configured-hooks-behaviour.md). All of them run, the file too, when one fails. A command that
//! holds nothing for a shell is a program, started directly; any other is read by `sh`. A message names the hook
//! (`hook.<name>`), never its command, which may hold a secret; so `$0` in the command is that name too, where Git puts
//! the command. Git can run some side by side (`hook.jobs`, `hook.<name>.parallel`); this does not read those settings.
//!
//! Working folder, standard input, arguments and environment follow githooks(5) and what a real hook sees (the oracle
//! tests dump both). Standard output goes where standard error does, as with Git; both are captured
//! together and shown when the hook fails. Cancelling kills the hook's whole process tree: a Job object on Windows, the
//! process group elsewhere. A hook that runs `git` itself is the user's own code; its descendants are the user's
//! processes, not ours.
//!
//! Exit codes: [`Strength::Aborts`] hooks (pre-commit, prepare-commit-msg, commit-msg, reference-transaction
//! `prepared`) stop the operation when they fail; the others only report.

use crate::Cancel;
use crate::Git;
use crate::config_value::shown;
use crate::errors::{git_error, unsupported_error};
use crate::object_id::Format;
use crate::paths::from_bytes;
use crate::program_arguments;
use crate::ref_store::{Pseudo, pseudo_is_set, remove_pseudo};
use anyhow::Result;
use git2::Repository;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How a hook's exit code is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strength {
    /// A non-zero exit stops the operation (`HookFailed`).
    Aborts,
    /// A non-zero exit is reported in the outcome and nothing else happens.
    Reports,
}

/// What a hook did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRun {
    pub hook: String,
    /// What failed, when hooks of the configuration run for the event (`hook.lint`).
    pub failed: Vec<String>,
    /// The codes of all that ran, joined bit by bit, as Git does.
    pub code: i32,
    /// Standard output and error, interleaved as they came.
    pub output: String,
}

/// A hook that stopped the operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookFailed {
    pub hook: String,
    /// See [`HookRun::failed`].
    pub failed: Vec<String>,
    pub code: i32,
    pub output: String,
}

impl From<HookRun> for HookFailed {
    fn from(run: HookRun) -> HookFailed {
        HookFailed { hook: run.hook, failed: run.failed, code: run.code, output: run.output }
    }
}

impl From<HookFailed> for HookRun {
    fn from(failed: HookFailed) -> HookRun {
        HookRun { hook: failed.hook, failed: failed.failed, code: failed.code, output: failed.output }
    }
}

impl std::fmt::Display for HookFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let output = self.output.trim();
        write!(f, "The {} hook failed (", self.hook)?;
        if !self.failed.is_empty() {
            write!(f, "{}, ", self.failed.join(" and "))?;
        }
        if output.is_empty() {
            write!(f, "exit code {}).", self.code)
        } else {
            write!(f, "exit code {}):\n{}", self.code, output)
        }
    }
}

impl std::error::Error for HookFailed {}

/// The hook that stopped an operation, if that is what `error` is.
pub fn hook_failed(error: &anyhow::Error) -> Option<&HookFailed> {
    error.chain().find_map(|cause| cause.downcast_ref::<HookFailed>())
}

/// The events Git knows (githooks(5) of 2.56.1). None of them can be the name of a hook in the configuration.
const EVENTS: [&str; 28] = [
    "applypatch-msg",
    "commit-msg",
    "fsmonitor-watchman",
    "p4-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
    "p4-prepare-changelist",
    "post-applypatch",
    "post-checkout",
    "post-commit",
    "post-index-change",
    "post-merge",
    "post-receive",
    "post-rewrite",
    "post-update",
    "pre-applypatch",
    "pre-auto-gc",
    "pre-commit",
    "pre-merge-commit",
    "pre-push",
    "pre-rebase",
    "pre-receive",
    "prepare-commit-msg",
    "proc-receive",
    "push-to-checkout",
    "reference-transaction",
    "sendemail-validate",
    "update",
];

/// The settings `hook.<name>.*` of one name, from all levels of the configuration. The name of an event stands here too:
/// its `enabled` is for all hooks that the event would start ([`Configured::is_off`]).
#[derive(Default)]
struct Named {
    name: Vec<u8>,
    /// Each with its place among all settings.
    events: Vec<(usize, Vec<u8>)>,
    command: Option<Vec<u8>>,
    enabled: Option<bool>,
}

/// The hooks the configuration names, as Git 2.56.1 counts them (`tests/native_configured_hooks.rs` asks both).
#[derive(Default)]
pub(crate) struct Configured {
    names: Vec<Named>,
}

impl Configured {
    /// The error says which setting stops Git too: with it every command that looks for a hook, of whatever event, ends
    /// with 128.
    pub(crate) fn read(repo: &Repository) -> std::result::Result<Configured, String> {
        let unreadable = |error: git2::Error| error.message().to_string();
        let config = repo.config().map_err(unreadable)?;
        let mut entries = config.entries(None).map_err(unreadable)?;
        let mut found = Configured::default();
        let mut place = 0;
        while let Some(entry) = entries.next() {
            let entry = entry.map_err(unreadable)?;
            let setting = entry.name_bytes();
            let Some(below) = setting.strip_prefix(b"hook.") else { continue };
            // (`hook.jobs` is of no hook. A name may have dots in it, and may be empty.)
            let Some(dot) = below.iter().rposition(|byte| *byte == b'.') else { continue };
            let (name, key) = (&below[..dot], &below[dot + 1..]);
            if !entry.has_value() {
                return Err(format!("{} is set without a value", shown(setting)));
            }
            let value = entry.value_bytes();
            let at = found.names.iter().position(|named| named.name == name).unwrap_or_else(|| {
                found.names.push(Named { name: name.to_vec(), ..Named::default() });
                found.names.len() - 1
            });
            let named = &mut found.names[at];
            match key {
                // an empty one takes back those before it
                b"event" if value.is_empty() => named.events.clear(),
                b"event" if EVENTS.iter().any(|event| event.as_bytes() == name) => {
                    return Err(format!("{} gives a hook the name of an event", shown(setting)));
                }
                b"event" => {
                    place += 1;
                    named.events.push((place, value.to_vec()));
                }
                // (an empty command is one: Git tries to run it, and fails)
                b"command" => named.command = Some(value.to_vec()),
                // what is neither yes nor no changes nothing
                b"enabled" => named.enabled = git2::Config::parse_bool(value).ok().or(named.enabled),
                _ => {}
            }
        }
        let without =
            |named: &&Named| !named.events.is_empty() && named.command.is_none() && named.enabled != Some(false);
        if let Some(named) = found.names.iter().find(without) {
            return Err(format!("{} is set, and {} is not", named.setting("event"), named.setting("command")));
        }
        Ok(found)
    }

    /// The name of a hook that Git would run for `event`, as its settings are called (`hook.<name>`).
    pub(crate) fn for_event(&self, event: &str) -> Option<String> {
        self.steps(event).first().map(|named| named.shown())
    }

    /// Whether `hook.<event>.enabled` plainly says no. No hook runs for the event then, the file of the hooks folder neither,
    /// as Git 2.98.0 has it. Git 2.56.1 runs that file all the same (`an_event_that_is_off_runs_no_hook_file_either` asks
    /// both); the setting has no other meaning for it there, so whoever set it wants the hook off.
    pub(crate) fn is_off(&self, event: &str) -> bool {
        self.names.iter().any(|named| named.name == event.as_bytes() && named.enabled == Some(false))
    }

    /// The hooks that run for `event`, in Git's order: by the last line that names the event.
    fn steps(&self, event: &str) -> Vec<&Named> {
        let off = |named: &Named| named.enabled == Some(false);
        if self.names.is_empty() || self.is_off(event) {
            return Vec::new();
        }
        let last =
            |named: &Named| named.events.iter().rev().find(|(_, one)| one == event.as_bytes()).map(|(place, _)| *place);
        let mut found: Vec<(usize, &Named)> =
            self.names.iter().filter(|named| !off(named)).filter_map(|named| Some((last(named)?, named))).collect();
        found.sort_by_key(|(place, _)| *place);
        found.into_iter().map(|(_, named)| named).collect()
    }
}

/// Whether a shell reads `command` (each of these characters was run with Git 2.56.1).
fn is_for_a_shell(command: &[u8]) -> bool {
    command.iter().any(|byte| b"|&;<>()$`\\\"' \t\n*?[#~=%".contains(byte))
}

fn replaced(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let (mut done, mut rest) = (Vec::new(), text);
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix(from) {
            done.extend_from_slice(to);
            rest = after;
        } else {
            done.push(rest[0]);
            rest = &rest[1..];
        }
    }
    done
}

/// The words a shell finds in `text`, without their quotes. What it would put in the place of `$` stays as it is written.
fn shell_words(text: &[u8]) -> Vec<Vec<u8>> {
    let (mut words, mut word, mut quote) = (Vec::new(), Vec::new(), None);
    let mut bytes = text.iter().copied();
    while let Some(byte) = bytes.next() {
        match (quote, byte) {
            (Some(end), byte) if byte == end => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None | Some(b'"'), b'\\') => word.extend(bytes.next()),
            (None, byte) if byte.is_ascii_whitespace() || b";|&(){}<>`".contains(&byte) => {
                words.push(std::mem::take(&mut word));
            }
            _ => word.push(byte),
        }
    }
    words.push(word);
    words.retain(|word| !word.is_empty());
    words
}

/// Those words, each followed by the words in it: one that was quoted can be a command itself (`sh -c 'sh check'`).
fn words_of(text: &[u8]) -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    for word in shell_words(text) {
        // (a word is the whole text, or shorter)
        let inner = if word == text { Vec::new() } else { words_of(&word) };
        all.push(word.clone());
        all.extend(inner.into_iter().filter(|one| *one != word));
    }
    all
}

/// The program that the plain word `word` names on Windows: with a `/` from the folder hooks run in, else from the folders
/// of `path`. Never from the folder hooks run in when the word has no `/`: Windows itself looks there first, and what is
/// there came with the repository.
fn program_on_windows(word: &Path, working: &Path, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let with_end = |folder: &Path| {
        let file = folder.join(word);
        let mut ended = file.clone().into_os_string();
        ended.push(".exe");
        [PathBuf::from(ended), file].into_iter().find(|file| file.is_file())
    };
    if word.as_os_str().as_encoded_bytes().iter().any(|byte| b"/:".contains(byte)) {
        return with_end(working);
    }
    let same = |folder: &Path| match (folder.canonicalize(), working.canonicalize()) {
        (Ok(one), Ok(other)) => one == other,
        _ => folder == working,
    };
    std::env::split_paths(path?).filter(|folder| folder.is_absolute() && !same(folder)).find_map(|one| with_end(&one))
}

impl Named {
    /// As its settings are called: `hook.<name>`.
    fn shown(&self) -> String {
        shown(&[b"hook.", self.name.as_slice()].concat())
    }

    fn setting(&self, key: &str) -> String {
        shown(&[b"hook.", self.name.as_slice(), b".", key.as_bytes()].concat())
    }
}

/// The hooks of one checkout.
pub struct HookSet {
    directory: Option<PathBuf>,
    configured: Configured,
    /// Where hooks run: the checkout's root.
    working: PathBuf,
    /// The checkout's own Git folder and the common one.
    git_dir: PathBuf,
    common_dir: PathBuf,
    environment: Vec<(String, String)>,
    /// Variables Git has set in its own environment by now, handed to every hook run from here on.
    added: Vec<(String, String)>,
    shell: Option<PathBuf>,
    shell_roots: Vec<PathBuf>,
    /// `git worktree add` runs `post-checkout` with `GIT_DIR` and `GIT_WORK_TREE` unset.
    omit_git_dir: bool,
    names_git_dir: bool,
    /// Where plain words are looked for. On Windows the folders of Git for Windows are first, as under its `cmd\git.exe`.
    path: Option<OsString>,
    /// See [`HookSet::pass_over_files_of_the_checkout`].
    only_from_outside: bool,
    /// Cancel has ended a hook: none is started after it, also not to say how it went on. One that hangs would do so again.
    stopped: bool,
}

/// `core.hooksPath` as Git reads it: `None` when it is not set. The error says why its folder
/// cannot be told; hooks may be there that Git runs, so no write goes on without them.
pub(crate) fn configured_folder(git: &Git, repo: &Repository) -> std::result::Result<Option<PathBuf>, String> {
    let config = repo.config().map_err(|error| crate::config_value::said(&error))?;
    let entry = match config.get_entry("core.hookspath") {
        Ok(entry) => entry,
        Err(error) if error.code() == git2::ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error.message().to_string()),
    };
    if !entry.has_value() {
        return Err("it is set without a value".to_string());
    }
    let (value, optional) = match entry.value_bytes().strip_prefix(b":(optional)") {
        Some(rest) => (rest, true),
        None => (entry.value_bytes(), false),
    };
    let shown = String::from_utf8_lossy(value);
    let path = |bytes: &[u8]| from_bytes(bytes).ok_or_else(|| format!("{shown} is not UTF-8 text"));
    let folder = if value.starts_with(b"%(prefix)/") {
        return Err(format!("{shown} is in the folder of a Git installation"));
    } else if value.first() == Some(&b'~') {
        let end = value.iter().position(|b| *b == b'/').unwrap_or(value.len());
        if end != 1 {
            return Err(format!("{shown} is in another user's folder"));
        }
        let home = git
            .variable_os("HOME")
            .or_else(|| cfg!(windows).then(|| git.variable_os("USERPROFILE")).flatten())
            .ok_or_else(|| format!("{shown} is in the home folder, and HOME is not set"))?;
        let below = &value[value.iter().position(|b| !matches!(b, b'~' | b'/')).unwrap_or(value.len())..];
        PathBuf::from(home).join(path(below)?)
    } else if value.is_empty() {
        // Git puts the name of the hook after it: `/pre-commit`
        PathBuf::from("/")
    } else {
        path(value)?
    };
    let folder = repo.workdir().unwrap_or_else(|| repo.path()).join(folder);
    if optional && std::fs::symlink_metadata(&folder).is_err() {
        return Ok(None);
    }
    Ok(Some(folder))
}

impl HookSet {
    /// The hooks Git would run. Refuses `operation` when `core.hooksPath` names a folder that cannot be told, and when a
    /// `hook.<name>` setting is one that stops Git.
    pub fn locate(git: &Git, repo: &Repository, operation: &str) -> Result<HookSet> {
        let working = as_a_shell_enters(repo.workdir().unwrap_or_else(|| repo.path()));
        let directory = configured_folder(git, repo).map_err(|reason| {
            unsupported_error(
                operation.to_string(),
                format!("core.hooksPath cannot be followed as Git follows it ({reason}); nothing was changed"),
            )
        })?;
        let directory = Some(directory.unwrap_or_else(|| repo.commondir().join("hooks")));
        let configured = Configured::read(repo).map_err(|reason| {
            unsupported_error(
                operation.to_string(),
                format!(
                    "{reason}, which stops Git too; nothing was changed. Correct that setting, or remove it, and try again"
                ),
            )
        })?;
        let variable = |name: &str| git.variable(name);
        let roots: Vec<PathBuf> = crate::config_context::git_for_windows_roots_in(&variable);
        let mut path = git.variable_os("PATH");
        if cfg!(windows) {
            let home = crate::config_context::home_directory(&variable);
            let mut folders = crate::config_context::folders_before_path(&roots, home.as_deref());
            folders.extend(path.iter().flat_map(std::env::split_paths));
            path = std::env::join_paths(folders).ok().or(path);
        }
        let mut environment: Vec<(String, String)> = git.instance_variables().to_vec();
        environment.retain(|(key, _)| !is_repository_variable(key));
        Ok(HookSet {
            directory,
            configured,
            working,
            git_dir: repo.path().to_path_buf(),
            common_dir: repo.commondir().to_path_buf(),
            environment,
            added: Vec::new(),
            shell: None,
            shell_roots: roots,
            omit_git_dir: false,
            names_git_dir: false,
            path,
            only_from_outside: false,
            stopped: false,
        })
    }

    /// Hooks are given `GIT_DIR` in an ordinary checkout too, as in a clone and by `init`.
    pub(crate) fn name_git_dir(&mut self) {
        self.names_git_dir = true;
    }

    /// Hooks run in `folder`, and are looked for where they were: Git makes a clone from the folder it was started in, and
    /// runs the `post-checkout` of one checkout in the worktree it adds.
    pub(crate) fn run_in(&mut self, folder: &Path) {
        self.working = folder.to_path_buf();
    }

    /// No hooks at all, for a test of what a caller does with files.
    #[cfg(test)]
    pub(crate) fn none() -> HookSet {
        HookSet {
            directory: None,
            configured: Configured::default(),
            working: PathBuf::new(),
            git_dir: PathBuf::new(),
            common_dir: PathBuf::new(),
            environment: Vec::new(),
            added: Vec::new(),
            shell: None,
            shell_roots: Vec::new(),
            omit_git_dir: false,
            names_git_dir: false,
            path: None,
            only_from_outside: false,
            stopped: false,
        }
    }

    /// Hooks run without `GIT_DIR`, as the `post-checkout` hook of `git worktree add` does.
    pub fn omit_git_dir(&mut self) {
        self.omit_git_dir = true;
    }

    /// For the new checkout of a clone: a hook whose program is a file of the checkout is not run from here on, so that what
    /// is cloned cannot start a program. (Git runs it when the person's own configuration has a relative `core.hooksPath`,
    /// or a command with a relative path.) Returns the names of those of `events` that are passed over.
    pub(crate) fn pass_over_files_of_the_checkout(&mut self, events: &[&str]) -> Vec<String> {
        let mut passed = Vec::new();
        for event in events {
            if self.find(event).is_some_and(|file| self.is_in_checkout(&file)) {
                passed.push(event.to_string());
            }
            passed.extend(
                self.configured.steps(event).iter().filter(|named| self.starts_a_file(named)).map(|n| n.shown()),
            );
        }
        self.only_from_outside = true;
        passed.dedup();
        passed
    }

    /// `file` is in the checkout, by its name or by its real place (a link of the checkout was cloned, wherever it leads),
    /// and not in the Git folder.
    fn is_in_checkout(&self, file: &Path) -> bool {
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let mut named = PathBuf::new();
        for part in self.working.join(file).components() {
            match part {
                std::path::Component::ParentDir => drop(named.pop()),
                std::path::Component::CurDir => {}
                part => named.push(part),
            }
        }
        let below = |path: &Path, folder: &Path| path.starts_with(folder) || path.starts_with(real(folder));
        let in_git = |path: &Path| below(path, &self.git_dir) || below(path, &self.common_dir);
        [real(&named), named].iter().any(|path| below(path, &self.working) && !in_git(path))
    }

    /// The command names a file of the checkout, or a folder of it by a path (`scripts/hooks.d`). Every word counts, also
    /// one inside a quoted command, except a bare first word, which is looked for in `PATH`. It is better to pass over one
    /// hook too many, which is named, than to start what was cloned; docs/ARCHITECTURE.md says what cannot be told.
    fn starts_a_file(&self, named: &Named) -> bool {
        let mut command = named.command.clone().unwrap_or_default();
        for (text, plain) in [("$(pwd)", "."), ("`pwd`", "."), ("${PWD}", "."), ("$PWD", "."), ("$?", ""), ("$*", "")] {
            command = replaced(&command, text.as_bytes(), plain.as_bytes());
        }
        let words = words_of(&command);
        let bare_first =
            shell_words(&command).into_iter().next().filter(|word| !word.contains(&b'/') && !word.contains(&b'='));
        if let Some(first) = bare_first.as_deref().and_then(from_bytes) {
            let mut folders = std::env::split_paths(self.path.as_deref().unwrap_or_default());
            if folders.any(|folder| folder.is_relative() && self.has_file(&folder.join(&first))) {
                return true;
            }
        }
        let goes_elsewhere = words.iter().any(|word| word == b"cd" || word == b"pushd");
        words.iter().skip(usize::from(bare_first.is_some())).any(|word| {
            let mut pieces: Vec<&[u8]> = vec![word];
            pieces.extend(word.split(|byte| b"=,:@+".contains(byte)));
            if word.starts_with(b"-") {
                // (the value of a short option has no mark before it: `-fcheck`)
                pieces.extend((1..word.len()).map(|from| &word[from..]));
            }
            pieces.into_iter().any(|piece| self.names_a_file(piece, goes_elsewhere))
        })
    }

    fn names_a_file(&self, word: &[u8], goes_elsewhere: bool) -> bool {
        if word.is_empty() || word == b"[" || word == b"[[" {
            return false;
        }
        let Some(path) = from_bytes(word) else { return true };
        if word.iter().any(|byte| b"*?[".contains(byte)) {
            // (what a pattern finds is not looked up; one in a folder that is there and is not of the checkout is no matter)
            let plain =
                |part: &std::path::Component| !part.as_os_str().as_encoded_bytes().iter().any(|b| b"*?[".contains(b));
            let folder: PathBuf = path.components().take_while(plain).collect();
            let elsewhere = folder.is_absolute() && folder.parent().is_some() && folder.exists();
            return !word.starts_with(b"~") && (!elsewhere || self.is_in_checkout(&folder.join("x")));
        }
        if let Ok(below) = path.strip_prefix("~") {
            // (the home folder is one of those the checkout is in, or the file is not of the checkout)
            return self.working.ancestors().skip(1).any(|folder| self.has_file(&folder.join(below)));
        }
        if path.is_absolute() && path.exists() {
            return self.has_file(&path);
        }
        let below_the_top = path.components().any(|part| matches!(part, std::path::Component::Normal(_)));
        if path.is_relative()
            && (word.contains(&b'/') || goes_elsewhere)
            && below_the_top
            && self.working.join(&path).is_dir()
            && self.is_in_checkout(&path)
        {
            return true;
        }
        // (without its first parts, one after the other: they can be what only the shell knows)
        let parts: Vec<_> = path.components().collect();
        (0..parts.len()).any(|from| {
            let rest: PathBuf = parts[from..].iter().collect();
            rest.is_relative() && self.has_file(&rest)
        })
    }

    /// The checkout has this file, also with an ending: `./check` starts `check.exe` on Windows, and `python -m check`
    /// starts `check.py`.
    fn has_file(&self, path: &Path) -> bool {
        let whole = self.working.join(path);
        if whole.is_file() && self.is_in_checkout(path) {
            return true;
        }
        let (Some(folder), Some(name)) = (whole.parent(), whole.file_name()) else { return false };
        let begins = [name.as_encoded_bytes(), b"."].concat();
        std::fs::read_dir(folder).into_iter().flatten().flatten().any(|entry| {
            entry.file_name().as_encoded_bytes().starts_with(&begins)
                && entry.path().is_file()
                && self.is_in_checkout(&entry.path())
        })
    }

    /// The commands of the configuration for `event`, for a look at what they do.
    pub(crate) fn commands(&self, event: &str) -> Vec<&[u8]> {
        self.configured.steps(event).into_iter().filter_map(|named| named.command.as_deref()).collect()
    }

    /// The file of the hook `name`, when it is active (on Windows also `name.exe`).
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        if self.configured.is_off(name) {
            return None;
        }
        let directory = self.directory.as_ref()?;
        let mut candidates = vec![directory.join(name)];
        if cfg!(windows) {
            candidates.push(directory.join(format!("{name}.exe")));
        }
        for path in candidates {
            let Ok(metadata) = std::fs::metadata(&path) else { continue };
            if !metadata.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            return Some(path);
        }
        None
    }

    /// Sets a variable for every hook run from now on, as Git does when it exports the author of a commit.
    pub fn set_environment(&mut self, key: &str, value: &str) {
        self.added.retain(|(existing, _)| existing != key);
        self.added.push((key.to_string(), value.to_string()));
    }

    /// Whether the configuration switches off everything that `event` would start ([`Configured::is_off`]).
    pub(crate) fn is_off(&self, event: &str) -> bool {
        self.configured.is_off(event)
    }

    /// Whether Git would run something for `name`: the file, or a hook of the configuration.
    pub fn is_active(&self, name: &str) -> bool {
        self.find(name).is_some() || self.configured.for_event(name).is_some()
    }

    /// The names of `candidates` that are active.
    pub fn active<'a>(&self, candidates: &[&'a str]) -> Vec<&'a str> {
        candidates.iter().copied().filter(|name| self.is_active(name)).collect()
    }

    /// Looks `sh` up, only when something needs it.
    fn shell(&mut self) -> Option<PathBuf> {
        if self.shell.is_none() {
            self.shell = find_shell(&self.shell_roots);
        }
        self.shell.clone()
    }

    /// Refuses, before the caller writes anything, when one of `names` is active and there is no `sh`.
    pub fn ensure_runnable(&mut self, operation: &str, names: &[&str]) -> Result<()> {
        let active = self.active(names);
        if active.is_empty() || self.shell().is_some() {
            return Ok(());
        }
        Err(unsupported_error(
            operation.to_string(),
            format!(
                "the {} hook is active in this repository and needs `sh`, which was not found ({}); nothing was changed",
                active[0],
                if cfg!(windows) {
                    "Git for Windows is expected in %ProgramFiles%\\Git or %LOCALAPPDATA%\\Programs\\Git"
                } else {
                    "/bin/sh is missing"
                }
            ),
        ))
    }

    /// The folder hooks run in.
    pub fn working_directory(&self) -> &Path {
        &self.working
    }

    /// Runs the hook `name` if it is active; None when it is not. `extra_environment` is added to the inherited
    /// environment (the variables Git sets for this hook).
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &mut self,
        name: &str,
        arguments: &[String],
        stdin: Option<&[u8]>,
        extra_environment: &[(String, String)],
        strength: Strength,
        cancel: &Cancel,
    ) -> Result<Option<HookRun>> {
        if self.stopped && strength == Strength::Reports {
            return Ok(None);
        }
        // (None: the file)
        let mut steps: Vec<Option<(String, Vec<u8>)>> = Vec::new();
        for named in self.configured.steps(name) {
            if !(self.only_from_outside && self.starts_a_file(named)) {
                steps.push(Some((named.shown(), named.command.clone().unwrap_or_default())));
            }
        }
        let file = self.find(name).filter(|file| !(self.only_from_outside && self.is_in_checkout(file)));
        if file.is_some() {
            steps.push(None);
        }
        if steps.is_empty() {
            return Ok(None);
        }
        cancel.check()?;
        let alone = steps.len() == 1 && file.is_some();
        let mut all = HookRun { hook: name.to_string(), failed: Vec::new(), code: 0, output: String::new() };
        for step in steps {
            let label = step.as_ref().map_or_else(|| "the hook file".to_string(), |(label, _)| label.clone());
            let started = match (&step, &file) {
                (Some((label, command)), _) => self.command_of(label, command, arguments)?,
                (None, Some(file)) => Ok(self.file_command(name, file, arguments)?),
                (None, None) => continue,
            };
            let run = match started {
                Ok(mut command) => {
                    self.surround(&mut command, extra_environment);
                    // (`bin\sh.exe` sets it by itself)
                    if cfg!(windows) && self.shell.as_ref().is_none_or(|shell| shell != command.get_program()) {
                        command.envs(self.path.iter().map(|path| ("PATH", path)));
                    }
                    let run = spawn_and_wait(command, stdin, cancel, name);
                    self.stopped |= run.as_ref().is_err_and(crate::cancel::is_cancelled);
                    run?
                }
                Err(why) => Err(why),
            };
            let (code, output) = match run {
                Ok(run) => run,
                Err(error) if step.is_none() => {
                    return Err(git_error(format!("fatal: cannot run the {name} hook: {error}"), 128));
                }
                // Git counts it as a hook that failed
                Err(error) => (1, format!("{label} could not be started: {error}\n")),
            };
            all.code |= code;
            all.output.push_str(&output);
            if code != 0 && !alone {
                all.failed.push(label);
            }
        }
        if all.code != 0 && strength == Strength::Aborts {
            return Err(anyhow::Error::new(HookFailed::from(all)));
        }
        Ok(Some(all))
    }

    /// The shell, for a hook that needs one.
    fn shell_for(&mut self, name: &str) -> Result<PathBuf> {
        self.shell().ok_or_else(|| {
            unsupported_error(
                "run a hook",
                format!("the {name} hook needs `sh`, which was not found; nothing was changed"),
            )
        })
    }

    fn file_command(&mut self, name: &str, file: &Path, arguments: &[String]) -> Result<Command> {
        let mut command = Command::new(self.shell_for(name)?);
        let words = ["-c".into(), "exec \"$0\" \"$@\"".into(), with_slashes(file)];
        program_arguments::add(&mut command, words.into_iter().chain(arguments.iter().map(OsString::from)))
            .map_err(|why| git_error(format!("fatal: cannot run the {name} hook: {why}"), 128))?;
        Ok(command)
    }

    /// How Git starts the command `text` of the hook `label`; or why it cannot be started.
    fn command_of(
        &mut self,
        label: &str,
        text: &[u8],
        arguments: &[String],
    ) -> Result<std::result::Result<Command, std::io::Error>> {
        let cannot = |why: &str| Ok(Err(std::io::Error::other(why.to_string())));
        if text.is_empty() {
            return cannot("its command is empty");
        }
        let Some(word) = from_bytes(text) else { return cannot("its command is not UTF-8 text") };
        if is_for_a_shell(text) {
            let mut line = word.into_os_string();
            line.push(" \"$@\"");
            let mut command = Command::new(self.shell_for(label)?);
            return Ok(program_arguments::add_line(&mut command, &line, label, arguments).map(|()| command));
        }
        if cfg!(windows) {
            let Some(found) = program_on_windows(&word, &self.working, self.path.as_deref()) else {
                return cannot("the program was not found");
            };
            if !found.extension().is_some_and(|end| end.eq_ignore_ascii_case("exe")) {
                return self.file_command(label, &found, arguments).map(Ok);
            }
            let mut command = Command::new(found);
            return Ok(program_arguments::add(&mut command, arguments).map(|()| command));
        }
        let mut command = Command::new(word);
        Ok(program_arguments::add(&mut command, arguments).map(|()| command))
    }

    /// The folder and the environment of a hook.
    fn surround(&self, command: &mut Command, extra_environment: &[(String, String)]) {
        command.current_dir(&self.working);
        repository_environment(command, &self.environment, &self.working, &self.git_dir, &self.common_dir);
        if self.names_git_dir {
            command.env("GIT_DIR", with_slashes(&self.git_dir.components().collect::<PathBuf>()));
        }
        if self.omit_git_dir {
            command.env_remove("GIT_DIR");
        }
        for (key, value) in &self.added {
            command.env(key, value);
        }
        for (key, value) in extra_environment {
            command.env(key, value);
        }
    }

    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }
}

/// The environment Git gives a program it starts for the checkout `working` (a hook, a signing program): the application's
/// own without the variables that name a repository, `instance`, and where the repository is.
pub(super) fn repository_environment(
    command: &mut Command,
    instance: &[(String, String)],
    working: &Path,
    git_dir: &Path,
    common_dir: &Path,
) {
    for (key, _) in std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v))) {
        if is_repository_variable(&key) {
            command.env_remove(&key);
        }
    }
    for (key, value) in instance.iter().filter(|(key, _)| !is_repository_variable(key)) {
        command.env(key, value);
    }
    // Git runs them from the top of the checkout and says so with an empty prefix.
    command.env("GIT_PREFIX", "");
    // In a linked worktree, and in a checkout whose `.git` is a file (a submodule), Git names the Git folder.
    if git_dir != common_dir || !working.join(".git").is_dir() {
        // (`components` leaves the last separator out)
        command.env("GIT_DIR", with_slashes(&git_dir.components().collect::<PathBuf>()));
    }
}

/// `folder` with the separators of the system. On Windows the `pwd` of a hook depends on them where the shell of Git has
/// a name of its own for a folder (`/tmp`): it says that name for `C:\...`, and `/c/...` for the `C:/...` of libgit2.
/// (`native_configured_hooks_run.rs`, `the_folder_of_a_hook_has_the_name_it_has_under_git`.)
fn as_a_shell_enters(folder: &Path) -> PathBuf {
    use std::path::{Component, Prefix};
    match folder.components().next() {
        Some(Component::Prefix(drive)) if matches!(drive.kind(), Prefix::Disk(_)) => folder.components().collect(),
        _ => folder.to_path_buf(),
    }
}

/// A path as Git writes it for a hook: with `/` on Windows, its own bytes elsewhere.
pub(crate) fn with_slashes(path: &Path) -> OsString {
    if cfg!(windows) { path.to_string_lossy().replace('\\', "/").into() } else { path.as_os_str().to_owned() }
}

/// Variables that name a repository and that a hook must not inherit from the app's own environment (the CLI route
/// removed the same ones from every Git process).
fn is_repository_variable(key: &str) -> bool {
    matches!(
        key.to_ascii_uppercase().as_str(),
        "GIT_DIR"
            | "GIT_WORK_TREE"
            | "GIT_COMMON_DIR"
            | "GIT_INDEX_FILE"
            | "GIT_OBJECT_DIRECTORY"
            | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
            | "GIT_PREFIX"
    )
}

/// Whether the `sh` that hooks run with can be found for `git` (the lookup the engine itself makes when a hook is active:
/// `/bin/sh`, or the Git for Windows folders its environment names). A check that depends on a hook asks this first.
pub fn shell_available(git: &Git) -> bool {
    let roots = crate::config_context::git_for_windows_roots_in(&|name| git.variable(name));
    find_shell(&roots).is_some()
}

pub(crate) fn find_shell(roots: &[PathBuf]) -> Option<PathBuf> {
    if !cfg!(windows) {
        let sh = PathBuf::from("/bin/sh");
        return sh.is_file().then_some(sh);
    }
    for root in roots {
        for candidate in [root.join("bin").join("sh.exe"), root.join("usr").join("bin").join("sh.exe")] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------------- processes

/// What a program is started for: which of its processes go with it, on Windows. (On Unix the program leads a group of its
/// own. A Cancel ends the group, and a daemon that detaches itself, as gpg-agent does, has left it.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// What a hook leaves running in the background goes on when the hook has ended, and when the application ends.
    Hook,
    /// The person's ssh: it and all it started end with the application. A connection that others share goes on after
    /// [`leave_running`].
    Transfer,
    /// The signing program ends with the application. What it starts goes on: the agent it starts keeps the passphrase of
    /// the person, for other programs too. A Cancel ends the rest of what it started, and never such an agent.
    Signer,
}

/// The programs of GnuPG that serve every gpg of the person and that the first one starts.
#[cfg(windows)]
const AGENTS: [&str; 5] = ["gpg-agent.exe", "keyboxd.exe", "dirmngr.exe", "scdaemon.exe", "tpm2daemon.exe"];

/// [`adopt_as`] a hook.
pub(crate) fn adopt(child: &std::process::Child) -> Tree {
    adopt_as(child, Kind::Hook)
}

/// What it takes to end everything a hook started.
#[derive(Clone)]
pub(crate) struct Tree {
    #[cfg(windows)]
    kind: Kind,
    #[cfg(windows)]
    root: crate::process_tree::Member,
    #[cfg(windows)]
    job: isize,
    #[cfg(unix)]
    group: i32,
}

#[cfg(windows)]
pub(super) mod os {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut core::ffi::c_void, name: *const u16) -> isize;
        fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
        fn SetInformationJobObject(job: isize, class: i32, limits: *const ExtendedLimits, length: u32) -> i32;
        fn TerminateJobObject(job: isize, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: isize) -> i32;
    }

    /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`, with the basic limits and the counters written out.
    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        process_time: i64,
        job_time: i64,
        flags: u32,
        smallest_working_set: usize,
        largest_working_set: usize,
        processes: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
        counters: [u64; 6],
        memory: [usize; 4],
    }

    const EXTENDED_LIMITS: i32 = 9;
    /// What starts from a process of the job is not in it.
    const SILENT_BREAKAWAY_OK: u32 = 0x1000;
    /// The processes of the job end when its last handle is closed, also by the end of the application.
    const KILL_ON_JOB_CLOSE: u32 = 0x2000;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;

    pub fn prepare(command: &mut Command) {
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }

    /// (No console, so no terminal to ask on.)
    pub fn prepare_session(command: &mut Command) {
        prepare(command);
    }

    fn limit(job: isize, flags: u32) -> bool {
        let limits = ExtendedLimits { flags, ..Default::default() };
        // SAFETY: `limits` is a whole structure of the class that is named, and lives through the call.
        unsafe { SetInformationJobObject(job, EXTENDED_LIMITS, &limits, size_of::<ExtendedLimits>() as u32) != 0 }
    }

    /// Puts the (suspended) child into a new job, with the limits of its [`Kind`], and lets it run.
    pub fn adopt_as(child: &std::process::Child, kind: Kind) -> Tree {
        let root = crate::process_tree::member(child.id());
        let process = child.as_raw_handle() as isize;
        // SAFETY: plain kernel32 calls on handles this function owns or borrows for the duration of the call.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            let mut assigned = false;
            if job != 0 {
                match kind {
                    Kind::Hook => {}
                    Kind::Transfer => drop(limit(job, KILL_ON_JOB_CLOSE)),
                    Kind::Signer => drop(limit(job, KILL_ON_JOB_CLOSE | SILENT_BREAKAWAY_OK)),
                }
                assigned = AssignProcessToJobObject(job, process) != 0;
            }
            NtResumeProcess(process);
            Tree { kind, root, job: if assigned { job } else { 0 } }
        }
    }

    /// What runs now goes on when the job's handle is closed, also when the program itself has ended by then.
    pub fn leave_running(tree: &Tree) {
        if tree.job != 0 {
            limit(tree.job, 0);
        }
    }

    pub fn kill(tree: &Tree, child_id: u32) {
        if tree.kind == Kind::Signer {
            // (what it started is not in the job)
            let started = crate::process_tree::descendants_except(tree.root, &AGENTS);
            crate::process_tree::kill_one(tree.root);
            started.into_iter().for_each(crate::process_tree::kill_one);
            return;
        }
        // SAFETY: the job handle is closed only by `release`, after the last kill.
        unsafe {
            if tree.job != 0 {
                TerminateJobObject(tree.job, 1);
            } else {
                let _ =
                    std::process::Command::new("taskkill").args(["/PID", &child_id.to_string(), "/T", "/F"]).output();
            }
        }
    }

    pub fn release(tree: &Tree) {
        if tree.job != 0 {
            // SAFETY: closes the job handle created in `adopt`; the tree is not used afterwards.
            unsafe { CloseHandle(tree.job as *mut core::ffi::c_void) };
        }
    }
}

#[cfg(unix)]
pub(super) mod os {
    use super::*;
    use std::os::unix::process::CommandExt;

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
        fn setsid() -> i32;
    }

    pub fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    /// A session of its own, and with it a group: the program has no terminal to ask on.
    pub fn prepare_session(command: &mut Command) {
        // SAFETY: `setsid` may be called between fork and exec, and nothing else is done there.
        unsafe {
            command.pre_exec(|| if setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
    }

    pub fn adopt_as(child: &std::process::Child, _: Kind) -> Tree {
        Tree { group: child.id() as i32 }
    }

    /// (Nothing ends with the program that has left its group.)
    pub fn leave_running(_: &Tree) {}

    pub fn kill_tree(tree: &Tree, _child_id: u32) {
        // SAFETY: signals the process group this module created for the hook.
        unsafe { kill(-tree.group, 9) };
    }

    /// `SIGTERM`: a program may put its things in order first.
    pub fn ask_to_end(tree: &Tree) {
        // SAFETY: as above.
        unsafe { kill(-tree.group, 15) };
    }

    pub fn release(_: &Tree) {}
}

// (the person's ssh program, network_ssh_program.rs, is held and ended the same way)
#[cfg(windows)]
pub(crate) use os::kill as kill_it;
pub(crate) use os::leave_running;
#[cfg(windows)]
pub(crate) use os::prepare;
pub(crate) use os::{adopt_as, release};
#[cfg(unix)]
pub(crate) use os::{ask_to_end, kill_tree as kill_it};

/// The exit code and what was said; or why the program did not start.
fn spawn_and_wait(
    mut command: Command,
    stdin: Option<&[u8]>,
    cancel: &Cancel,
    name: &str,
) -> Result<std::result::Result<(i32, String), std::io::Error>> {
    super::held_files::let_go();
    os::prepare(&mut command);
    let (mut reader, writer) = std::io::pipe().map_err(|e| git_error(format!("fatal: {e}"), 128))?;
    command
        .stdout(writer.try_clone().map_err(|e| git_error(format!("fatal: {e}"), 128))?)
        .stderr(writer)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Ok(Err(error)),
    };
    // `command` still owns copies of the write end: drop them so the reader sees the end of the output.
    drop(command);
    let tree = adopt(&child);
    let child_id = child.id();
    let stopped = Arc::new(Mutex::new(false));
    let registration = {
        let (tree, stopped) = (tree.clone(), stopped.clone());
        cancel.on_cancel(move || {
            *stopped.lock().unwrap() = true;
            kill_it(&tree, child_id);
        })
    };
    let output = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    {
        let output = output.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => output.lock().unwrap().extend_from_slice(&buffer[..n]),
                }
            }
            let _ = tx.send(());
        });
    }
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    let status = child.wait();
    // A hook that left a background process holding the output must not hold us: wait a moment for the rest.
    let _ = rx.recv_timeout(Duration::from_millis(1500));
    drop(registration);
    os::release(&tree);
    let was_stopped = *stopped.lock().unwrap();
    if was_stopped || cancel.is_cancelled() {
        return Err(crate::cancel::Cancelled.into());
    }
    let status = status.map_err(|e| git_error(format!("fatal: the {name} hook could not be waited for: {e}"), 128))?;
    let text = String::from_utf8_lossy(&output.lock().unwrap()).into_owned();
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status).map(|signal| 128 + signal);
    #[cfg(not(unix))]
    let signal = None;
    Ok(Ok((status.code().or(signal).unwrap_or(-1), text)))
}

// ------------------------------------------------------------------------------------------ reference-transaction

/// The one call of the `reference-transaction` hook, for every writer of references (commit, undo, squash, branches and
/// the fetch's batches): the state (`preparing`, `prepared`, `committed`, `aborted`) is its argument and `lines` (one
/// `<old> <new> <ref>` line for each reference) its standard input.
pub(crate) fn announce_state(
    hooks: &mut HookSet,
    state: &str,
    lines: &[u8],
    strength: Strength,
    cancel: &Cancel,
) -> Result<Option<HookRun>> {
    hooks.run("reference-transaction", &[state.to_string()], Some(lines), &[], strength, cancel)
}

/// One ref transaction as Git 2.56 announces it to the `reference-transaction` hook; every write of the engine that
/// updates a ref announces it through this type, so the rules are in one place. Checked against Git 2.56.1 (what CI
/// uses; 2.46.2 differs in the first two points):
///
/// 1. The states are `preparing`, `prepared`, then `committed` or `aborted`. 2.46.2 had no `preparing`. A hook that
///    fails on `preparing` or `prepared` stops the write ([`Strength::Aborts`]) and gets `aborted` with the lines of
///    the state it failed on; `committed` and `aborted` only report.
/// 2. An update made through `HEAD` (a commit, a reset, a merge, a pick) is announced to `preparing` as one line for
///    `HEAD` with the branch's old and new value, and to `prepared`, `committed` and `aborted` as one line for the
///    branch alone (2.46.2: a `HEAD` line with a zero old value, then the branch line, in every state). See
///    [`RefTransaction::head_update`]. An update of the branch by its own name (`update-ref refs/heads/<b>`, which
///    undo and squash use in the command-line engine) has no `HEAD` line in 2.56 in any state ([`RefTransaction::new`]).
/// 3. Deleting a ref goes through `preparing`, `aborted` (a first pass of the transaction), `prepared` and
///    `committed`. The first pass is announced with zero old and new values; with `update-ref -d <ref> <old>` the other
///    states carry `<old>`, with `branch -d` zeros ([`RefTransaction::deletion`], [`RefTransaction::prepare_deletion`]).
/// 4. A pseudo ref (`ORIG_HEAD`, `AUTO_MERGE`, `CHERRY_PICK_HEAD`) and a plain ref update (a new branch, the symbolic
///    `HEAD` of a switch) are announced with the same lines in every state ([`RefTransaction::new`]).
#[derive(Debug, Clone)]
pub(crate) struct RefTransaction {
    /// What `preparing` is given.
    preparing: Vec<u8>,
    /// What `prepared`, `committed` and `aborted` are given.
    lines: Vec<u8>,
    /// What the `aborted` of a deletion's first pass is given.
    first_pass: Vec<u8>,
}

impl RefTransaction {
    /// The same lines (`<old> <new> <ref>\n`, see `commit::transaction_line`) in every state.
    pub(crate) fn new(lines: Vec<u8>) -> Self {
        RefTransaction { preparing: lines.clone(), first_pass: lines.clone(), lines }
    }

    /// An update by the name of a symbolic reference: `preparing` has its name, the other states the one it leads to.
    pub(crate) fn written_through(named: Vec<u8>, lines: Vec<u8>) -> Self {
        RefTransaction { preparing: named, first_pass: lines.clone(), lines }
    }

    /// The deletion of `reference` that was at `old`, as `update-ref -d <reference> <old>` announces it.
    pub(crate) fn deletion(old: git2::Oid, reference: &str) -> Self {
        use super::commit::transaction_line;
        let ids = Format::of_id(old);
        let lines = transaction_line(ids, Some(old), None, reference);
        RefTransaction { preparing: lines.clone(), first_pass: transaction_line(ids, None, None, reference), lines }
    }

    /// The update of the branch `branch_ref` (`refs/heads/<name>`) that HEAD points at: `old` to `new` (`None` is
    /// zeros, as a creation shows them).
    pub(crate) fn head_update(old: Option<git2::Oid>, new: git2::Oid, branch_ref: &str) -> Self {
        use super::commit::transaction_line;
        let line = |name: &str| transaction_line(Format::of_id(new), old, Some(new), name);
        let lines = line(branch_ref);
        RefTransaction { preparing: line("HEAD"), first_pass: lines.clone(), lines }
    }

    /// `name` set to `new`, whatever it was: how Git announces `refs/stash`, a new branch and the like of `ORIG_HEAD`.
    pub(crate) fn creation(new: git2::Oid, name: &str) -> Self {
        RefTransaction::new(super::commit::transaction_line(Format::of_id(new), None, Some(new), name))
    }

    /// HEAD (or another symbolic reference) made to point at `target`.
    pub(crate) fn symbolic(ids: Format, target: &[u8], name: &str) -> Self {
        RefTransaction::new([ids.zero_hex().as_bytes(), b" ref:", target, b" ", name.as_bytes(), b"\n"].concat())
    }

    fn run(
        &self,
        hooks: &mut HookSet,
        state: &str,
        lines: &[u8],
        strength: Strength,
        cancel: &Cancel,
    ) -> Result<Option<HookRun>> {
        announce_state(hooks, state, lines, strength, cancel)
    }

    /// `preparing`, then `prepared`. A hook that refuses stops the write: it is `aborted` and the error returned.
    pub(crate) fn prepare(&self, hooks: &mut HookSet, cancel: &Cancel) -> Result<()> {
        self.prepare_after(hooks, cancel, false)
    }

    /// As [`prepare`](Self::prepare) for the deletion of a ref: `preparing`, an `aborted` of that first pass, then
    /// `prepared`.
    pub(crate) fn prepare_deletion(&self, hooks: &mut HookSet, cancel: &Cancel) -> Result<()> {
        self.prepare_after(hooks, cancel, true)
    }

    fn prepare_after(&self, hooks: &mut HookSet, cancel: &Cancel, deletion: bool) -> Result<()> {
        if let Err(error) = self.run(hooks, "preparing", &self.preparing, Strength::Aborts, cancel) {
            let _ = self.run(hooks, "aborted", &self.preparing, Strength::Reports, &Cancel::new());
            return Err(error);
        }
        if deletion {
            let _ = self.run(hooks, "aborted", &self.first_pass, Strength::Reports, &Cancel::new());
        }
        if let Err(error) = self.run(hooks, "prepared", &self.lines, Strength::Aborts, cancel) {
            let _ = self.run(hooks, "aborted", &self.lines, Strength::Reports, &Cancel::new());
            return Err(error);
        }
        Ok(())
    }

    /// [`prepare`](Self::prepare) for an update that ends in several places: the hook is told `aborted` unless the
    /// caller says [`Announced::committed`], also when the write fails or panics.
    pub(crate) fn announce<'a>(self, hooks: &'a mut HookSet, cancel: &Cancel) -> Result<Announced<'a>> {
        self.prepare(hooks, cancel)?;
        Ok(Announced { transaction: self, hooks, over: false })
    }

    /// `change` between `prepared` and `committed`; not made when the hook refuses, and `aborted` when it fails.
    pub(crate) fn around<T>(
        self,
        hooks: &mut HookSet,
        cancel: &Cancel,
        change: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let told = self.announce(hooks, cancel)?;
        let made = change()?;
        told.committed();
        Ok(made)
    }

    /// [`announce`](Self::announce) for the deletion of a ref.
    pub(crate) fn announce_deletion<'a>(self, hooks: &'a mut HookSet, cancel: &Cancel) -> Result<Announced<'a>> {
        self.prepare_deletion(hooks, cancel)?;
        Ok(Announced { transaction: self, hooks, over: false })
    }

    /// `committed`: the update is done; what the hook says is returned, nothing fails.
    pub(crate) fn committed(&self, hooks: &mut HookSet) -> Option<HookRun> {
        self.run(hooks, "committed", &self.lines, Strength::Reports, &Cancel::new()).ok().flatten()
    }

    /// `aborted`: the update failed after `prepared`.
    pub(crate) fn aborted(&self, hooks: &mut HookSet) {
        let _ = self.run(hooks, "aborted", &self.lines, Strength::Reports, &Cancel::new());
    }

    /// `committed` or `aborted`, by name.
    pub(crate) fn ended(&self, hooks: &mut HookSet, state: &str) {
        let _ = self.run(hooks, state, &self.lines, Strength::Reports, &Cancel::new());
    }
}

/// A transaction the hook was told `prepared` of ([`RefTransaction::announce`]).
pub(crate) struct Announced<'a> {
    transaction: RefTransaction,
    hooks: &'a mut HookSet,
    over: bool,
}

impl Announced<'_> {
    pub(crate) fn committed(mut self) {
        self.over = true;
        self.transaction.committed(self.hooks);
    }
}

impl Drop for Announced<'_> {
    fn drop(&mut self) {
        if !self.over {
            self.transaction.aborted(self.hooks);
        }
    }
}

/// `AUTO_MERGE` in the Git folder of the checkout taken away, as Git's merge and reset do: announced also when there is
/// none.
pub(crate) fn forget_auto_merge(git_dir: &Path, ids: Format, hooks: &mut HookSet, cancel: &Cancel) -> Result<()> {
    remove_announced(git_dir, Pseudo::AutoMerge, ids, hooks, cancel)
}

fn remove_announced(git_dir: &Path, which: Pseudo, ids: Format, hooks: &mut HookSet, cancel: &Cancel) -> Result<()> {
    let name = which.name();
    let transaction = RefTransaction::new(super::commit::transaction_line(ids, None, None, name));
    transaction.prepare_deletion(hooks, cancel)?;
    match std::fs::remove_file(git_dir.join(name)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            transaction.aborted(hooks);
            Err(git_error(format!("fatal: cannot delete {name}: {error}"), 128))
        }
        _ => {
            transaction.committed(hooks);
            Ok(())
        }
    }
}

/// `CHERRY_PICK_HEAD` or `AUTO_MERGE` taken away at the end of an operation, if it is there. The hook can say no, and it
/// stays. A Cancel is no such no: it ends a hook that hangs, and what is done does not go on showing as in progress.
pub(crate) fn end_pseudo(
    git_dir: &Path,
    which: Pseudo,
    ids: Format,
    hooks: &mut HookSet,
    cancel: &Cancel,
) -> Result<()> {
    if matches!(pseudo_is_set(git_dir, which), Ok(true)) {
        match remove_announced(git_dir, which, ids, hooks, cancel) {
            Err(error) if crate::cancel::is_cancelled(&error) => {}
            ended => return ended,
        }
    }
    remove_pseudo(git_dir, which);
    Ok(())
}

/// [`end_pseudo`] for `AUTO_MERGE`. What the operation was for is done, and Git itself leaves the file after a cherry-pick:
/// that it stays is said and stops nothing.
pub(crate) fn end_auto_merge(git_dir: &Path, ids: Format, hooks: &mut HookSet, cancel: &Cancel) -> Option<String> {
    let error = end_pseudo(git_dir, Pseudo::AutoMerge, ids, hooks, cancel).err()?;
    Some(format!("It is done, but AUTO_MERGE stays in the Git folder, where it does no harm. {}.", super::why(&error)))
}

/// `post-index-change` after an index that is written: Cancel no longer applies, and what the hook answers changes nothing.
/// `files`: the working files were changed with it (the hook's first argument).
pub(crate) fn index_changed(hooks: &mut HookSet, files: bool) {
    let arguments = [if files { "1" } else { "0" }.to_string(), "0".to_string()];
    let _ = hooks.run("post-index-change", &arguments, None, &[], Strength::Reports, &Cancel::new());
}

/// Git's environment for a hook that sees an index: `GIT_INDEX_FILE` as an absolute path (Git passes the path it
/// opened, relative to the working folder when it was started inside the checkout, absolute here), and for the
/// commit flows `GIT_EDITOR=:` (no editor is ever started).
pub fn index_environment(index: &Path) -> Vec<(String, String)> {
    vec![("GIT_INDEX_FILE".to_string(), index.to_string_lossy().replace('\\', "/"))]
}

/// Which processes are left, for each [`Kind`]: a program that has started another one, when the job is let go, when it is
/// cancelled, and for a connection that is shared.
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::process_tree;
    use std::time::Instant;

    const CHILD: &str = "SGD_JOB_CHILD";
    const STARTED: &str = "native_write::hooks::tests::the_program_that_starts_another";

    /// Not a test of its own: the program. It starts `$SGD_JOB_CHILD`, writes down its number and waits.
    #[test]
    fn the_program_that_starts_another() {
        let Some(program) = std::env::var_os(CHILD) else { return };
        let mut other = Command::new(program)
            .args(["-n", "100", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let note = PathBuf::from(std::env::var_os("SGD_JOB_NOTE").unwrap());
        std::fs::write(note.with_extension("new"), other.id().to_le_bytes()).unwrap();
        std::fs::rename(note.with_extension("new"), &note).unwrap();
        let _ = other.wait();
    }

    fn within(limit: Duration, done: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        done()
    }

    /// Whether the program and the one it started still run after `end`.
    fn left(kind: Kind, other: &str, end: impl Fn(&Tree, u32)) -> (bool, bool) {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("sgd-job-{}-{number}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let ping = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("PING.EXE");
        let program = folder.join(other);
        std::fs::copy(ping, &program).unwrap();
        let note = folder.join("started");
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", STARTED]).env(CHILD, &program).env("SGD_JOB_NOTE", &note);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        os::prepare(&mut command);
        let mut child = command.spawn().unwrap();
        let tree = adopt_as(&child, kind);
        assert!(within(Duration::from_secs(60), || note.exists()), "{kind:?}: it started nothing");
        let started = process_tree::member(u32::from_le_bytes(std::fs::read(&note).unwrap().try_into().unwrap()));
        assert_ne!(started.started, 0, "{kind:?}: the other one does not run");
        end(&tree, child.id());
        // (long enough for what is ended to be gone)
        std::thread::sleep(Duration::from_secs(2));
        let runs = (child.try_wait().unwrap().is_none(), process_tree::member(started.id) == started);
        process_tree::kill_one(started);
        let _ = child.kill();
        let _ = child.wait();
        within(Duration::from_secs(10), || std::fs::remove_dir_all(&folder).is_ok());
        runs
    }

    #[test]
    fn what_ends_with_the_application_depends_on_the_kind() {
        let closed = |tree: &Tree, _| release(tree);
        assert_eq!(left(Kind::Hook, "other.exe", closed), (true, true));
        assert_eq!(left(Kind::Transfer, "other.exe", closed), (false, false));
        assert_eq!(left(Kind::Signer, "gpg-agent.exe", closed), (false, true));
        let shared = |tree: &Tree, _| {
            leave_running(tree);
            release(tree);
        };
        assert_eq!(left(Kind::Transfer, "other.exe", shared), (true, true));
        // an ssh that has ended and left its shared connection in the background
        let ended_alone = |tree: &Tree, id: u32| {
            process_tree::kill_one(process_tree::member(id));
            std::thread::sleep(Duration::from_millis(500));
            leave_running(tree);
            release(tree);
        };
        assert_eq!(left(Kind::Transfer, "other.exe", ended_alone), (false, true));
    }

    #[test]
    fn a_cancel_ends_all_but_the_agent_of_a_signer() {
        let cancelled = |tree: &Tree, id: u32| {
            kill_it(tree, id);
            release(tree);
        };
        assert_eq!(left(Kind::Hook, "other.exe", cancelled), (false, false));
        assert_eq!(left(Kind::Transfer, "other.exe", cancelled), (false, false));
        assert_eq!(left(Kind::Signer, "other.exe", cancelled), (false, false));
        assert_eq!(left(Kind::Signer, "GPG-Agent.exe", cancelled), (false, true));
    }
}
