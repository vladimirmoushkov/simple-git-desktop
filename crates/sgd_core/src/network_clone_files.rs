//! The first checkout of a clone, by one of two routes: the engine's own writer, unless [`Facts`] or a name of the tree
//! says otherwise.
//!
//! **The engine's own writer** ([`first_checkout`]): the names of the whole tree are checked before the first file is
//! written (`worktree_guard::prove_first_checkout`), every file is written once, with the bytes Git gives it
//! (`worktree_writer`), and the index is written once, at the end. A file that cannot be written is an error that names it,
//! and there is no index then, as after a `git clone` whose checkout failed.
//!
//! **libgit2's checkout and a second pass over its files** ([`after_checkout`]), described in the rest of this text. It
//! is the route of a tree with names the writer cannot take and Git writes (see [`tree_changes`] and
//! `worktree_guard::only_the_writer_refuses`), and the one `SIMPLE_GIT_DESKTOP_CLONE_CHECKOUT=libgit2` asks for. A tree
//! that has a link is not written by it on Windows, where a link is made for a file or for a folder: which of the two,
//! the engine's writer finds out inside the checkout (`inside.rs`).
//!
//! On that route libgit2 writes the files of a clone. It reads `.gitattributes` itself and misreads quoted patterns and
//! `!` lines, and it knows no `filter` (Git LFS, a person's own) and no `working-tree-encoding`. After the checkout this
//! reads the attributes with the engine's own reader (`ReadOrder::IndexThenFile`, as Git does while it checks out) and
//!
//! - rewrites a file that has a `text`, `eol`, `crlf` or `ident` attribute and whose bytes are not what Git writes (the
//!   shared converter, `native_convert`), so those files hold Git's bytes;
//! - leaves a file with a `filter` or a `working-tree-encoding` as it is stored (for Git LFS that is the pointer, as
//!   with `GIT_LFS_SKIP_SMUDGE`) and names it in the notice that goes with the success: how many, the first few, and for
//!   Git LFS that the content was not downloaded.
//!
//! Nothing here fails the clone. What cannot be read or written becomes a line of the notice.

use crate::config_value::Choose;
use crate::errors::git_error;
use crate::lfs::{self, left_out::By, left_out::LeftOut};
use crate::native_patch::attributes::{Attributes, Git2Index, IndexFallback, ReadOrder, Sources};
use crate::native_patch::convert::{Converter, Plan};
use crate::native_write::checkout_guards::Change;
use crate::native_write::index_txn::IndexTxn;
use crate::native_write::lock_owner::SwitchOwner;
use crate::native_write::{self, path_rules, worktree_guard, worktree_writer};
use crate::{Git, Progress};
use anyhow::Result;
use git2::{IndexEntry, Repository};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// How many names a notice lists before it says "and N more".
const NAMED: usize = 3;

/// A file left as it is stored, and why.
struct Left {
    path: String,
    attribute: &'static str,
    value: String,
}

impl Left {
    fn is_large(&self) -> bool {
        self.attribute == "filter" && self.value == lfs::settings::FILTER
    }
}

/// What a clone's checkout is called in a refusal, and in a notice about a file that was in the way.
const OP: &str = "clone";
const DURING: &str = "the repository was being cloned";

/// How many files an error names.
const NAMED_IN_ERROR: usize = 20;

thread_local! {
    static ROUTE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Tests: the clones this thread makes use the engine's own writer (`Some(true)`), libgit2's checkout (`Some(false)`), or
/// what the environment says (`None`).
#[doc(hidden)]
pub fn set_clone_own_writer_for_tests(on: Option<bool>) {
    ROUTE.with(|route| route.set(on));
}

/// Whether the engine's own writer writes a clone's files. It does; `SIMPLE_GIT_DESKTOP_CLONE_CHECKOUT=libgit2` (read
/// once) gives them to libgit2's checkout, but for the exceptions of [`Facts`].
pub(crate) fn own_writer() -> bool {
    if let Some(on) = ROUTE.with(std::cell::Cell::get) {
        return on;
    }
    static FROM_ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FROM_ENV.get_or_init(|| std::env::var_os("SIMPLE_GIT_DESKTOP_CLONE_CHECKOUT").is_none_or(|v| v != "libgit2"))
}

/// What decides who writes the files of a clone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Facts {
    asked_for: bool,
    /// Names of the tree are one name on this disk: libgit2 would lose all but one of them.
    one_name: bool,
    windows: bool,
    /// The tree has a link, and `core.symlinks` is on, so that one is made (else it is a file with the text of the link).
    makes_links: bool,
}

impl Facts {
    /// A tree that only the engine's own writer may write.
    fn only_ours(self) -> bool {
        self.one_name || self.windows && self.makes_links
    }

    fn are_ours(self) -> bool {
        self.asked_for || self.only_ours()
    }
}

/// The first link of `tree`.
fn first_link(repo: &Repository, tree: &git2::Tree<'_>) -> Result<Option<String>> {
    let mut folders = vec![(String::new(), tree.id())];
    let mut looked_at = HashSet::from([tree.id()]);
    while let Some((folder, id)) = folders.pop() {
        let tree = repo.find_tree(id).map_err(|error| native_write::fatal(&error))?;
        for entry in tree.iter() {
            let name = String::from_utf8_lossy(entry.name_bytes());
            if entry.filemode() == i32::from(git2::FileMode::Link) {
                return Ok(Some(format!("{folder}{name}")));
            }
            if entry.kind() == Some(git2::ObjectType::Tree) && looked_at.insert(entry.id()) {
                folders.push((format!("{folder}{name}/"), entry.id()));
            }
        }
    }
    Ok(None)
}

