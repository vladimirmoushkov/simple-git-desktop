//! The fixtures of the self-checks and the renders, built and read without a Git program.
//!
//! `--selfcheck` and `--shots` must run on a machine that has no Git, so the repositories they use cannot be made
//! with `git init` and `git commit`. This module is a small subset of the Git command line over libgit2 (the
//! `git2` crate): [`run`] takes the arguments a test would give `git` and does what the command
//! does, for exactly the forms the checks use; any other form fails the check with a message that names it (add it
//! here, deliberately). It never starts a process. [`Sandbox`] is the disposable folder with its helpers
//! (`repository`, `commit`, `write`), with commit dates five minutes apart so that History's order never depends on
//! the machine's speed.
//!
//! The process-wide Git environment of a check run is made here once, like the one `sgd_workspace`'s test harness
//! makes for its own tests: a private global configuration (`GIT_CONFIG_GLOBAL`), a private home and XDG folder, no
//! prompts. libgit2 does not read `GIT_CONFIG_GLOBAL`, so the identity and the other defaults of that file are
//! applied here, from the file, and the repository's own configuration is read from its own file only. The engine's
//! configuration context is activated first (`environment`), so that libgit2 reads only the private files too.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};
use git2::{
    self, BranchType, Commit, Config, IndexAddOption, Oid, Repository, RepositoryInitOptions, Signature, StashFlags,
    Status, StatusOptions, Time, build::CheckoutBuilder,
};

use super::test_support::common::try_delete;

// (on Windows the stand-in is a copy of the program itself: right for a test program, not for the app's --selfcheck)
#[cfg(any(test, unix))]
#[path = "../../../sgd_core/tests/common/no_ssh.rs"]
mod no_ssh;

/// The private environment of this process.
struct Environment {
    root: PathBuf,
    config: PathBuf,
}

/// Makes the environment once. It is the only place that sets process-wide variables (docs/RUST.md, "Tests"): it runs
/// before the first fixture of the process, and every test and check enters through `Sandbox::new` or `root`.
fn environment() -> &'static Environment {
    static ENVIRONMENT: OnceLock<Environment> = OnceLock::new();
    ENVIRONMENT.get_or_init(|| {
        let temp = long_form(std::env::temp_dir());
        remove_stale_roots(&temp);
        let root = temp.join(format!("simplegit-app-checks-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("create the check root");
        let config = root.join("gitconfig");
        std::fs::write(
            &config,
            "[user]\n\tname = Test Author\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n\
             [advice]\n\tdetachedHead = false\n[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n\
             [protocol \"file\"]\n\tallow = always\n[protocol \"ext\"]\n\tallow = always\n[credential]\n\thelper =\n\
             [core]\n\tautocrlf = false\n",
        )
        .expect("write the private Git configuration");
        // `GIT_CONFIG_GLOBAL` replaces only the global file: `HOME` and `XDG_CONFIG_HOME` still name the real profile,
        // where `~/.config/git/config` and the XDG ignore and attributes files would reach the checks. A private,
        // empty XDG folder stands in for both.
        let home = root.join("home");
        std::fs::create_dir_all(home.join(".config").join("git")).expect("create the private home");
        // SAFETY: runs once, before any check of this process reads the environment or starts a thread that does.
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
            std::env::set_var("GIT_CONFIG_GLOBAL", &config);
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            std::env::set_var("GIT_TERMINAL_PROMPT", "0");
            std::env::set_var("GCM_INTERACTIVE", "never");
            #[cfg(any(test, unix))]
            no_ssh::guard(&root);
        }
        // libgit2 finds its configuration through process-wide search paths. The engine sets them, once, from these
        // variables (the system file left out by `GIT_CONFIG_NOSYSTEM`, the program-data folder never read, this
        // global file included). So that the fixtures read exactly what the engine under test reads, and nothing of
        // this machine's own system, program-data, XDG or global configuration (Git for Windows' system file says
        // `core.autocrlf = true`), the engine's context is activated before the first fixture touches libgit2.
        let engine = sgd_core::Git::native(Vec::new());
        if let Err(error) = engine.open(&root)
            && sgd_core::unsupported(&error).is_some()
        {
            panic!("the engine cannot take over the private configuration: {error:#}");
        }
        Environment { root, config }
    })
}

/// The folder of this process's fixtures (made, with the private Git environment, on the first call).
pub fn root() -> PathBuf {
    environment().root.clone()
}

/// The long form of a folder: `%TEMP%` can be an 8.3 short path (`RUNNER~1`) while the engine reports long ones, and
/// the registry compares paths as text.
fn long_form(path: PathBuf) -> PathBuf {
    match std::fs::canonicalize(&path) {
        Ok(full) => match full.to_string_lossy().strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
            Some(_) => path,
            // Elsewhere: links resolved (macOS: `/var` is a link to `/private/var`).
            None => full,
        },
        Err(_) => path,
    }
}

