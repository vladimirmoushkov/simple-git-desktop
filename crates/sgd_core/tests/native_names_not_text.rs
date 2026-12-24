//! Folders and files whose names are not UTF-8 text: a repository that has such a folder is refused when it is opened, a
//! linked worktree in one does not hide the others, and a worktree that holds such files is removed as Git removes it.
//! (Linux only: the file systems of macOS and Windows have no such names.)
#![cfg(target_os = "linux")]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Worktree;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use support::*;

/// `name` with a Latin-1 byte at its end.
fn latin(name: &Path) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(&[name.as_os_str().as_bytes(), b"\xe9"].concat()))
}

fn base(d: &Path) {
    write(d, "a.txt", "1\n");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0, &["commit", "-q", "-m", "one"]);
}

/// Git with a path among its arguments that is not text.
fn git_at(d: &Path, args: &[&str], path: &Path) {
    let out = common::command().current_dir(d).args(args).arg(path).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn new_repository(d: &Path) {
    std::fs::create_dir_all(d).unwrap();
    git_ok(d, &["init", "-q", "--initial-branch=main"]);
    git_ok(d, &["config", "user.name", "n"]);
    git_ok(d, &["config", "user.email", "e@example.com"]);
    base(d);
}

// -------------------------------------------------------------------------------------------------------------- open

/// The working folder, the Git folder and the shared Git folder: when the real path of one is not text, the open is
/// refused by name, whatever way led there. Git works in all of them.
#[test]
fn a_repository_whose_real_folder_is_not_text_is_refused_at_open() {
    let sb = Sandbox::new("not_text_open");
    let real = latin(&sb.path("real-"));
    new_repository(&real);
    let link = sb.path("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    // a linked worktree of it with a text path: its Git folder and the shared one are below `real`
    let worktree = sb.path("worktree");
    git_ok(&real, &["worktree", "add", "-q", "-b", "w", worktree.to_str().unwrap()]);
    // a repository whose Git folder alone has such a name
    let apart = sb.path("apart");
    std::fs::create_dir_all(&apart).unwrap();
    git_at(&apart, &["init", "-q", "--separate-git-dir"], &latin(&sb.path("git-")));
    std::fs::create_dir_all(real.join("sub")).unwrap();
    for (what, at, folder) in [
        ("itself", &real, "working folder"),
        ("a folder in it", &real.join("sub"), "working folder"),
        ("a link to it", &link, "working folder"),
        ("its linked worktree", &worktree, "Git folder"),
        ("a Git folder apart", &apart, "Git folder"),
    ] {
        assert!(git_try(at, &["status", "--short"]).ok(), "{what}: Git works there");
        let before = (snapshot(&real), git_files(&real));
        let error = native().open(at).expect_err(what);
        assert!(sgd_core::unsupported(&error).is_some(), "{what}: {error:#}");
        let text = error.to_string();
        assert!(text.contains(folder) && text.contains("is not UTF-8 text"), "{what}: {text}");
        assert_eq!((snapshot(&real), git_files(&real)), before, "{what}: something changed");
    }
}

/// Only the repository's own folders count: a folder inside a repository may have any name.
#[test]
fn a_repository_is_opened_from_a_folder_that_is_not_text() {
    let sb = Sandbox::new("not_text_below");
    let d = sb.path("repo");
    new_repository(&d);
    let below = latin(&d.join("sub-"));
    std::fs::create_dir_all(&below).unwrap();
    assert_eq!(native().open(&below).unwrap(), native().open(&d).unwrap());
    // and a folder that is not there is told by its own name
    let error = native().open(&latin(&sb.path("none-"))).unwrap_err().to_string();
    assert!(error.contains("does not exist"), "{error}");
}

// ------------------------------------------------------------------------------------------------------------- lists

fn named<'a>(all: &'a [Worktree], branch: &str) -> &'a Worktree {
    all.iter().find(|tree| tree.branch.as_deref() == Some(branch)).unwrap_or_else(|| panic!("{branch}: {all:#?}"))
}