/// Every file, link and submodule of HEAD's tree as an addition, in the order of Git's index. The error is a name the writer
/// cannot take: it is not UTF-8 text, or (not on Windows, where `\` separates folders) it has a `\` in a way that the rules
/// for Windows' names refuse, though Git writes it here (`\x`, `a\\b`).
fn tree_changes(repo: &Repository) -> Result<std::result::Result<Vec<Change>, String>> {
    let failed = |error: git2::Error| match native_write::duplicate_entries(&error) {
        Some(refusal) => git_error(refusal, 1),
        None => git_error(format!("error: {}", crate::config_value::said(&error)), 1),
    };
    let root = repo.head().and_then(|head| head.peel_to_tree()).map_err(failed)?;
    let (mut changes, mut not_ours) = (Vec::new(), None);
    let mut folders = vec![(String::new(), root)];
    while let Some((folder, tree)) = folders.pop() {
        for entry in tree.iter() {
            let path = format!("{folder}{}", String::from_utf8_lossy(entry.name_bytes()));
            if std::str::from_utf8(entry.name_bytes()).is_err() {
                not_ours.get_or_insert_with(|| path.clone());
            }
            if entry.filemode() == i32::from(git2::FileMode::Tree) {
                // (no deeper than Git reads, with its words; the walk would go on without an end that matters)
                crate::native::check_tree_depth(path.matches('/').count() + 1)
                    .map_err(|why| git_error(format!("error: {why}"), 128))?;
                folders.push((format!("{path}/"), repo.find_tree(entry.id()).map_err(failed)?));
                continue;
            }
            if !cfg!(windows) && path.contains('\\') && path_rules::alias_problem(&path).is_some() {
                not_ours.get_or_insert_with(|| path.clone());
            }
            changes.push(Change { path, old: None, new: Some((entry.id(), entry.filemode() as u32)) });
        }
    }
    // (asked for every tree, whoever writes its files)
    path_rules::refuse_as_git(repo, changes.iter().map(|change| change.path.as_str()))?;
    if let Some(path) = not_ours {
        return Ok(Err(path));
    }
    changes.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    Ok(Ok(changes))
}

/// Writes the files of HEAD and the index of `repo`, a clone whose folder holds nothing but `.git`, with the engine's own
/// writer where [`Facts`] gives them to it. The notice lines, or `None` with nothing done: libgit2 writes them then. (A tree that
/// is only for this writer is refused when it has a name this writer cannot take.)
pub(crate) fn first_checkout(
    git: &Git,
    repo: &Repository,
    progress: Option<&dyn Fn(Progress)>,
) -> Result<Option<Vec<String>>> {
    let head = repo.head().and_then(|head| head.peel_to_tree());
    // (a tree that cannot be read is the checkout's to report)
    let (same, link) = match &head {
        Ok(tree) => (crate::same_names::one_on_disk(repo, tree, OP)?, link_to_make(repo, tree)?),
        Err(_) => (None, None),
    };
    let facts = Facts {
        asked_for: own_writer(),
        one_name: same.is_some(),
        windows: cfg!(windows),
        makes_links: link.is_some(),
    };
    // (a name that is Git's own folder there is the writer's to refuse, also where libgit2's checkout is asked for)
    // (the tree is walked once: there, before the routes are told apart)
    let walked = if head.is_ok() { Some(tree_changes(repo)?) } else { None };
    let gits_folder = matches!(&walked, Some(Ok(changes)) if worktree_guard::names_gits_folder_on_windows(changes));
    if !facts.are_ours() && !gits_folder {
        return Ok(None);
    }
    let walked = match walked {
        Some(walked) => walked,
        None => tree_changes(repo)?,
    };
    let changes = match (walked, same, link) {
        (Ok(changes), ..) => changes,
        (Err(name), Some(same), _) => return Err(crate::same_names::refused(OP, &same, &name)),
        (Err(name), None, Some(link)) if facts.only_ours() => return Err(refused_beside_a_link(&link, &name)),
        (Err(_), ..) => return Ok(None),
    };
    // (a name Git writes here and the writer never does: libgit2 writes that tree, where it may)
    if !facts.only_ours() && !gits_folder && worktree_guard::only_the_writer_refuses(repo, &changes) {
        return Ok(None);
    }
    // a panic of a worker is an error of this clone; what was held (the lock, its owner file) goes on the way up
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| write_files(git, repo, &changes, progress)));
    result
        .unwrap_or_else(|_| {
            Err(git_error("error: a part of the checkout stopped unexpectedly; no index was written", 1))
        })
        .map(Some)
}

/// The first link of a tree that the checkout makes on Windows (elsewhere it decides nothing, and is not looked for).
fn link_to_make(repo: &Repository, tree: &git2::Tree<'_>) -> Result<Option<String>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    let config = repo.config().map_err(|error| native_write::fatal(&error))?;
    if crate::config_value::flag(&config, "core.symlinks").unsupported(OP)? == Some(false) {
        return Ok(None);
    }
    first_link(repo, tree)
}

/// The refusal where the tree has a link and a name that the engine's own writer cannot write. (No name of a file on Windows is
/// anything but text, so nobody else writes it there either.)
fn refused_beside_a_link(link: &str, name: &str) -> anyhow::Error {
    crate::errors::unsupported_error(
        OP,
        format!("the name '{name}' is not UTF-8 text, and '{link}' is a link; no file was written"),
    )
}

fn write_files(
    git: &Git,
    repo: &Repository,
    changes: &[Change],
    progress: Option<&dyn Fn(Progress)>,
) -> Result<Vec<String>> {
    // before any handle reads configuration (the workers open their own)
    git.activate_search_paths().map_err(|decline| git_error(format!("error: {decline}"), 1))?;
    let workdir = repo.workdir().ok_or_else(|| git_error("fatal: the repository has no working folder", 128))?;
    // The index is locked for the whole checkout, as Git locks it. The owner file says whose lock it is, so that the lock
    // of a clone that was killed is recognised and removed by the next write.
    let mut owner = SwitchOwner::claim_for_index(repo.path(), OP)?;
    let mut txn = IndexTxn::begin(workdir, OP)?;
    owner.locked_index(txn.lock_path())?;
    let proof =
        worktree_guard::prove_first_checkout(git, &txn.repo, &txn.index, (changes, &[]), "clone", DURING, None)?;
    let report = |completed: usize, total: usize| {
        if let Some(report) = progress {
            report(Progress {
                phase: "Updating files".to_string(),
                percent: (total > 0).then(|| (completed * 100 / total) as i32),
                completed: Some(completed as i64),
                total: Some(total as i64),
                can_cancel: false,
                is_remote: false,
                detail: None,
            });
        }
    };
    let applied = worktree_writer::apply_with_progress(proof.token, &txn.repo, &mut txn.index, Some(&report))
        .map_err(|stopped| git_error(format!("error: {}; no index was written", stopped.cause), 1))?;
    if !applied.failed.is_empty() {
        let mut text = format!("error: {} could not be written:\n", count_of_files(applied.failed.len()));
        for line in applied.failed.iter().take(NAMED_IN_ERROR) {
            text.push_str(&format!("\t{line}\n"));
        }
        if applied.failed.len() > NAMED_IN_ERROR {
            text.push_str(&format!("\tand {} more\n", applied.failed.len() - NAMED_IN_ERROR));
        }
        text.push_str("The other files were written; no index was.");
        return Err(git_error(text, 1));
    }
    let saved = |error: git2::Error| {
        git_error(
            format!("error: the files were written, but not the index ({})", crate::config_value::said(&error)),
            1,
        )
    };
    txn.add_trusted(&applied.entries).map_err(saved)?;
    txn.mark_fresh(applied.written);
    txn.commit().map_err(saved)?;
    drop(owner);

    let mut lines = Vec::new();
    if !applied.clashed.is_empty() {
        let paths: Vec<String> = changes.iter().map(|change| change.path.clone()).collect();
        lines.push(collision_notice(&paths, &mut Disk::new(workdir)).unwrap_or_else(|| {
            format!(
                "{} not written, because this file system cannot hold them beside others whose names are the same to \
                 it{}.",
                if applied.clashed.len() == 1 {
                    "1 file was".to_string()
                } else {
                    format!("{} files were", applied.clashed.len())
                },
                names(applied.clashed.iter().map(String::as_str))
            )
        }));
    }
    let left: Vec<Left> =
        proof.stored.into_iter().map(|(path, attribute, value)| Left { path, attribute, value }).collect();
    lines.extend(left_notice(&left, &left_out(repo, &left)));
    lines.extend(applied.notices);
    if !proof.undecided.is_empty() {
        lines.push(format!(
            "The attributes of {} could not be read{}: those files were written as they are stored.",
            count_of_files(proof.undecided.len()),
            names(proof.undecided.iter().map(String::as_str))
        ));
    }
    Ok(lines)
}