/// Runs that ended without cleaning up leave their root; the ones older than a day go, so concurrent runs are never
/// touched.
fn remove_stale_roots(temp: &Path) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_prefix("simplegit-app-checks-")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
        if !ours || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|age| age.as_secs() > 24 * 3600) {
            try_delete(&entry.path());
        }
    }
}

/// A temporary folder for one test, deleted when dropped. Commits get dates five minutes apart.
pub struct Sandbox {
    pub root: PathBuf,
    clock: Cell<i64>,
}

impl Sandbox {
    /// `name` is the test's name; a counter keeps folders apart.
    pub fn new(name: &str) -> Sandbox {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = environment().root.join(format!("{name}-{}", COUNTER.fetch_add(1, Ordering::Relaxed) + 1));
        std::fs::create_dir_all(&root).expect("create the sandbox");
        // 2026-01-05 09:00:00 UTC.
        Sandbox { root, clock: Cell::new(1_767_603_600) }
    }

    pub fn path(&self, parts: &[&str]) -> PathBuf {
        parts.iter().fold(self.root.clone(), |path, part| path.join(part))
    }

    /// A repository with deterministic settings; returns its checkout path.
    pub fn init(&self, name: &str) -> PathBuf {
        let path = self.path(&[name]);
        std::fs::create_dir_all(&path).expect("create the repository folder");
        run(&path, &["init", "--quiet", "--initial-branch=main"]);
        run(&path, &["config", "core.autocrlf", "false"]);
        run(&path, &["config", "commit.gpgsign", "false"]);
        path
    }

    /// A repository with one commit of `files` (none: no commit).
    pub fn repository(&self, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let path = self.init(name);
        for (file, text) in files {
            self.write(&path, file, text);
        }
        if !files.is_empty() {
            self.commit(&path, "Initial import");
        }
        path
    }

    pub fn write(&self, directory: &Path, relative: &str, content: &str) -> PathBuf {
        self.write_bytes(directory, relative, content.as_bytes())
    }

    pub fn write_bytes(&self, directory: &Path, relative: &str, content: &[u8]) -> PathBuf {
        let full = directory.join(relative);
        std::fs::create_dir_all(full.parent().expect("a file has a folder")).expect("create the folder");
        std::fs::write(&full, content).expect("write the file");
        full
    }

    /// Stages everything (`add -A`) and commits (empty allowed) five minutes after the previous one; returns its id.
    pub fn commit(&self, directory: &Path, message: &str) -> String {
        run(directory, &["add", "-A"]);
        self.commit_staged(directory, message)
    }

    /// A commit of what is staged, five minutes after the previous one; returns its id.
    pub fn commit_staged(&self, directory: &Path, message: &str) -> String {
        self.clock.set(self.clock.get() + 300);
        let repo = open(directory).expect("open the repository");
        commit_index(&repo, message, self.clock.get(), true).expect("commit").to_string()
    }

    /// `count` linear commits (one file changing); returns the tip's id.
    pub fn import(&self, directory: &Path, count: usize, subject: &str) -> String {
        let mut tip = String::new();
        for index in 1..=count {
            self.write(directory, "counter.txt", &format!("line {index}\n"));
            run(directory, &["add", "counter.txt"]);
            let repo = open(directory).expect("open the repository");
            tip = commit_index(&repo, &format!("{subject} {index}"), 1_700_000_000 + index as i64 * 60, true)
                .expect("commit")
                .to_string();
        }
        tip
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // `SGD_KEEP_FIXTURES=1` keeps the folders of a run, to look at a failed check's repositories.
        if std::env::var_os("SGD_KEEP_FIXTURES").is_some() {
            return;
        }
        try_delete(&self.root);
        #[cfg(any(test, unix))]
        no_ssh::check();
    }
}

/// The id of HEAD.
pub fn head(directory: &Path) -> String {
    run(directory, &["rev-parse", "HEAD"]).trim().to_string()
}

/// Runs the command `git <args>` would run in `directory` and returns what it prints; panics with its error when it
/// fails. See the module's text for the forms that are supported.
pub fn run(directory: &Path, args: &[&str]) -> String {
    try_run(directory, args).unwrap_or_else(|error| panic!("git {} failed: {error:#}", args.join(" ")))
}