/// A linked worktree that cannot be read is one row of the list, not the end of the lists; and nothing that would
/// delete it is offered or done.
#[test]
fn a_linked_worktree_that_cannot_be_read_does_not_hide_the_lists() {
    let sb = Sandbox::new("not_text_list");
    let d = sb.path("repo");
    new_repository(&d);
    let plain = sb.path("plain");
    git_ok(&d, &["worktree", "add", "-q", "-b", "plain", plain.to_str().unwrap()]);
    let odd = latin(&sb.path("odd-"));
    git_at(&d, &["worktree", "add", "-q", "-b", "odd"], &odd);
    let gone = latin(&sb.path("gone-"));
    git_at(&d, &["worktree", "add", "-q", "-b", "gone"], &gone);
    std::fs::remove_dir_all(&gone).unwrap();
    git_ok(&d, &["worktree", "add", "-q", "-b", "lines", sb.path("lines").to_str().unwrap()]);
    git_ok(&d, &["worktree", "lock", "--reason", "one\ntwo", sb.path("lines").to_str().unwrap()]);
    git_ok(&d, &["worktree", "add", "-q", "-b", "bytes", sb.path("bytes").to_str().unwrap()]);
    std::fs::write(d.join(".git/worktrees/bytes/locked"), b"caf\xe9\n").unwrap();

    let at = location(&d);
    let all = native().worktrees(&at).expect("the worktrees are listed");
    let git_lists = git_ok(&d, &["worktree", "list", "--porcelain", "-z"]).matches("worktree ").count();
    assert_eq!(all.len(), git_lists);
    assert_eq!(native().branches(&at).expect("the branches are listed").len(), 6);

    let tree = named(&all, "plain");
    assert!(!tree.is_locked && !tree.is_prunable, "{tree:?}");
    for (branch, path) in [("odd", &odd), ("gone", &gone)] {
        let tree = named(&all, branch);
        assert_eq!(&tree.path, path, "its own path, not another one");
        assert!(tree.is_locked && !tree.is_prunable && !tree.removal_pending, "{tree:?}");
        let reason = tree.lock_reason.as_deref().unwrap();
        assert!(reason.contains("not UTF-8 text"), "{reason}");
        assert_eq!(reason.contains("its folder is missing"), branch == "gone", "{reason}");
    }
    assert_eq!(named(&all, "lines").lock_reason.as_deref(), Some("one\ntwo"));
    assert_eq!(named(&all, "bytes").lock_reason.as_deref(), Some("caf\u{fffd}"));

    // whatever is asked of it is refused, and it stays as it is
    let tree = named(&all, "odd");
    let before = (snapshot(&d), snapshot(&odd));
    for force in 0..3 {
        let error = native().remove_worktree_with(&at, tree, force).expect_err("a removal").to_string();
        assert!(error.contains("not UTF-8 text"), "{error}");
    }
    native().move_worktree(&at, tree, &sb.path("moved")).expect_err("a move");
    native().unlock_worktree(&at, tree).expect_err("an unlock");
    native().open(&tree.path).expect_err("an open");
    assert_eq!((snapshot(&d), snapshot(&odd)), before);
}

/// The files of a registration that no one can read: the other worktrees are listed.
#[test]
fn a_registration_that_cannot_be_read_does_not_hide_the_lists() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new("unreadable_list");
    let d = sb.path("repo");
    new_repository(&d);
    for name in ["plain", "gitdir", "head"] {
        git_ok(&d, &["worktree", "add", "-q", "-b", name, sb.path(name).to_str().unwrap()]);
    }
    let gitdir = d.join(".git/worktrees/gitdir/gitdir");
    std::fs::set_permissions(&gitdir, std::fs::Permissions::from_mode(0o0)).unwrap();
    std::fs::write(d.join(".git/worktrees/head/HEAD"), b"ref: refs/heads/caf\xe9\n").unwrap();
    if std::fs::read(&gitdir).is_ok() {
        eprintln!("not run: this user reads every file");
        return;
    }
    let at = location(&d);
    let all = native().worktrees(&at).expect("the worktrees are listed");
    assert_eq!(all.len(), 4, "{all:#?}");
    assert_eq!(native().branches(&at).unwrap().len(), 4);
    assert!(!named(&all, "plain").is_locked);
    let unread = named(&all, "gitdir");
    assert!(unread.is_locked && !unread.is_prunable, "{unread:?}");
    let headless = all.iter().find(|tree| tree.path == sb.path("head")).unwrap();
    assert!(headless.is_locked && headless.head.is_none() && !headless.is_detached, "{headless:?}");
    let before = snapshot(&d);
    native().remove_worktree_with(&at, unread, 2).expect_err("a removal");
    assert_eq!(snapshot(&d), before);
}