/// The notice lines for the checkout of `repo` (empty when nothing needs saying). Files that need Git's own conversions
/// are rewritten first.
pub(crate) fn after_checkout(git: &Git, repo: &Repository) -> Vec<String> {
    match examine(git, repo) {
        Ok(lines) => lines,
        Err(reason) => vec![format!(
            "The attributes of the files could not be checked ({reason}), so files that need a conversion may hold \
             what libgit2 wrote."
        )],
    }
}

fn examine(git: &Git, repo: &Repository) -> Result<Vec<String>, String> {
    // before this thread's handle or any helper's reads configuration (the helpers open their own)
    git.activate_search_paths().map_err(|decline| decline.to_string())?;
    let mut config = repo.config().map_err(|error| crate::config_value::said(&error))?;
    let snapshot = config.snapshot().map_err(|error| crate::config_value::said(&error))?;
    let (converter, refused_settings) = match Converter::from_config(&snapshot) {
        Ok(converter) => (Some(converter), None),
        Err(reason) => (None, Some(reason)),
    };
    let locations = git.standard_attribute_locations().map_err(|decline| decline.to_string())?;
    let worktree = repo.workdir().ok_or("the repository has no working folder")?.to_path_buf();
    let info = Some(repo.commondir().join("info").join("attributes"));
    let sources = Sources::new(&snapshot, locations.system, locations.xdg, info, worktree.clone(), IndexFallback::Use)
        .map_err(|decline| decline.to_string())?
        .with_order(ReadOrder::IndexThenFile);
    let attributes = Attributes::new(sources);
    let index_blobs = Git2Index(repo);
    let mut index = repo.index().map_err(|error| crate::config_value::said(&error))?;
    let all: Vec<IndexEntry> = index.iter().filter(|entry| (entry.flags >> 12) & 3 == 0).collect();
    let entries: Vec<(String, git2::Oid, Stat)> = all
        .iter()
        .filter(|entry| entry.mode & 0o170000 == 0o100000)
        .filter_map(|entry| {
            let stat = Stat { size: entry.file_size, seconds: entry.mtime.seconds(), nanos: entry.mtime.nanoseconds() };
            Some((String::from_utf8(entry.path.clone()).ok()?, entry.id, stat))
        })
        .collect();
    let mut disk = Disk::new(&worktree);
    let mut left: Vec<Left> = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut rewritten = false;
    // What each file needs, found in the order of the index (the attributes are read once, by one reader) ...
    let mut steps: Vec<Step> = Vec::new();
    for (path, id, stat) in entries {
        let resolved = match attributes.resolve(&path, &index_blobs) {
            Ok(resolved) => crate::filter_commands::without_idle(&snapshot, resolved),
            Err(decline) => {
                steps.push(Step::Unread(format!("{path}: {decline}")));
                continue;
            }
        };
        let relevant = ["text", "eol", "crlf", "ident", "filter", "working-tree-encoding"];
        if !relevant.iter().any(|name| resolved.mentions(name)) {
            continue;
        }
        let Some(converter) = &converter else {
            // the conversion settings are refused (Git refuses them too): the file keeps what libgit2 wrote, and is named
            let reason = refused_settings.as_deref().unwrap_or("the conversion settings are refused");
            steps.push(Step::Unread(format!("{path}: {reason}")));
            continue;
        };
        let plan = match converter.plan(&resolved) {
            Ok(plan) => plan,
            Err(unconverted) => {
                left.push(Left { path, attribute: unconverted.attribute, value: unconverted.value });
                continue;
            }
        };
        steps.push(Step::Job(Job { path, id, stat, plan }));
    }
    // ... what has to be done to the files on disk (a handful of system calls and a read for each) on a few threads ...
    let git_dir = repo.path().to_path_buf();
    let jobs: Vec<&Job> = steps
        .iter()
        .filter_map(|step| match step {
            Step::Job(job) => Some(job),
            Step::Unread(_) => None,
        })
        .collect();
    let mut results = match &converter {
        Some(converter) => run_jobs(repo, &jobs, converter, &git_dir, &worktree),
        None => Vec::new(),
    }
    .into_iter();
    // ... and their results put together in the order of the index, so the notice and the index come out as before.
    for step in &steps {
        let job = match step {
            Step::Unread(text) => {
                unread.push(text.clone());
                continue;
            }
            Step::Job(job) => job,
        };
        match results.next().unwrap_or(Outcome::Failed) {
            Outcome::Same => {}
            Outcome::Unreadable => unread.push(format!("{}: its stored content could not be read", job.path)),
            Outcome::Kept => kept.push(job.path.clone()),
            Outcome::Failed => unread.push(format!("{}: could not be rewritten", job.path)),
            Outcome::Done(file) => {
                if refresh_stat(&mut index, &job.path, &file) {
                    rewritten = true;
                }
            }
        }
    }
    if rewritten {
        index.write().map_err(|error| crate::config_value::said(&error))?;
    }
    let mut lines = Vec::new();
    match tree_paths(repo) {
        Ok(paths) => lines.extend(collision_notice(&paths, &mut disk)),
        Err(error) => lines.push(format!(
            "Whether two names differ only in capitals could not be checked ({}).",
            crate::config_value::said(&error)
        )),
    }
    lines.extend(left_notice(&left, &left_out(repo, &left)));
    if !kept.is_empty() {
        lines.push(format!(
            "{} {} left as the checkout wrote {}{}: a link, another spelling of a folder or a changed file was in the \
             way, so nothing was written there.",
            count_of_files(kept.len()),
            if kept.len() == 1 { "was" } else { "were" },
            if kept.len() == 1 { "it" } else { "them" },
            names(kept.iter().map(|text| text.as_str()))
        ));
    }
    if !unread.is_empty() {
        lines.push(format!(
            "The attributes of {} could not be read{}: those files hold what libgit2 wrote.",
            count_of_files(unread.len()),
            names(unread.iter().map(|text| text.as_str()))
        ));
    }
    Ok(lines)
}