/// As `run`, with the failure returned (a merge or a cherry-pick that stops on a conflict fails, as Git exits 1).
pub fn try_run(directory: &Path, args: &[&str]) -> Result<String> {
    environment();
    let mut rest = args;
    // `-c name=value` before the command only matters to a Git program (the protocols are allowed here already).
    while rest.len() >= 2 && rest[0] == "-c" {
        rest = &rest[2..];
    }
    let (command, rest) = rest.split_first().context("no command")?;
    match *command {
        "init" => init(directory, rest),
        "config" => config(directory, rest),
        "add" => add(directory, rest),
        "commit" => commit(directory, rest),
        "branch" => branch(directory, rest),
        "switch" | "checkout" => checkout(directory, command, rest),
        "merge" => merge(directory, rest),
        "cherry-pick" => cherry_pick(directory, rest),
        "rev-parse" => rev_parse(directory, rest),
        "log" => log(directory, rest),
        "show" => show(directory, rest),
        "status" => status(directory),
        "diff" => diff(directory, rest),
        "rm" => remove(directory, rest),
        "mv" => rename(directory, rest),
        "stash" => stash(directory, rest),
        "clean" => clean(directory),
        "worktree" => worktree(directory, rest),
        "remote" => remote(directory, rest),
        "update-ref" => update_ref(directory, rest),
        "push" => push(directory, rest),
        "fetch" => fetch(directory, rest),
        "clone" => clone(directory, rest),
        "submodule" => submodule(directory, rest),
        other => bail!("the checks' Git subset has no `{other}` (add it to views/minigit.rs)"),
    }
}

fn open(directory: &Path) -> Result<Repository> {
    Repository::open(directory).with_context(|| format!("open {}", directory.display()))
}

/// The arguments of a command split into flags (anything that starts with `-`, before a `--`) and the rest.
fn split<'a>(args: &[&'a str]) -> (Vec<&'a str>, Vec<&'a str>) {
    let (mut flags, mut rest, mut only_paths) = (Vec::new(), Vec::new(), false);
    for argument in args {
        if only_paths {
            rest.push(*argument);
        } else if *argument == "--" {
            only_paths = true;
        } else if argument.starts_with('-') && argument.len() > 1 {
            flags.push(*argument);
        } else {
            rest.push(*argument);
        }
    }
    (flags, rest)
}

fn absolute(directory: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() { path.to_path_buf() } else { directory.join(path) }
}

/// The identity of commits: the repository's own configuration, then the private global one.
fn identity(repo: &Repository) -> (String, String) {
    let read = |key: &str| -> Option<String> {
        Config::open(&repo.commondir().join("config"))
            .ok()
            .and_then(|config| config.get_string(key).ok())
            .or_else(|| Config::open(&environment().config).ok().and_then(|config| config.get_string(key).ok()))
    };
    (
        read("user.name").unwrap_or_else(|| "Test Author".into()),
        read("user.email").unwrap_or_else(|| "test@example.invalid".into()),
    )
}

fn signature(repo: &Repository, seconds: i64) -> Result<Signature<'static>> {
    let (name, email) = identity(repo);
    Ok(Signature::new(&name, &email, &Time::new(seconds, 0))?)
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_secs() as i64).unwrap_or(0)
}

/// Commits the index on HEAD (and on the heads of a merge in progress, which ends).
fn commit_index(repo: &Repository, message: &str, seconds: i64, allow_empty: bool) -> Result<Oid> {
    let signature = signature(repo, seconds)?;
    let mut index = repo.index()?;
    let tree_id = index.write_tree()?;
    let tree = repo.find_tree(tree_id)?;
    let mut parents: Vec<Commit> = Vec::new();
    if let Ok(head) = repo.head() {
        parents.push(head.peel_to_commit()?);
    }
    let merging = repo.path().join("MERGE_HEAD");
    let merge_heads: Vec<String> =
        std::fs::read_to_string(&merging).map(|text| text.lines().map(str::to_string).collect()).unwrap_or_default();
    for id in &merge_heads {
        parents.push(repo.find_commit(Oid::from_str(id.trim())?)?);
    }
    if !allow_empty && merge_heads.is_empty() && parents.first().is_some_and(|parent| parent.tree_id() == tree_id) {
        bail!("nothing to commit");
    }
    let text = if message.ends_with('\n') { message.to_string() } else { format!("{message}\n") };
    let parents: Vec<&Commit> = parents.iter().collect();
    let id = repo.commit(Some("HEAD"), &signature, &signature, &text, &tree, &parents)?;
    if !merge_heads.is_empty() {
        repo.cleanup_state()?;
    }
    Ok(id)
}

fn init(directory: &Path, args: &[&str]) -> Result<String> {
    let (flags, rest) = split(args);
    let mut options = RepositoryInitOptions::new();
    options.mkdir(true).bare(flags.contains(&"--bare"));
    for flag in &flags {
        if let Some(branch) = flag.strip_prefix("--initial-branch=") {
            options.initial_head(branch)?;
        }
    }
    let path = rest.first().map_or_else(|| directory.to_path_buf(), |path| absolute(directory, path));
    Repository::init_opts(&path, &options)?;
    Ok(String::new())
}

fn config(directory: &Path, args: &[&str]) -> Result<String> {
    let (target, rest) = match args {
        ["--file", file, rest @ ..] => (absolute(directory, file), rest),
        rest => (open(directory)?.commondir().join("config"), rest),
    };
    let [key, value] = rest else { bail!("config: only `config [--file F] <key> <value>` is supported") };
    let mut file = Config::open(&target)?;
    file.set_str(key, value)?;
    Ok(String::new())
}