// ----------------------------------------------------------------------------------------------------------- removal

/// `git worktree remove` of a worktree that holds files whose names are not text, ignored or not, with and without
/// `--force`: what is left on the disk is what Git leaves.
#[test]
fn a_worktree_that_holds_names_that_are_not_text_is_removed_as_by_git() {
    // (name, the files besides the committed ones, whether Git removes it without --force)
    let cases: [(&str, &[&[u8]], bool); 6] = [
        ("ignored by its end", &[b"n\xe9.log"], true),
        ("ignored by a one-byte wildcard", &[b"one\xe9"], true),
        ("an ignored folder", &[b"out/n\xe9/x\xe9", b"b\xe9/build/y"], true),
        ("a rule in a folder that is not text", &[b"b\xe9/build/y", b"b\xe9/keep\xe9.log"], true),
        ("two bytes where the rule has one", &[b"one\xe9\xe9"], false),
        ("not ignored", &[b"n\xe9.txt", b"m.log"], false),
    ];
    for (name, files, removed) in cases {
        let sb = Sandbox::new("not_text_remove");
        let pair = Pair::empty(&sb);
        let left = |d: &Path| {
            let folder = sb.path(&format!("{}-wt", d.file_name().unwrap().to_str().unwrap()));
            let files: Vec<bool> = files.iter().map(|file| folder.join(OsStr::from_bytes(file)).exists()).collect();
            let own = format!("{}-wt", d.file_name().unwrap().to_str().unwrap());
            let inside: Vec<String> = git_files(d).iter().map(|file| file.replace(&own, "wt")).collect();
            (folder.exists(), folder.join("a.txt").exists(), files, inside)
        };
        let remove = |d: &Path, force: u8| {
            let folder = sb.path(&format!("{}-wt", d.file_name().unwrap().to_str().unwrap()));
            if d.file_name() == Some(OsStr::new("git")) {
                let mut args = vec!["worktree", "remove"];
                args.extend(std::iter::repeat_n("--force", force.into()));
                args.push(folder.to_str().unwrap());
                git_try(d, &args).ok()
            } else {
                let at = location(d);
                let all = native().worktrees(&at).unwrap();
                let result = native().remove_worktree_with(&at, named(&all, "w"), force);
                evidence("not_text_remove", format!("{name}, force {force}: {result:?}"));
                result.is_ok()
            }
        };
        pair.both(|d| {
            write(d, ".gitignore", "*.log\none?\nout/\nbuild/\n");
            base(d);
            let folder = sb.path(&format!("{}-wt", d.file_name().unwrap().to_str().unwrap()));
            git_ok(d, &["worktree", "add", "-q", "-b", "w", folder.to_str().unwrap()]);
            for file in files {
                let file = folder.join(OsStr::from_bytes(file));
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "x\n").unwrap();
            }
        });
        assert_eq!(remove(&pair.git, 0), removed, "{name}: Git");
        assert_eq!(remove(&pair.native, 0), removed, "{name}: ours");
        assert_eq!(left(&pair.native), left(&pair.git), "{name}");
        if !removed {
            assert!(remove(&pair.git, 1) && remove(&pair.native, 1), "{name}, with --force");
            assert_eq!(left(&pair.native), left(&pair.git), "{name}, with --force");
        }
        assert!(!left(&pair.native).0, "{name}: the folder is gone");
    }
}