/// What one file of the index needs: a line for the notice, or the work on its bytes.
enum Step {
    Unread(String),
    Job(Job),
}

/// A file that has an attribute this pass looks at: where it is, the blob it was written from, what the checkout recorded for
/// it, and what Git does to its content.
struct Job {
    path: String,
    id: git2::Oid,
    stat: Stat,
    plan: Plan,
}

/// What became of one job.
enum Outcome {
    /// The blob could not be read: the file keeps what libgit2 wrote, and is named.
    Unreadable,
    Same,
    Kept,
    Failed,
    /// Rewritten: the full path of the file, whose index entry takes the new size and times.
    Done(PathBuf),
}

fn work(repo: &Repository, converter: &Converter, disk: &mut Disk, job: &Job) -> Outcome {
    let Ok(blob) = repo.find_blob(job.id) else { return Outcome::Unreadable };
    let expected = converter.to_worktree(job.plan, blob.content(), job.id);
    // Every write below goes through a check that nothing but the checkout touched the path: see `rewrite`.
    let file = match disk.plain_file(&job.path) {
        Ok(file) => file,
        Err(_) => return Outcome::Kept,
    };
    match rewrite(&file, &job.stat, &expected) {
        Rewrite::Same => Outcome::Same,
        Rewrite::Done => Outcome::Done(file),
        Rewrite::Kept => Outcome::Kept,
        Rewrite::Failed => Outcome::Failed,
    }
}

/// The results of `jobs`, in their order. Each thread opens the repository for itself (a handle is not shared) and takes
/// the next block of files, so the files of a folder stay together and its listing is read once. At most 8 threads and
/// never more than the machine has cores; the calling thread works too, with the handle it has. Every result is stored as it
/// comes. A job that has no result when the threads are done (its thread panicked, or could not open the repository) is done
/// again on the calling thread, where a panic goes up and fails the clone: it is never taken for "nothing to do".
fn run_jobs(first: &Repository, jobs: &[&Job], converter: &Converter, git_dir: &Path, worktree: &Path) -> Vec<Outcome> {
    const BLOCK: usize = 64;
    let cores = std::thread::available_parallelism().map_or(1, |count| count.get());
    let threads = cores.min(8).min(jobs.len().div_ceil(BLOCK)).max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<Option<Outcome>>> =
        std::sync::Mutex::new((0..jobs.len()).map(|_| None).collect());
    let take = |repo: &Repository, disk: &mut Disk, helper: bool| {
        loop {
            let start = next.fetch_add(BLOCK, std::sync::atomic::Ordering::Relaxed);
            if start >= jobs.len() {
                return;
            }
            if helper && WORKER_PANIC.load(std::sync::atomic::Ordering::SeqCst) {
                panic!("a worker of the attribute pass panicked (test)");
            }
            let end = (start + BLOCK).min(jobs.len());
            for (offset, job) in jobs[start..end].iter().enumerate() {
                let outcome = work(repo, converter, disk, job);
                results.lock().unwrap_or_else(|poisoned| poisoned.into_inner())[start + offset] = Some(outcome);
            }
        }
    };
    std::thread::scope(|scope| {
        let workers: Vec<_> = (1..threads)
            .map(|_| {
                scope.spawn(|| {
                    if let Ok(repo) = Repository::open(git_dir) {
                        take(&repo, &mut Disk::new(worktree), true);
                    }
                })
            })
            .collect();
        if WORKER_PANIC.load(std::sync::atomic::Ordering::SeqCst)
            || REWRITE_PANIC.load(std::sync::atomic::Ordering::SeqCst) != 0
        {
            // tests: the helpers take their blocks (and die with them) before the calling thread takes any
            for worker in workers {
                let _ = worker.join();
            }
            take(first, &mut Disk::new(worktree), false);
            return;
        }
        take(first, &mut Disk::new(worktree), false);
        for worker in workers {
            let _ = worker.join();
        }
    });
    let mut done = results.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut disk = Disk::new(worktree);
    for (at, job) in jobs.iter().enumerate() {
        if done[at].is_none() {
            done[at] = Some(work(first, converter, &mut disk, job));
        }
    }
    done.into_iter().map(|outcome| outcome.expect("every job has a result")).collect()
}

/// Tests: makes every helper thread of the attribute pass panic once it has taken its first block of files.
static WORKER_PANIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The same for a worker of the writer (they have no name, as the helpers of the pass).
pub(crate) fn inject_writer_panic() {
    if WORKER_PANIC.load(std::sync::atomic::Ordering::Relaxed) && std::thread::current().name().is_none() {
        panic!("a worker of the clone's writer panicked (test)");
    }
}