fn add(directory: &Path, args: &[&str]) -> Result<String> {
    let (flags, paths) = split(args);
    let repo = open(directory)?;
    let everything = flags.iter().any(|flag| ["-A", "--all"].contains(flag));
    let workdir = repo.workdir().context("a bare repository has no files to add")?.to_path_buf();
    let mut index = repo.index()?;
    if everything || paths.is_empty() {
        index.add_all(["*"], IndexAddOption::DEFAULT, None)?;
        index.update_all(["*"], None)?;
    }
    for path in &paths {
        let full = workdir.join(path);
        if full.is_dir() {
            index.add_all([format!("{}/*", path.trim_end_matches('/'))], IndexAddOption::DEFAULT, None)?;
        } else if full.symlink_metadata().is_ok() {
            index.add_path(Path::new(path))?;
        } else {
            index.remove_path(Path::new(path))?;
        }
    }
    index.write()?;
    Ok(String::new())
}

fn commit(directory: &Path, args: &[&str]) -> Result<String> {
    let mut message = None;
    let mut allow_empty = false;
    let mut iterator = args.iter();
    while let Some(argument) = iterator.next() {
        match *argument {
            "-m" => message = iterator.next().copied(),
            "--allow-empty" => allow_empty = true,
            "--quiet" | "-q" => {}
            other => bail!("commit: `{other}` is not supported"),
        }
    }
    let repo = open(directory)?;
    commit_index(&repo, message.context("commit: -m is required")?, now(), allow_empty)?;
    Ok(String::new())
}

fn local_branch<'a>(repo: &'a Repository, name: &str) -> Result<git2::Branch<'a>> {
    repo.find_branch(name, BranchType::Local).with_context(|| format!("no branch {name}"))
}

fn branch(directory: &Path, args: &[&str]) -> Result<String> {
    let repo = open(directory)?;
    let (flags, rest) = split(args);
    if flags == ["--show-current"] && rest.is_empty() {
        let head = repo.find_reference("HEAD")?;
        let name = head
            .symbolic_target()
            .ok()
            .flatten()
            .and_then(|target| target.strip_prefix("refs/heads/"))
            .unwrap_or_default();
        return Ok(format!("{name}\n"));
    }
    // `branch --list [<name>]`: the local branches with that exact name (all without one), the current one starred.
    if flags == ["--list"] && rest.len() <= 1 {
        let current = repo.head().ok().and_then(|head| head.shorthand().ok().map(str::to_string));
        let mut text = String::new();
        for entry in repo.branches(Some(git2::BranchType::Local))? {
            let (branch, _) = entry?;
            let name = branch.name()?.to_string();
            if rest.first().is_none_or(|wanted| *wanted == name.as_str()) {
                text.push_str(&format!(
                    "{} {name}\n",
                    if current.as_deref() == Some(name.as_str()) { '*' } else { ' ' }
                ));
            }
        }
        return Ok(text);
    }
    if let Some(upstream) = flags.iter().find_map(|flag| flag.strip_prefix("--set-upstream-to=")) {
        let name = match rest.first() {
            Some(name) => name.to_string(),
            None => repo.head()?.shorthand().context("a branch is checked out")?.to_string(),
        };
        local_branch(&repo, &name)?.set_upstream(Some(upstream))?;
        return Ok(String::new());
    }
    let [name, start @ ..] = rest.as_slice() else { bail!("branch: only creating a branch is supported") };
    let target = resolve_commit(&repo, start.first().copied().unwrap_or("HEAD"))?;
    repo.branch(name, &target, false)?;
    Ok(String::new())
}

/// The commit a revision names: `HEAD`, a branch, `main~1`, an id.
fn resolve_commit<'a>(repo: &'a Repository, revision: &str) -> Result<Commit<'a>> {
    repo.revparse_single(revision)
        .with_context(|| format!("unknown revision {revision}"))?
        .peel_to_commit()
        .with_context(|| format!("{revision} is not a commit"))
}

/// The branch checked out before the current one (`checkout -`), from HEAD's log.
fn previous_branch(repo: &Repository) -> Result<String> {
    let log = repo.reflog("HEAD")?;
    for entry in log.iter() {
        let message = entry.message().ok().flatten().unwrap_or_default();
        if let Some(moved) = message.strip_prefix("checkout: moving from ")
            && let Some((from, _)) = moved.split_once(" to ")
        {
            return Ok(from.to_string());
        }
    }
    bail!("there is no previous branch")
}

