//! The threads of a write read and write objects through a store of their own, which knows no setting: what it finds, and what
//! is said of an object that is not there, is what Git finds. Everything runs beside Git, with SHA-1 and with SHA-256 names, and
//! with so many files that threads take part (`set_workers`, where a step would begin alone).
//!
//! Settings that change in the middle of a switch change nothing in it: they were read at the beginning, as Git reads them.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::index_txn::set_before_lock_hook;
use sgd_core::native_write::worktree_writer::set_workers;
use sgd_core::*;
use std::cell::Cell;
use std::path::Path;
use support::*;

const MANY: usize = 300;

fn files(at: &Path, text: impl Fn(usize) -> String) {
    for n in 0..MANY {
        write(at, &format!("d{}/f{n}.txt", n % 20), &text(n));
    }
}

fn commit_all(at: &Path, message: &str) {
    git_ok(at, &["add", "-A"]);
    git_dated_ok(at, T0, &["commit", "-q", "-m", message]);
}

/// `main` and `many` differ in every file, `theirs` in another line of each.
fn history(at: &Path) {
    std::fs::create_dir_all(at).unwrap();
    git_ok(at, &["init", "-q", "--initial-branch=main"]);
    git_ok(at, &["config", "uploadpack.allowFilter", "true"]);
    git_ok(at, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    let middle = "a\nb\nc\nd\ne\n";
    files(at, |n| format!("first {n}\n{middle}last {n}\n"));
    commit_all(at, "main");
    git_ok(at, &["switch", "-q", "-c", "many"]);
    files(at, |n| format!("many {n}\n{middle}last {n}\n"));
    commit_all(at, "many");
    git_ok(at, &["switch", "-q", "-c", "theirs", "main"]);
    files(at, |n| format!("first {n}\n{middle}theirs {n}\n"));
    commit_all(at, "theirs");
    git_ok(at, &["switch", "-q", "main"]);
}

/// The two checkouts of one row, each made by the same Git commands.
fn pair(sandbox: &Sandbox, make: impl Fn(&Path)) -> Pair {
    let pair = Pair { git: sandbox.path("git"), native: sandbox.path("native") };
    pair.both(|at| {
        make(at);
        git_ok(at, &["config", "core.autocrlf", "false"]);
        git_ok(at, &["config", "user.name", COMMITTER.0]);
        git_ok(at, &["config", "user.email", COMMITTER.1]);
    });
    pair
}

fn clone_of(from: &Path, args: &[&str], at: &Path) {
    let (from, to) = (from.display().to_string(), at.display().to_string());
    git_ok(from.as_ref(), &[&["clone", "-q"], args, &[&from, &to]].concat());
    for branch in ["many", "theirs"] {
        git_ok(at, &["branch", "-q", branch, &format!("origin/{branch}")]);
    }
}

/// What Git says of the checkout, and what is in its files.
fn state(at: &Path) -> String {
    let mut out = String::new();
    for args in [
        &["symbolic-ref", "HEAD"][..],
        &["for-each-ref", "refs/heads"],
        &["log", "--format=%H %T %P", "-3"],
        &["ls-files", "-s"],
        &["status", "--porcelain=v2"],
    ] {
        out += &git_ok(at, args);
    }
    git_ok(at, &["fsck", "--no-dangling"]);
    out + &worktree_files(at)
}

#[track_caller]
fn assert_alike(pair: &Pair, what: &str) {
    let (git, ours) = (state(&pair.git), state(&pair.native));
    assert!(git == ours, "{what}: Git's\n{git}\nand ours\n{ours}");
}

/// Every write with threads, beside Git.
fn every_write(pair: &Pair, what: &str) {
    let (git, here, cancel) = (native_dated(T0 + 100), pair.location(), Cancel::new());
    let of_git = |args: &[&str]| git_dated_ok(&pair.git, T0 + 100, args);
    set_workers(Some(4));
    of_git(&["switch", "-q", "many"]);
    git.switch(&here, "many", None, &cancel).unwrap();
    assert_alike(pair, &format!("{what}: switch"));
    of_git(&["switch", "-q", "main"]);
    git.switch(&here, "main", None, &cancel).unwrap();

    // (the content of the merge is new: it is written first, and then read by the threads)
    of_git(&["merge", "-q", "--no-edit", "-m", "Merge branch 'theirs'", "theirs"]);
    git.merge_branch(&here, "main", &head_id(&pair.native), "theirs", None, &cancel).unwrap();
    assert_alike(pair, &format!("{what}: fast-forward"));
    of_git(&["merge", "-q", "--no-edit", "many"]);
    git.merge_branch(&here, "main", &head_id(&pair.native), "many", None, &cancel).unwrap();
    assert_alike(pair, &format!("{what}: merge"));

    // (the index has a CR, so that `core.autocrlf=input` looks at its content, in the thread, and leaves the CRs)
    pair.both(|at| {
        files(at, |n| format!("windows {n}\r\n"));
        git_ok(at, &["add", "-A"]);
        files(at, |n| format!("windows {n}\r\nagain\r\n"));
        git_ok(at, &["config", "core.autocrlf", "input"]);
    });
    of_git(&["add", "-A"]);
    git.stage(&here, &git.status(&here).unwrap().changes).unwrap();
    assert_alike(pair, &format!("{what}: stage"));
    of_git(&["commit", "-q", "-m", "windows"]);
    git.commit(&here, "windows", None, None, &cancel).unwrap();
    assert_alike(pair, &format!("{what}: commit"));
    set_workers(None);
}

#[test]
fn a_thread_finds_the_objects_of_every_alternate() {
    let sandbox = Sandbox::new("alternates");
    let source = sandbox.path("source");
    history(&source);
    every_write(&pair(&sandbox, |at| clone_of(&source, &["--shared"], at)), "one alternate");

    let sandbox = Sandbox::new("levels");
    let source = sandbox.path("source");
    history(&source);
    let levels = |at: &Path| {
        let name = at.file_name().unwrap().to_string_lossy().into_owned();
        let mut from = source.clone();
        for level in 1..=3 {
            let next = sandbox.path(&format!("{name}-{level}"));
            clone_of(&from, &["--shared"], &next);
            from = next;
        }
        clone_of(&from, &["--shared"], at);
    };
    every_write(&pair(&sandbox, levels), "four levels");

    let sandbox = Sandbox::new("relative");
    let source = sandbox.path("source");
    history(&source);
    let relative = |at: &Path| {
        clone_of(&source, &["--shared"], at);
        std::fs::write(at.join(".git/objects/info/alternates"), "../".repeat(3) + "source/.git/objects\n").unwrap();
    };
    every_write(&pair(&sandbox, relative), "a relative path");
}

/// A linked worktree has the store of its repository, and two checkouts that share all objects by hard links or packs their own.
#[test]
fn a_thread_finds_the_objects_that_a_neighbour_shares() {
    let sandbox = Sandbox::new("linked");
    let source = sandbox.path("source");
    history(&source);
    let linked = |at: &Path| {
        let main = at.with_extension("main");
        clone_of(&source, &["--shared"], &main);
        git_ok(&main, &["switch", "-q", "-c", "elsewhere"]);
        git_ok(&main, &["worktree", "add", "-q", &at.display().to_string(), "main"]);
    };
    let pair = pair(&sandbox, linked);
    every_write(&pair, "a linked worktree");
}

/// The variables with other folders of objects reach Git only from a shell; the app has never followed them.
#[test]
fn a_folder_of_objects_that_only_the_environment_names_is_not_used() {
    let sandbox = Sandbox::new("environment");
    let (source, at) = (sandbox.path("source"), sandbox.path("repo"));
    history(&source);
    clone_of(&source, &["--shared"], &at);
    std::fs::remove_file(at.join(".git/objects/info/alternates")).unwrap();
    let objects = source.join(".git/objects").display().to_string();
    // (the index and HEAD can be read without them)
    let answer = |variables: &[(&str, &str)]| {
        let git = native_with(variables);
        let here = git.open(&at).unwrap();
        let error = git.switch(&here, "many", None, &Cancel::new()).unwrap_err();
        format!("{error:#}")
    };
    let without = answer(&[]);
    assert_eq!(answer(&[("GIT_ALTERNATE_OBJECT_DIRECTORIES", &objects)]), without);
    assert_eq!(answer(&[("GIT_OBJECT_DIRECTORY", &objects)]), without);
}

/// The path of a loose object.
fn loose(at: &Path, id: &str) -> std::path::PathBuf {
    at.join(".git/objects").join(&id[..2]).join(&id[2..])
}

/// The names of files are the only thing in a message that depends on which thread was first.
fn first_line(error: &anyhow::Error) -> String {
    format!("{error:#}").lines().next().unwrap_or_default().to_string()
}

#[test]
fn an_object_that_is_not_there_is_named_by_whichever_thread_misses_it() {
    let sandbox = Sandbox::new("missing");
    let at = sandbox.path("repo");
    history(&at);
    git_ok(&at, &["config", "core.autocrlf", "false"]);
    let (git, here, cancel) = (native_dated(T0 + 100), location(&at), Cancel::new());
    let id = git_ok(&at, &["rev-parse", "many:d7/f207.txt"]).trim().to_string();
    let kept = std::fs::read(loose(&at, &id)).unwrap();
    let take = || {
        let _ = std::fs::remove_file(loose(&at, &id));
    };
    let put = || std::fs::write(loose(&at, &id), &kept).unwrap();
    set_workers(Some(4));

    // before the switch: nothing is changed
    take();
    let before = state_of_files(&at);
    let error = git.switch(&here, "many", None, &cancel).unwrap_err();
    assert_eq!(
        first_line(&error),
        "Simple Git Desktop can't switch branches yet: an object the move needs is not in the repository: d7/f207.txt; \
         nothing was changed."
    );
    assert_eq!(state_of_files(&at), before);

    // between the look and the writing, which is a thread's
    put();
    let file = loose(&at, &id);
    set_before_lock_hook(Some(Box::new(move || drop(std::fs::remove_file(&file)))));
    let notices = git.switch_noticing(&here, "many", None, &cancel).unwrap();
    set_before_lock_hook(None);
    assert!(!loose(&at, &id).exists());
    assert_eq!(notices, [format!("d7/f207.txt was not written (object not found - no match for id ({id}))")]);
    // (the file stays as it was and shows as changed; it can be had when the object is there again)
    put();
    assert_eq!(git_ok(&at, &["status", "--porcelain"]), " M d7/f207.txt\n");
    git_ok(&at, &["restore", "."]);
    assert_eq!(git_ok(&at, &["status", "--porcelain"]), "");
    git.switch(&here, "main", None, &cancel).unwrap();

    // the copy in the index that the line ends are decided by
    files(&at, |n| format!("windows {n}\r\n"));
    git_ok(&at, &["add", "-A"]);
    files(&at, |n| format!("windows {n}\r\nagain\r\n"));
    git_ok(&at, &["config", "core.autocrlf", "input"]);
    let changes = git.status(&here).unwrap().changes;
    let id = git_ok(&at, &["rev-parse", ":d7/f207.txt"]).trim().to_string();
    std::fs::remove_file(loose(&at, &id)).unwrap();
    let error = git.stage(&here, &changes).unwrap_err();
    assert_eq!(
        first_line(&error),
        format!("the index's copy could not be read (object not found - no match for id ({id}))")
    );
    set_workers(None);
}

fn state_of_files(at: &Path) -> String {
    git_ok(at, &["ls-files", "-s"]) + &worktree_files(at)
}

/// The blobs of a partial clone are fetched by nobody here: the answer says what kind of repository it is.
#[test]
fn a_partial_clone_that_lacks_an_object_says_so() {
    let sandbox = Sandbox::new("partial");
    let (source, at) = (sandbox.path("source"), sandbox.path("repo"));
    history(&source);
    let from =
        format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, source.display().to_string().replace('\\', "/"));
    git_ok(&sandbox.root, &["clone", "-q", "--filter=blob:none", &from, &at.display().to_string()]);
    git_ok(&at, &["branch", "-q", "many", "origin/many"]);
    let (git, here, cancel) = (native_dated(T0 + 100), location(&at), Cancel::new());
    let before = state_of_files(&at);
    set_workers(Some(4));
    let error = git.switch(&here, "many", None, &cancel).unwrap_err();
    let said = format!("{error:#}");
    println!("{said}");
    assert!(said.contains(PARTIAL), "{said}");
    assert_eq!(state_of_files(&at), before);

    // what is there is used: `main` was checked out, and Git gets the rest
    git_ok(&at, &["switch", "-q", "many"]);
    git.switch(&here, "main", None, &cancel).unwrap();
    git.switch(&here, "many", None, &cancel).unwrap();
    assert_eq!(git_ok(&at, &["status", "--porcelain"]), "");
    set_workers(None);
}
const PARTIAL: &str = "this repository is a partial clone, and a file or folder that this needs was not downloaded yet. \
                       Nothing was changed.";