#[doc(hidden)]
pub fn set_clone_worker_panic_for_tests(on: bool) {
    WORKER_PANIC.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// The size and modification time the checkout recorded for a file it wrote.
struct Stat {
    size: u32,
    seconds: i32,
    nanos: u32,
}

/// Looks at the disk of the clone without following a link, to prove that a path is where the checkout put it.
struct Disk {
    root: PathBuf,
    listings: HashMap<PathBuf, Option<HashSet<OsString>>>,
}

impl Disk {
    fn new(root: &Path) -> Disk {
        Disk { root: root.to_path_buf(), listings: HashMap::new() }
    }

    fn lists(&mut self, folder: &Path, name: &std::ffi::OsStr) -> bool {
        self.listings
            .entry(folder.to_path_buf())
            .or_insert_with(|| {
                std::fs::read_dir(folder).ok().map(|entries| entries.flatten().map(|entry| entry.file_name()).collect())
            })
            .as_ref()
            .is_some_and(|names| names.contains(name))
    }

    /// Whether `folder` lists the file `name` under another spelling of its accents, as a disk of a Mac can that spells every
    /// name its own way.
    fn lists_otherwise(&mut self, folder: &Path, name: &str) -> bool {
        use crate::same_names::{both_accents, composed, same_file};
        if name.is_ascii() || !both_accents() {
            return false;
        }
        let Some(Some(names)) = self.listings.get(folder) else { return false };
        names
            .iter()
            .filter_map(|listed| listed.to_str())
            .any(|listed| composed(listed) == composed(name) && same_file(&folder.join(listed), &folder.join(name)))
    }

    /// Whether `path` (relative, `/`) exists spelled exactly so, every folder above it a real folder. No link is
    /// followed: a link or a junction above the path says no.
    fn exact(&mut self, path: &str, want_file: bool) -> bool {
        self.walk(path, if want_file { Want::File } else { Want::Anything }).is_ok()
    }

    /// The full path of `path` when it is a plain file below real folders, each spelled exactly as the index spells
    /// it, and no component is a `.git` in any spelling the system treats alike. The reason otherwise.
    fn plain_file(&mut self, path: &str) -> Result<PathBuf, &'static str> {
        self.walk(path, Want::File)
    }

    fn walk(&mut self, path: &str, want: Want) -> Result<PathBuf, &'static str> {
        let parts: Vec<&str> = path.split('/').collect();
        let mut current = self.root.clone();
        for (at, part) in parts.iter().enumerate() {
            if part.is_empty() || matches!(*part, "." | "..") || path_rules::is_dot_git_anywhere(part) {
                return Err("a name that Git never writes");
            }
            if !self.lists(&current, std::ffi::OsStr::new(part))
                && !(want == Want::File && self.lists_otherwise(&current, part))
            {
                return Err("not spelled as the index spells it");
            }
            current.push(part);
            let last = at + 1 == parts.len();
            // one system call for each component: whether it is there, whether it is a link, and what it is
            let Ok(metadata) = current.symlink_metadata() else { return Err("missing") };
            if (!last || want == Want::File) && crate::links::is_link(&metadata) {
                return Err("a link");
            }
            if last {
                if want == Want::File && !metadata.is_file() {
                    return Err("not a plain file");
                }
            } else if !metadata.is_dir() {
                return Err("not a folder");
            }
        }
        Ok(current)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    File,
    Anything,
}

enum Rewrite {
    /// Already what Git writes.
    Same,
    Done,
    /// Not touched: it is not the file the checkout wrote.
    Kept,
    Failed,
}

/// Rewrites `file` to `expected` when, and only when, the handle opened on it (a link is not followed) is a plain file
/// whose size and time are those the checkout recorded: it is still exactly what libgit2 wrote there.
fn rewrite(file: &Path, written: &Stat, expected: &[u8]) -> Rewrite {
    use std::io::{Read, Seek, Write};
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link at the path is opened itself, not what it points to
        options.custom_flags(0x0020_0000);
    }
    let Ok(mut handle) = options.open(file) else { return Rewrite::Failed };
    let Ok(metadata) = handle.metadata() else { return Rewrite::Failed };
    if !metadata.is_file() {
        return Rewrite::Kept;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // the path itself must be the file that was opened: a link would give the inode of its target
        match file.symlink_metadata() {
            Ok(path_meta) if path_meta.dev() == metadata.dev() && path_meta.ino() == metadata.ino() => {}
            _ => return Rewrite::Kept,
        }
    }
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| (since.as_secs() as i32, since.subsec_nanos()));
    if crate::native_write::size_in_the_index(metadata.len()) != written.size
        || modified != Some((written.seconds, written.nanos))
    {
        return Rewrite::Kept;
    }
    let mut current = Vec::new();
    if handle.read_to_end(&mut current).is_err() {
        return Rewrite::Failed;
    }
    if current == expected {
        return Rewrite::Same;
    }
    inject_rewrite_panic(1);
    // A panic after the file was emptied must not leave it empty (the redo on the calling thread would find a changed file and
    // keep it): the content is put back before the panic goes on.
    let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        handle.set_len(0).and_then(|()| handle.seek(std::io::SeekFrom::Start(0))).and_then(|_| {
            inject_rewrite_panic(2);
            let half = expected.len() / 2;
            handle.write_all(&expected[..half])?;
            inject_rewrite_panic(3);
            handle.write_all(&expected[half..])?;
            handle.flush()
        })
    }));
    match attempt {
        Ok(done) => {
            if done.and(crate::written::close(handle, file)).is_ok() {
                Rewrite::Done
            } else {
                Rewrite::Failed
            }
        }
        Err(payload) => {
            // whatever part of `expected` was written, the file becomes exactly `current` again (emptied first, so a longer
            // tail cannot remain)
            let _ = handle
                .set_len(0)
                .and_then(|()| handle.seek(std::io::SeekFrom::Start(0)))
                .and_then(|_| handle.write_all(&current))
                .and_then(|()| handle.flush());
            // and its time too: the redo recognises a file by the size and time the checkout recorded
            if let Ok(time) = metadata.modified() {
                let _ = handle.set_modified(time);
            }
            std::panic::resume_unwind(payload)
        }
    }
}

/// Tests: 1 makes a helper thread panic inside `rewrite` before the file is touched, 2 after it was emptied, 3 after half of the new content was written.
static REWRITE_PANIC: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[doc(hidden)]
pub fn set_clone_rewrite_panic_for_tests(at: u8) {
    REWRITE_PANIC.store(at, std::sync::atomic::Ordering::SeqCst);
}

fn inject_rewrite_panic(at: u8) {
    // only the helper threads of the pass (they have no name): the calling thread redoes what they lost
    if REWRITE_PANIC.load(std::sync::atomic::Ordering::SeqCst) == at && std::thread::current().name().is_none() {
        panic!("a rewrite of the attribute pass panicked (test)");
    }
}