fn checkout(directory: &Path, command: &str, args: &[&str]) -> Result<String> {
    let repo = open(directory)?;
    // `checkout -- .`: the working files again from the index.
    if command == "checkout" && args.contains(&"--") {
        let mut options = CheckoutBuilder::new();
        options.force();
        repo.checkout_index(None, Some(&mut options))?;
        return Ok(String::new());
    }
    let mut create = false;
    let mut detach = false;
    let mut target = None;
    let mut iterator = args.iter();
    while let Some(argument) = iterator.next() {
        match *argument {
            "-q" | "--quiet" => {}
            "-b" | "-c" => {
                create = true;
                target = iterator.next().copied();
            }
            "--detach" => detach = true,
            "-" => target = Some("-"),
            other if other.starts_with('-') => bail!("{command}: `{other}` is not supported"),
            other => target = Some(other),
        }
    }
    if detach {
        let commit = match target {
            Some(revision) => resolve_commit(&repo, revision)?,
            None => repo.head()?.peel_to_commit()?,
        };
        repo.checkout_tree(commit.as_object(), Some(CheckoutBuilder::new().safe()))?;
        repo.set_head_detached(commit.id())?;
        return Ok(String::new());
    }
    let name = match target.context("no branch is named")? {
        "-" => previous_branch(&repo)?,
        name => name.to_string(),
    };
    if create {
        let head = repo.head()?.peel_to_commit()?;
        repo.branch(&name, &head, false)?;
    }
    let reference = format!("refs/heads/{name}");
    let tip = repo.revparse_single(&reference).with_context(|| format!("no branch {name}"))?;
    repo.checkout_tree(&tip, Some(CheckoutBuilder::new().safe()))?;
    repo.set_head(&reference)?;
    Ok(String::new())
}

fn merge(directory: &Path, args: &[&str]) -> Result<String> {
    let repo = open(directory)?;
    let (mut no_ff, mut message, mut branch) = (false, None, None);
    let mut iterator = args.iter();
    while let Some(argument) = iterator.next() {
        match *argument {
            "-q" | "--quiet" => {}
            "--no-ff" => no_ff = true,
            "-m" => message = iterator.next().copied(),
            other if other.starts_with('-') => bail!("merge: `{other}` is not supported"),
            other => branch = Some(other),
        }
    }
    let branch = branch.context("merge: a branch is required")?;
    let theirs_commit = resolve_commit(&repo, branch)?;
    let theirs = repo.find_annotated_commit(theirs_commit.id())?;
    let (analysis, _) = repo.merge_analysis(&[&theirs])?;
    if analysis.is_up_to_date() {
        return Ok("Already up to date.\n".into());
    }
    if analysis.is_fast_forward() && !no_ff {
        repo.checkout_tree(theirs_commit.as_object(), Some(CheckoutBuilder::new().safe()))?;
        let head = repo.head()?;
        let name = head.name().context("HEAD has no name")?.to_string();
        repo.reference(&name, theirs_commit.id(), true, "merge: fast-forward")?;
        return Ok(String::new());
    }
    repo.merge(&[&theirs], None, Some(CheckoutBuilder::new().safe()))?;
    if repo.index()?.has_conflicts() {
        bail!("Automatic merge failed; fix conflicts and then commit the result.");
    }
    let text = message.map_or_else(|| format!("Merge branch '{branch}'"), str::to_string);
    commit_index(&repo, &text, now(), true)?;
    Ok(String::new())
}

fn cherry_pick(directory: &Path, args: &[&str]) -> Result<String> {
    let repo = open(directory)?;
    let (flags, rest) = split(args);
    let note = flags.contains(&"-x");
    let [revision] = rest.as_slice() else { bail!("cherry-pick: only one commit is supported") };
    let picked = resolve_commit(&repo, revision)?;
    repo.cherrypick(&picked, None)?;
    let mut text = picked.message().unwrap_or_default().trim_end().to_string();
    text.push('\n');
    if note {
        text.push_str(&format!("\n(cherry picked from commit {})\n", picked.id()));
    }
    let mut index = repo.index()?;
    if index.has_conflicts() {
        // What Git leaves for a pick that stops: the message with the files that conflict.
        text.push_str("\n# Conflicts:\n");
        for conflict in index.conflicts()?.flatten() {
            let entry = conflict.our.or(conflict.their).or(conflict.ancestor);
            if let Some(entry) = entry {
                text.push_str(&format!("#\t{}\n", String::from_utf8_lossy(&entry.path)));
            }
        }
        std::fs::write(repo.path().join("MERGE_MSG"), text)?;
        bail!("could not apply {}", picked.id());
    }
    let tree = repo.find_tree(index.write_tree()?)?;
    let head = repo.head()?.peel_to_commit()?;
    let committer = signature(&repo, now())?;
    repo.commit(Some("HEAD"), &picked.author(), &committer, &text, &tree, &[&head])?;
    repo.cleanup_state()?;
    Ok(String::new())
}

fn rev_parse(directory: &Path, args: &[&str]) -> Result<String> {
    let repo = open(directory)?;
    let [revision] = args else { bail!("rev-parse: one revision is supported") };
    // `:path` is the index's entry, a submodule's recorded commit included.
    if let Some(path) = revision.strip_prefix(':') {
        let index = repo.index()?;
        let entry = index.get_path(Path::new(path), 0).with_context(|| format!("{path} is not in the index"))?;
        return Ok(format!("{}\n", entry.id));
    }
    Ok(format!("{}\n", repo.revparse_single(revision)?.id()))
}