/// Another program changes the settings before the index is locked or while the files are written, or has written half of them:
/// the move goes on by what was read at the beginning. (Whoever opens the repository again would read them.)
#[test]
fn settings_that_change_in_the_middle_change_nothing() {
    const CHANGES: [(&str, &str); 3] = [
        ("another line end", "[core]\n\tautocrlf = true\n\tfilemode = false\n\tsymlinks = false\n"),
        ("half a file", "[core]\n\tautocrlf = tr"),
        ("half a section", "[branch \"mai"),
    ];
    for (before_the_lock, (what, change)) in CHANGES.into_iter().flat_map(|row| [(true, row), (false, row)]) {
        let what = format!("{what}, {}", if before_the_lock { "before the lock" } else { "while files are written" });
        let sandbox = Sandbox::new("meanwhile");
        let at = sandbox.path("repo");
        history(&at);
        git_ok(&at, &["config", "core.autocrlf", "false"]);
        let config = git_dir(&at).join("config");
        let plain = std::fs::read_to_string(&config).unwrap();
        let (git, here, cancel) = (native_dated(T0 + 100), location(&at), Cancel::new());
        let changed = std::rc::Rc::new(Cell::new(false));
        let write = {
            let (changed, config, text) = (changed.clone(), config.clone(), format!("{plain}{change}"));
            move || {
                if !changed.replace(true) {
                    std::fs::write(&config, &text).unwrap();
                }
            }
        };
        let report = |_: Progress| write();
        set_workers(Some(4));
        if before_the_lock {
            set_before_lock_hook(Some(Box::new(write.clone())));
        }
        let done = git.switch(&here, "many", (!before_the_lock).then_some(&report), &cancel);
        set_before_lock_hook(None);
        set_workers(None);
        assert!(changed.get());
        std::fs::write(&config, &plain).unwrap();
        let files = worktree_files(&at);
        assert!(done.is_ok(), "{what}: {done:?}");
        assert_eq!(git_ok(&at, &["status", "--porcelain=v2", "--branch"]).lines().nth(1), Some("# branch.head many"));
        assert_eq!(git_ok(&at, &["status", "--porcelain"]), "", "{what}");
        git_ok(&at, &["checkout", "-q", "--force", "HEAD", "--", "."]);
        assert_eq!(files, worktree_files(&at), "{what}");
        assert!(!std::fs::read(at.join("d1/f1.txt")).unwrap().contains(&b'\r'), "{what}");
    }
}