/// The paths (files, links and submodules) of HEAD's tree: what the repository holds, whether or not the checkout could
/// write every one of them.
fn tree_paths(repo: &Repository) -> Result<Vec<String>, git2::Error> {
    let mut paths = Vec::new();
    let head = match repo.head() {
        Err(error) if matches!(error.code(), git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound) => {
            return Ok(paths);
        }
        head => head?,
    };
    head.peel_to_tree()?.walk(git2::TreeWalkMode::PreOrder, |folder, entry| {
        if entry.kind() != Some(git2::ObjectType::Tree) {
            paths.push(format!("{folder}{}", String::from_utf8_lossy(entry.name_bytes())));
        }
        git2::TreeWalkResult::Ok
    })?;
    Ok(paths)
}

/// Git's clone warning for paths that differ only in capitals, on a disk that cannot hold both: one line naming each
/// group. Nothing is said on a disk that holds them all.
fn collision_notice(entries: &[String], disk: &mut Disk) -> Option<String> {
    let mut groups: HashMap<String, Vec<(String, bool)>> = HashMap::new();
    for path in entries {
        let mut prefix = String::new();
        let parts: Vec<&str> = path.split('/').collect();
        for (at, part) in parts.iter().enumerate() {
            if at > 0 {
                prefix.push('/');
            }
            prefix.push_str(part);
            let is_entry = at + 1 == parts.len();
            let spellings = groups.entry(prefix.to_lowercase()).or_default();
            if !spellings.iter().any(|(spelling, entry_flag)| *spelling == prefix && *entry_flag == is_entry) {
                spellings.push((prefix.clone(), is_entry));
            }
        }
    }
    let mut collided: Vec<String> = Vec::new();
    for spellings in groups.values() {
        let distinct: HashSet<&str> = spellings.iter().map(|(spelling, _)| spelling.as_str()).collect();
        let has_entry = spellings.iter().any(|(_, is_entry)| *is_entry);
        let kinds_differ =
            spellings.iter().any(|(_, is_entry)| *is_entry) && spellings.iter().any(|(_, is_entry)| !*is_entry);
        let entries_clash = spellings.iter().filter(|(_, is_entry)| *is_entry).count() > 1;
        if !(has_entry && distinct.len() > 1 && (kinds_differ || entries_clash)) {
            continue;
        }
        // only where the disk really lost one of them
        if spellings.iter().all(|(spelling, is_entry)| disk.exact(spelling, false) || !*is_entry) {
            continue;
        }
        for (spelling, is_entry) in spellings {
            if *is_entry {
                collided.push(spelling.clone());
            } else {
                let below = format!("{spelling}/");
                collided.extend(entries.iter().filter(|path| path.starts_with(&below)).take(1).cloned());
            }
        }
    }
    if collided.is_empty() {
        return None;
    }
    collided.sort();
    collided.dedup();
    Some(format!(
        "{} differ only in capitals, so this file system holds only one of each group{}: the others are not in the \
         working folder.",
        count_of_files(collided.len()),
        names(collided.iter().map(|text| text.as_str()))
    ))
}

/// The index entry of `path` with the size and times of the file as it is now, so the status does not see a change.
fn refresh_stat(index: &mut git2::Index, path: &str, file: &Path) -> bool {
    let Some(entry) = index.get_path(Path::new(path), 0) else { return false };
    let Ok(metadata) = std::fs::metadata(file) else { return false };
    let updated = IndexEntry {
        mode: entry.mode,
        flags: entry.flags,
        flags_extended: entry.flags_extended,
        path: entry.path,
        ..crate::native_write::index_txn::stat_entry(&metadata, entry.id)
    };
    index.add(&updated).is_ok()
}

fn count_of_files(count: usize) -> String {
    if count == 1 { "1 file".to_string() } else { format!("{count} files") }
}

/// ` (a, b, c and 2 more)` for the first names of a list.
fn names<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = items.collect();
    let shown: Vec<&str> = all.iter().take(NAMED).copied().collect();
    let more = all.len().saturating_sub(NAMED);
    let list = shown.join(", ");
    if more > 0 { format!(" ({list} and {more} more)") } else { format!(" ({list})") }
}

/// The setting that leaves each of `left` out of the download of large files.
fn left_out(repo: &Repository, left: &[Left]) -> Vec<Option<By>> {
    let list = || LeftOut::here(repo, &repo.config().ok()?.snapshot().ok()?).ok();
    let list = if left.iter().any(Left::is_large) { list() } else { None };
    left.iter().map(|file| list.as_ref().filter(|_| file.is_large())?.by(&file.path).ok()?).collect()
}