fn log(directory: &Path, args: &[&str]) -> Result<String> {
    let repo = open(directory)?;
    let mut limit = usize::MAX;
    for argument in args {
        if let Some(count) = argument.strip_prefix('-').and_then(|digits| digits.parse::<usize>().ok()) {
            limit = count;
        } else if *argument != "--format=%s" {
            bail!("log: `{argument}` is not supported");
        }
    }
    let mut walk = repo.revwalk()?;
    walk.push_head()?;
    walk.set_sorting(git2::Sort::TIME | git2::Sort::TOPOLOGICAL)?;
    let mut out = String::new();
    for id in walk.take(limit) {
        out.push_str(repo.find_commit(id?)?.summary().ok().flatten().unwrap_or_default());
        out.push('\n');
    }
    Ok(out)
}

fn show(directory: &Path, args: &[&str]) -> Result<String> {
    let repo = open(directory)?;
    let [spec] = args else { bail!("show: only `show :<path>` is supported") };
    let path = spec.strip_prefix(':').context("show: only `show :<path>` is supported")?;
    let index = repo.index()?;
    let entry = index.get_path(Path::new(path), 0).with_context(|| format!("{path} is not in the index"))?;
    Ok(String::from_utf8(repo.find_blob(entry.id)?.content().to_vec())?)
}

/// `status --porcelain`: two letters and the path, in path order.
fn status(directory: &Path) -> Result<String> {
    let repo = open(directory)?;
    let mut options = StatusOptions::new();
    options.include_untracked(true).recurse_untracked_dirs(true);
    let statuses = repo.statuses(Some(&mut options))?;
    let mut lines = Vec::new();
    for entry in statuses.iter() {
        let flags = entry.status();
        let path = entry.path().unwrap_or_default().to_string();
        if flags.contains(Status::WT_NEW) && !flags.intersects(Status::INDEX_NEW) {
            lines.push((path.clone(), format!("?? {path}")));
            continue;
        }
        let index = if flags.contains(Status::INDEX_NEW) {
            'A'
        } else if flags.contains(Status::INDEX_MODIFIED) {
            'M'
        } else if flags.contains(Status::INDEX_DELETED) {
            'D'
        } else if flags.contains(Status::INDEX_TYPECHANGE) {
            'T'
        } else {
            ' '
        };
        let tree = if flags.contains(Status::WT_MODIFIED) {
            'M'
        } else if flags.contains(Status::WT_DELETED) {
            'D'
        } else if flags.contains(Status::WT_TYPECHANGE) {
            'T'
        } else {
            ' '
        };
        if (index, tree) != (' ', ' ') {
            lines.push((path.clone(), format!("{index}{tree} {path}")));
        }
    }
    lines.sort();
    Ok(lines.into_iter().map(|(_, line)| line + "\n").collect())
}

fn diff(directory: &Path, args: &[&str]) -> Result<String> {
    if args != ["--cached", "--name-only"] {
        bail!("diff: only `diff --cached --name-only` is supported");
    }
    let repo = open(directory)?;
    let tree = repo.head()?.peel_to_tree()?;
    let diff = repo.diff_tree_to_index(Some(&tree), None, None)?;
    let mut out = String::new();
    for delta in diff.deltas() {
        if let Some(path) = delta.new_file().path().or(delta.old_file().path()) {
            out.push_str(&path.to_string_lossy().replace('\\', "/"));
            out.push('\n');
        }
    }
    Ok(out)
}

fn remove(directory: &Path, args: &[&str]) -> Result<String> {
    let (_, paths) = split(args);
    let repo = open(directory)?;
    let workdir = repo.workdir().context("a bare repository has no files")?.to_path_buf();
    let mut index = repo.index()?;
    for path in paths {
        index.remove_path(Path::new(path))?;
        let full = workdir.join(path);
        if full.exists() {
            std::fs::remove_file(&full)?;
        }
    }
    index.write()?;
    Ok(String::new())
}

fn rename(directory: &Path, args: &[&str]) -> Result<String> {
    let (_, paths) = split(args);
    let [from, to] = paths.as_slice() else { bail!("mv: `mv <from> <to>` is supported") };
    let repo = open(directory)?;
    let workdir = repo.workdir().context("a bare repository has no files")?.to_path_buf();
    if let Some(folder) = workdir.join(to).parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::rename(workdir.join(from), workdir.join(to))?;
    let mut index = repo.index()?;
    index.remove_path(Path::new(from))?;
    index.add_path(Path::new(to))?;
    index.write()?;
    Ok(String::new())
}