/// The rules that say which files are ignored are read under the lock, and which files hold them is a setting: that of the
/// beginning, as in `git add`, also when another program names a new one or has written half of it.
#[test]
fn a_stage_ignores_by_the_settings_it_began_with() {
    let sandbox = Sandbox::new("meanwhile-stage");
    let rules = sandbox.path("rules");
    std::fs::write(&rules, "*.txt\n").unwrap();
    let named = format!("[core]\n\texcludesFile = {}\n", rules.display().to_string().replace('\\', "/"));
    for change in ["", &named, "[core]\n\texcludesFi", "[core]\n\tignorecase = perhaps\n"] {
        let sandbox = Sandbox::new("meanwhile-stage-row");
        let pair = pair(&sandbox, |at| {
            std::fs::create_dir_all(at).unwrap();
            git_ok(at, &["init", "-q", "--initial-branch=main"]);
            write(at, ".gitignore", "*.log\n");
            commit_all(at, "main");
            write(at, "new.txt", "new\n");
            write(at, "own.log", "mine\n");
        });
        let (git, here) = (native_dated(T0 + 100), location(&pair.native));
        let config = git_dir(&pair.native).join("config");
        let plain = std::fs::read_to_string(&config).unwrap();
        let changes = git.status(&here).unwrap().changes;
        assert_eq!(changes.len(), 1, "{changes:?}");
        let (file, text) = (config.clone(), format!("{plain}{change}"));
        set_before_lock_hook(Some(Box::new(move || std::fs::write(&file, &text).unwrap())));
        let done = git.stage(&here, &changes);
        set_before_lock_hook(None);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), format!("{plain}{change}"));
        std::fs::write(&config, &plain).unwrap();
        assert!(done.is_ok(), "{change}: {done:?}");
        git_ok(&pair.git, &["add", "new.txt"]);
        assert_eq!(state(&pair.native), state(&pair.git), "{change}");
        assert_eq!(git_ok(&pair.native, &["diff", "--cached", "--name-only"]), "new.txt\n", "{change}");
    }
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