/// The lines about files left as stored: Git LFS first, then other filters, then encodings. `out` is [`left_out`]'s.
fn left_notice(left: &[Left], out: &[Option<By>]) -> Vec<String> {
    let mut lines = Vec::new();
    let large = left.iter().zip(out).filter(|(file, _)| file.is_large());
    let lfs: Vec<&Left> = large.filter(|(_, out)| out.is_none()).map(|(file, _)| file).collect();
    let filters: Vec<&Left> = left.iter().filter(|file| file.attribute == "filter" && file.value != "lfs").collect();
    let encoded: Vec<&Left> = left.iter().filter(|file| file.attribute == "working-tree-encoding").collect();
    if !lfs.is_empty() {
        lines.push(format!(
            "{} {} Git LFS{}: their content was not downloaded, so they hold the small pointer files Git LFS stores in \
             the repository. To get it, use “Download LFS files”.",
            count_of_files(lfs.len()),
            if lfs.len() == 1 { "uses" } else { "use" },
            names(lfs.iter().map(|file| file.path.as_str()))
        ));
    }
    // (the person knows the settings of their own)
    let theirs: Vec<By> = out.iter().flatten().filter(|by| by.is_the_repositorys).copied().collect();
    let said = lfs::left_out::said(&theirs).into_iter();
    lines.extend(said.map(|said| format!("{said}: only the Git LFS pointer is there.")));
    if !filters.is_empty() {
        lines.push(format!(
            "{} {} set to be changed by a filter{}: written as stored, without the filter.",
            count_of_files(filters.len()),
            if filters.len() == 1 { "is" } else { "are" },
            names(filters.iter().map(|file| file.path.as_str()))
        ));
    }
    if !encoded.is_empty() {
        lines.push(format!(
            "{} {} a working-tree-encoding{}: written as stored, not converted to it.",
            count_of_files(encoded.len()),
            if encoded.len() == 1 { "has" } else { "have" },
            names(encoded.iter().map(|file| file.path.as_str()))
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_list_the_first_three_and_count_the_rest() {
        assert_eq!(names(["a", "b"].into_iter()), " (a, b)");
        assert_eq!(names(["a", "b", "c", "d", "e"].into_iter()), " (a, b, c and 2 more)");
    }

    #[test]
    fn a_tree_that_makes_a_link_is_ours_on_windows() {
        for bits in 0..16u8 {
            let [asked_for, one_name, windows, makes_links] = [1, 2, 4, 8].map(|bit| bits & bit != 0);
            let facts = Facts { asked_for, one_name, windows, makes_links };
            // the only two where nobody else may write
            let expected = matches!((one_name, windows, makes_links), (true, ..) | (_, true, true));
            assert_eq!(facts.only_ours(), expected, "{facts:?}");
            assert_eq!(facts.are_ours(), expected || asked_for, "{facts:?}");
        }
    }

    #[test]
    fn a_link_is_found_in_any_folder_of_a_tree() {
        let folder = std::env::temp_dir().join(format!("simplegit-clone-links-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&folder).unwrap();
        let blob = repo.blob(b"x").unwrap();
        let tree = |entries: &[(&str, git2::Oid, i32)]| {
            let mut builder = repo.treebuilder(None).unwrap();
            for (name, id, mode) in entries {
                builder.insert(name, *id, *mode).unwrap();
            }
            builder.write().unwrap()
        };
        const FILE: i32 = 0o100644;
        const FOLDER: i32 = 0o040000;
        let first = |id| first_link(&repo, &repo.find_tree(id).unwrap()).unwrap();
        let plain = tree(&[("120000", blob, FILE), ("run", blob, 0o100755), ("sub", blob, 0o160000)]);
        assert_eq!(first(plain), None);
        let deep = tree(&[("a", plain, FOLDER), ("b", plain, FOLDER), ("z", tree(&[("l", blob, 0o120000)]), FOLDER)]);
        assert_eq!(first(deep).as_deref(), Some("z/l"));
        assert_eq!(first(tree(&[("top", blob, 0o120000), ("z", deep, FOLDER)])).as_deref(), Some("top"));
        drop(repo);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The names are compared after a clone: a folder that cannot be read is not one without files.
    #[test]
    fn the_names_of_a_tree_are_all_or_an_error() {
        let folder = std::env::temp_dir().join(format!("simplegit-clone-names-{}", crate::revisions::unique_name()));
        let repo = Repository::init(&folder).unwrap();
        assert_eq!(tree_paths(&repo).unwrap(), [""; 0], "no commit yet");
        let tree = |name: &str, id: git2::Oid, mode: i32| {
            let mut builder = repo.treebuilder(None).unwrap();
            builder.insert(name, id, mode).unwrap();
            builder.write().unwrap()
        };
        let inner = tree("file", repo.blob(b"x").unwrap(), 0o100644);
        let root = repo.find_tree(tree("folder", inner, 0o040000)).unwrap();
        let person = git2::Signature::new("P", "p@example.com", &git2::Time::new(1_000_000_000, 0)).unwrap();
        repo.commit(Some("HEAD"), &person, &person, "m", &root, &[]).unwrap();
        assert_eq!(tree_paths(&repo).unwrap(), ["folder/file"]);
        let name = inner.to_string();
        std::fs::remove_file(repo.path().join("objects").join(&name[..2]).join(&name[2..])).unwrap();
        let again = Repository::open(&folder).unwrap();
        let error = tree_paths(&again).unwrap_err();
        assert!(error.message().contains(&name), "{error}");
        drop((again, root));
        drop(repo);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_notice_says_for_git_lfs_that_the_content_was_not_downloaded() {
        let left = vec![
            Left { path: "big.bin".into(), attribute: "filter", value: "lfs".into() },
            Left { path: "x.txt".into(), attribute: "working-tree-encoding", value: "utf-16".into() },
            Left { path: "y.txt".into(), attribute: "filter", value: "mine".into() },
        ];
        let lines = left_notice(&left, &[None; 3]);
        assert_eq!(lines.len(), 3);
        assert!(
            lines[0].starts_with("1 file uses Git LFS (big.bin): their content was not downloaded"),
            "{}",
            lines[0]
        );
        assert!(lines[1].contains("filter (y.txt)"), "{}", lines[1]);
        assert!(lines[2].contains("working-tree-encoding (x.txt)"), "{}", lines[2]);
    }
}

#[cfg(test)]
mod safety_tests {
    //! The rewrite must never write outside the clone, below `.git`, or through a link, and only into the file the
    //! checkout wrote. Each test builds the state a hostile repository leaves after the checkout (a link or junction
    //! where a folder was) and runs the pass.

    use super::*;

    fn root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("simplegit-clonefiles-{name}-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn engine() -> Git {
        // as every other library test: libgit2's search paths are process-wide, and the first test to use them decides, so
        // the private test environment (HOME and the others of `tests/common`) is set up before the engine reads them
        crate::index_tests::common::git_executable();
        Git::native(Vec::new())
    }

    /// A repository whose files are written the way a checkout writes them (LF, nothing converted) although the
    /// attributes ask for CRLF: the pass has work to do on every `.txt`.
    fn clone_like(folder: &Path, files: &[&str]) -> Repository {
        let repo = Repository::init(folder).unwrap();
        let mut config = repo.config().unwrap();
        config.set_bool("core.autocrlf", false).unwrap();
        std::fs::write(folder.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
        for file in files {
            let path = folder.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "one\ntwo\n").unwrap();
        }
        let mut index = repo.index().unwrap();
        index.add_all(["*"], git2::IndexAddOption::DEFAULT, None).unwrap();
        index.write().unwrap();
        repo
    }

    /// A junction (Windows) or a symbolic link (elsewhere) at `link` that points to the folder `target`.
    fn link_folder(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link.to_string_lossy().replace('/', "\\"))
                .arg(target.to_string_lossy().replace('/', "\\"))
                .output()
                .is_ok_and(|output| output.status.success())
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    /// Replaces the real folder `folder` by a link to `target`.
    fn replace_by_link(folder: &Path, target: &Path) {
        std::fs::remove_dir_all(folder).unwrap();
        assert!(link_folder(folder, target), "the system makes no link here");
    }

    fn unlink(folder: &Path) {
        // a junction goes away with remove_dir, a symbolic link to a folder too on Windows, a link elsewhere with remove_file
        if std::fs::remove_dir(folder).is_err() {
            let _ = std::fs::remove_file(folder);
        }
    }

    #[test]
    fn a_plain_checkout_is_rewritten() {
        crate::network_stage::in_own_process(
            "network_clone_files::safety_tests::a_plain_checkout_is_rewritten",
            body_a_plain_checkout_is_rewritten,
        );
    }

    fn body_a_plain_checkout_is_rewritten() {
        let base = root("plain");
        let clone = base.join("clone");
        let repo = clone_like(&clone, &["a/victim.txt", "top.txt"]);
        // a refusal of the pass (another engine's search paths, an unreadable setting) is a notice, not a failure: the test
        // says it first, so a clash shows its reason instead of LF where CRLF is expected
        let notice = after_checkout(&engine(), &repo);
        assert!(notice.is_empty(), "the pass said: {notice:?}");
        assert_eq!(std::fs::read(clone.join("a/victim.txt")).unwrap(), b"one\r\ntwo\r\n");
        assert_eq!(std::fs::read(clone.join("top.txt")).unwrap(), b"one\r\ntwo\r\n");
        std::fs::remove_dir_all(&base).unwrap();
    }

    fn outside_is_untouched(name: &str, folder_in_clone: &str, victim: &str) {
        let base = root(name);
        let clone = base.join("clone");
        let repo = clone_like(&clone, &[victim]);
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let outside_file = outside.join(Path::new(victim).file_name().unwrap());
        std::fs::write(&outside_file, "mine\n").unwrap();
        let link = clone.join(folder_in_clone);
        replace_by_link(&link, &outside);
        let notice = after_checkout(&engine(), &repo);
        assert_eq!(std::fs::read(&outside_file).unwrap(), b"mine\n", "a file outside the clone was rewritten");
        assert!(notice.iter().any(|line| line.contains("left as the checkout wrote")), "{notice:?}");
        unlink(&link);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_link_in_place_of_a_folder_does_not_lead_the_rewrite_outside() {
        crate::network_stage::in_own_process(
            "network_clone_files::safety_tests::a_link_in_place_of_a_folder_does_not_lead_the_rewrite_outside",
            body_a_link_in_place_of_a_folder_does_not_lead_the_rewrite_outside,
        );
    }

    fn body_a_link_in_place_of_a_folder_does_not_lead_the_rewrite_outside() {
        outside_is_untouched("outside", "a", "a/victim.txt");
    }

    #[test]
    fn the_same_through_a_nested_folder() {
        crate::network_stage::in_own_process(
            "network_clone_files::safety_tests::the_same_through_a_nested_folder",
            body_the_same_through_a_nested_folder,
        );
    }

    fn body_the_same_through_a_nested_folder() {
        outside_is_untouched("nested", "x/a", "x/a/victim.txt");
    }

    #[test]
    fn a_link_to_the_git_folder_does_not_lead_the_rewrite_into_it() {
        crate::network_stage::in_own_process(
            "network_clone_files::safety_tests::a_link_to_the_git_folder_does_not_lead_the_rewrite_into_it",
            body_a_link_to_the_git_folder_does_not_lead_the_rewrite_into_it,
        );
    }

    fn body_a_link_to_the_git_folder_does_not_lead_the_rewrite_into_it() {
        let base = root("dotgit");
        let clone = base.join("clone");
        let repo = clone_like(&clone, &["a/config.txt"]);
        let config = clone.join(".git").join("config.txt");
        std::fs::write(&config, "[core]\n\thooksPath = none\n").unwrap();
        let before = std::fs::read(&config).unwrap();
        let link = clone.join("a");
        replace_by_link(&link, &clone.join(".git"));
        after_checkout(&engine(), &repo);
        assert_eq!(std::fs::read(&config).unwrap(), before, "a file below .git was rewritten");
        unlink(&link);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_the_checkout_did_not_write_is_left_alone() {
        crate::network_stage::in_own_process(
            "network_clone_files::safety_tests::a_file_the_checkout_did_not_write_is_left_alone",
            body_a_file_the_checkout_did_not_write_is_left_alone,
        );
    }

    fn body_a_file_the_checkout_did_not_write_is_left_alone() {
        let base = root("changed");
        let clone = base.join("clone");
        let repo = clone_like(&clone, &["a.txt"]);
        // somebody else changed it after the checkout (size and time differ from the index)
        std::fs::write(clone.join("a.txt"), "changed meanwhile\n").unwrap();
        let notice = after_checkout(&engine(), &repo);
        assert_eq!(std::fs::read(clone.join("a.txt")).unwrap(), b"changed meanwhile\n");
        assert!(notice.iter().any(|line| line.contains("left as the checkout wrote")), "{notice:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// A disk that lists a file under its own spelling of the accents: the file is found by the name of the index.
    #[cfg(unix)]
    #[test]
    fn a_file_that_is_listed_in_another_spelling_is_found() {
        if !crate::same_names::has_a_made_up_disk() {
            return;
        }
        let folder = std::env::temp_dir().join(format!("sgd-listed-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(folder.join("in")).unwrap();
        // (one file under both names)
        std::fs::write(folder.join("in/file.e\u{301}"), "x").unwrap();
        std::fs::hard_link(folder.join("in/file.e\u{301}"), folder.join("in/file.\u{e9}")).unwrap();
        std::fs::write(folder.join("in/two.e\u{301}"), "x").unwrap();
        std::fs::write(folder.join("in/two.\u{e9}"), "x").unwrap();
        let mut disk = Disk::new(&folder);
        disk.lists(&folder.join("in"), std::ffi::OsStr::new(""));
        let names = disk.listings.get_mut(&folder.join("in")).unwrap().as_mut().unwrap();
        names.retain(|name| !name.to_str().unwrap().contains('\u{e9}'));
        assert!(disk.plain_file("in/file.\u{e9}").is_err());
        crate::same_names::AS_A_MAC.set(true);
        assert!(disk.plain_file("in/file.\u{e9}").is_ok());
        assert!(disk.plain_file("in/two.\u{e9}").is_err(), "another file");
        assert!(!disk.exact("in/file.\u{e9}", false), "what is said of names that clash asks for the listed one");
        crate::same_names::AS_A_MAC.set(false);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn no_name_for_dot_git_is_ever_written() {
        let mut disk = Disk::new(Path::new("."));
        for refused in
            [".git/config", "a/.GIT/config", "a/git~1/x", ".git./x", ".g\u{200c}it/x", ".git::$INDEX_ALLOCATION/x"]
        {
            assert!(disk.plain_file(refused).is_err(), "{refused}");
        }
    }
}