fn stash(directory: &Path, args: &[&str]) -> Result<String> {
    let [push, rest @ ..] = args else { bail!("stash: only `stash push` is supported") };
    if *push != "push" {
        bail!("stash: only `stash push` is supported");
    }
    let mut message = None;
    let mut flags = StashFlags::DEFAULT;
    let mut iterator = rest.iter();
    while let Some(argument) = iterator.next() {
        match *argument {
            "-m" => message = iterator.next().copied(),
            "--quiet" | "-q" => {}
            "--include-untracked" | "-u" => flags |= StashFlags::INCLUDE_UNTRACKED,
            other => bail!("stash push: `{other}` is not supported"),
        }
    }
    let mut repo = open(directory)?;
    let signature = signature(&repo, now())?;
    repo.stash_save2(&signature, message, Some(flags))?;
    Ok(String::new())
}

/// `clean -f`: the untracked files (not the folders) go.
fn clean(directory: &Path) -> Result<String> {
    let repo = open(directory)?;
    let workdir = repo.workdir().context("a bare repository has no files")?.to_path_buf();
    let mut options = StatusOptions::new();
    options.include_untracked(true);
    let statuses = repo.statuses(Some(&mut options))?;
    for entry in statuses.iter() {
        let path = entry.path().unwrap_or_default();
        if entry.status().contains(Status::WT_NEW) && !path.ends_with('/') {
            std::fs::remove_file(workdir.join(path))?;
        }
    }
    Ok(String::new())
}

fn remote(directory: &Path, args: &[&str]) -> Result<String> {
    let ["add", name, url] = args else { bail!("remote: only `remote add <name> <url>` is supported") };
    open(directory)?.remote(name, url)?;
    Ok(String::new())
}

fn update_ref(directory: &Path, args: &[&str]) -> Result<String> {
    let [name, target] = args else { bail!("update-ref: `update-ref <ref> <revision>` is supported") };
    let repo = open(directory)?;
    let id = resolve_commit(&repo, target)?.id();
    repo.reference(name, id, true, "update-ref")?;
    Ok(String::new())
}

fn push(directory: &Path, args: &[&str]) -> Result<String> {
    let (flags, rest) = split(args);
    let Some((remote_name, branches)) = rest.split_first().filter(|(_, branches)| !branches.is_empty()) else {
        bail!("push: `push [-u] <remote> <branch>...` is supported")
    };
    let repo = open(directory)?;
    let mut remote = repo.find_remote(remote_name)?;
    for branch in branches {
        remote.push(&[format!("refs/heads/{branch}:refs/heads/{branch}")], None)?;
        // Git moves the remote-tracking branch when a push succeeds.
        let tip = local_branch(&repo, branch)?.get().peel_to_commit()?.id();
        repo.reference(&format!("refs/remotes/{remote_name}/{branch}"), tip, true, "update by push")?;
        if flags.iter().any(|flag| ["-u", "--set-upstream"].contains(flag)) {
            local_branch(&repo, branch)?.set_upstream(Some(&format!("{remote_name}/{branch}")))?;
        }
    }
    Ok(String::new())
}

fn fetch(directory: &Path, args: &[&str]) -> Result<String> {
    let (_, rest) = split(args);
    let [remote_name] = rest.as_slice() else { bail!("fetch: `fetch <remote>` is supported") };
    let repo = open(directory)?;
    let mut remote = repo.find_remote(remote_name)?;
    remote.fetch::<&str>(&[], None, None)?;
    Ok(String::new())
}

fn clone(directory: &Path, args: &[&str]) -> Result<String> {
    let mut branch = None;
    let mut rest = Vec::new();
    let mut iterator = args.iter();
    while let Some(argument) = iterator.next() {
        match *argument {
            "--quiet" | "-q" => {}
            "--branch" | "-b" => branch = iterator.next().copied(),
            other if other.starts_with('-') => bail!("clone: `{other}` is not supported"),
            other => rest.push(other),
        }
    }
    let [url, destination] = rest.as_slice() else { bail!("clone: `clone <url> <folder>` is supported") };
    let mut builder = git2::build::RepoBuilder::new();
    if let Some(branch) = branch {
        builder.branch(branch)?;
    }
    builder.clone(url, &absolute(directory, destination))?;
    Ok(String::new())
}