// ------------------------------------------------------------------------------------------------------ what is read

/// An `includeIf "hasconfig:"` whose pattern takes a byte for a byte: Git reads the included file, and so does the engine.
#[test]
fn an_include_by_a_remote_that_is_not_text_is_not_passed_over() {
    let sb = Sandbox::new("not_text_include");
    let d = sb.path("repo");
    new_repository(&d);
    std::fs::write(d.join(".git/more"), "[user]\n\temail = included@example.com\n").unwrap();
    let mut config = std::fs::read(d.join(".git/config")).unwrap();
    config.extend_from_slice(b"[remote \"origin\"]\n\turl = /srv/caf\xe9\n");
    config.extend_from_slice(b"[includeIf \"hasconfig:remote.*.url:/srv/caf?\"]\n\tpath = more\n");
    std::fs::write(d.join(".git/config"), config).unwrap();
    assert_eq!(git_ok(&d, &["config", "user.email"]).trim(), "included@example.com");
    let git = native();
    let location = git.open(&d).expect("open");
    let author = git.configured_author(Some(&location)).expect("author");
    assert_eq!(author.identity.email, "included@example.com");
}

/// A sequence that stopped without `CHERRY_PICK_HEAD`: the subjects in its list are the commits' own bytes.
#[test]
fn a_sequence_with_a_subject_that_is_not_text_is_in_progress() {
    let sb = Sandbox::new("not_text_todo");
    let d = sb.path("repo");
    new_repository(&d);
    let head = head_id(&d);
    std::fs::create_dir_all(d.join(".git/sequencer")).unwrap();
    std::fs::write(d.join(".git/sequencer/todo"), [b"pick ", head.as_bytes(), b" caf\xe9\n"].concat()).unwrap();
    std::fs::write(d.join(".git/sequencer/head"), format!("{head}\n")).unwrap();
    let said = git_ok(&d, &["status"]);
    assert!(said.contains("Cherry-pick currently in progress"), "{said}");
    let operation = native().status(&location(&d)).unwrap().operation;
    assert_eq!(operation.as_deref(), Some("Cherry-pick in progress"));
}

const CHILD: &str = "SGD_TEST_NOT_TEXT_REPOSITORY";

/// Run by the test below in a process of its own, whose environment is what the test is about.
#[test]
fn open_in_a_child_process() {
    let Some(repository) = std::env::var_os(CHILD) else { return };
    match sgd_core::Git::native([]).open(Path::new(&repository)) {
        Ok(_) => println!("CHILD opened"),
        Err(error) => println!("CHILD {error:#}"),
    }
}

/// A variable that leads to the person's configuration and is not text: Git follows it, and the engine does not work as if
/// it were not set (another name in commits, other line ends).
#[test]
fn a_configuration_variable_that_is_not_text_is_refused_by_name() {
    let sb = Sandbox::new("not_text_home");
    let d = sb.path("repo");
    new_repository(&d);
    let home = latin(&sb.path("home-"));
    std::fs::create_dir_all(home.join("git")).unwrap();
    std::fs::write(home.join(".gitconfig"), "[user]\n\tname = person\n").unwrap();
    for (name, value) in [
        ("HOME", home.clone()),
        ("XDG_CONFIG_HOME", home.clone()),
        ("GIT_CONFIG_GLOBAL", home.join(".gitconfig")),
        ("GIT_CEILING_DIRECTORIES", home.clone()),
    ] {
        let run = |odd: bool| {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", "open_in_a_child_process", "--nocapture"]).env(CHILD, &d);
            child.env_remove("GIT_CONFIG_GLOBAL").env_remove("XDG_CONFIG_HOME").env("HOME", sb.path("plain"));
            if odd {
                child.env(name, &value);
            }
            String::from_utf8_lossy(&child.output().unwrap().stdout).into_owned()
        };
        assert!(run(false).contains("CHILD opened"), "{name}: {}", run(false));
        let said = run(true);
        assert!(said.contains(&format!("the value of {name} is not UTF-8 text")), "{name}: {said}");
    }
}