fn worktree(directory: &Path, args: &[&str]) -> Result<String> {
    let [action, rest @ ..] = args else { bail!("worktree: a subcommand is required") };
    let repo = open(directory)?;
    match *action {
        "add" => {
            let (mut new_branch, mut detach, mut positional) = (None, false, Vec::new());
            let mut iterator = rest.iter();
            while let Some(argument) = iterator.next() {
                match *argument {
                    "-q" | "--quiet" => {}
                    "-b" => new_branch = iterator.next().copied(),
                    "--detach" => detach = true,
                    "--" => {}
                    other if other.starts_with('-') => bail!("worktree add: `{other}` is not supported"),
                    other => positional.push(other),
                }
            }
            let path = absolute(directory, positional.first().context("worktree add: a path is required")?);
            let name = path.file_name().context("the folder has no name")?.to_string_lossy().into_owned();
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            let reference_name = match (new_branch, detach) {
                (Some(branch), _) => {
                    let start = resolve_commit(&repo, positional.get(1).copied().unwrap_or("HEAD"))?;
                    repo.branch(branch, &start, false)?;
                    format!("refs/heads/{branch}")
                }
                (None, true) => {
                    let start = resolve_commit(&repo, positional.get(1).copied().unwrap_or("HEAD"))?;
                    let temporary = format!("sgd-detach-{name}");
                    repo.branch(&temporary, &start, true)?;
                    format!("refs/heads/{temporary}")
                }
                (None, false) => {
                    format!("refs/heads/{}", positional.get(1).context("worktree add: a branch is required")?)
                }
            };
            let reference = repo.find_reference(&reference_name)?;
            let mut options = git2::WorktreeAddOptions::new();
            options.reference(Some(&reference));
            repo.worktree(&name, &path, Some(&options))?;
            if detach {
                let linked = open(&path)?;
                let id = reference.peel_to_commit()?.id();
                linked.set_head_detached(id)?;
                local_branch(&repo, reference_name.trim_start_matches("refs/heads/"))?.delete()?;
            }
            Ok(String::new())
        }
        "lock" => {
            let mut reason = None;
            let mut path = None;
            let mut iterator = rest.iter();
            while let Some(argument) = iterator.next() {
                match *argument {
                    "--reason" => reason = iterator.next().copied(),
                    other => path = Some(other),
                }
            }
            let path = absolute(directory, path.context("worktree lock: a path is required")?);
            find_worktree(&repo, &path)?.lock(reason)?;
            Ok(String::new())
        }
        "list" => {
            if rest != ["--porcelain"] {
                bail!("worktree list: only --porcelain is supported");
            }
            let mut out = String::new();
            let head = |repo: &Repository| -> (String, String) {
                let id = repo.head().ok().and_then(|head| head.target()).map(|id| id.to_string()).unwrap_or_default();
                let line = match repo.head() {
                    Ok(head) if repo.head_detached().unwrap_or(false) => {
                        let _ = head;
                        "detached".to_string()
                    }
                    Ok(head) => format!("branch {}", head.name().unwrap_or_default()),
                    Err(_) => "bare".into(),
                };
                (id, line)
            };
            let main = Repository::open(repo.commondir()).unwrap_or_else(|_| open(directory).expect("open"));
            let (id, line) = head(&main);
            out.push_str(&format!(
                "worktree {}\nHEAD {id}\n{line}\n\n",
                main.workdir().unwrap_or(main.path()).display()
            ));
            for name in worktree_names(&repo)? {
                let linked = repo.find_worktree(&name)?;
                let (id, line) = match open(linked.path()) {
                    Ok(inner) => head(&inner),
                    Err(_) => (String::new(), "prunable".into()),
                };
                out.push_str(&format!("worktree {}\nHEAD {id}\n{line}\n", linked.path().display()));
                if let git2::WorktreeLockStatus::Locked(reason) = linked.is_locked()? {
                    out.push_str(&format!("locked{}\n", reason.map(|text| format!(" {text}")).unwrap_or_default()));
                }
                out.push('\n');
            }
            Ok(out)
        }
        other => bail!("worktree: `{other}` is not supported"),
    }
}

/// The names of the linked worktrees' administrative folders.
fn worktree_names(repo: &Repository) -> Result<Vec<String>> {
    Ok(repo.worktrees()?.iter().filter_map(|name| name.ok().map(str::to_string)).collect())
}

fn find_worktree(repo: &Repository, path: &Path) -> Result<git2::Worktree> {
    let wanted = long_form(path.to_path_buf());
    for name in worktree_names(repo)? {
        let linked = repo.find_worktree(&name)?;
        if long_form(linked.path().to_path_buf()) == wanted {
            return Ok(linked);
        }
    }
    Err(anyhow!("{} is not a worktree of this repository", path.display()))
}

fn submodule(directory: &Path, args: &[&str]) -> Result<String> {
    let repo = open(directory)?;
    let (flags, rest) = split(args);
    match rest.as_slice() {
        ["add", url, path] => {
            let mut module = repo.submodule(url, Path::new(path), true)?;
            // The submodule's own branch: a clone checks out the remote's default branch, which is what Git leaves.
            drop(module.clone(None)?);
            module.add_finalize()?;
            Ok(String::new())
        }
        // `submodule deinit [--force] -- <path>`: the working folder is emptied and the URL leaves the configuration.
        ["deinit", path] => {
            let module = repo.find_submodule(path)?;
            let name = module.name().unwrap_or(path).to_string();
            let full = repo.workdir().context("a bare repository has no submodules")?.join(path);
            if full.exists() {
                std::fs::remove_dir_all(&full)?;
            }
            std::fs::create_dir_all(&full)?;
            let mut local = Config::open(&repo.commondir().join("config"))?;
            let _ = local.remove(&format!("submodule.{name}.url"));
            let _ = flags;
            Ok(String::new())
        }
        _ => bail!("submodule: only `add <url> <path>` and `deinit -- <path>` are supported"),
    }
}
