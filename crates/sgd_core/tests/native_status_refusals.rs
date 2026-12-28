//! G2 fix round, Part 2, the owner's refusals table: what the built-in engine used to refuse for the whole status or the
//! whole read now reads as Git does (sparse checkouts, `core.trustCtime`, `core.checkStat`, `core.ignoreStat`, shallow
//! clones, a symbolic branch) or says what it did differently (`status.renames=copies`, a submodule ignore rule).

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, RepositoryStatus};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!(
        "{:?}|{:?}|{}|{}|{}",
        status.head, status.branch, status.ahead, status.behind, status.submodule_content
    );
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

fn oracle_status(checkout: &Path) -> RepositoryStatus {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    oracle.status_command(&location).expect("git status")
}

fn native_status(checkout: &Path) -> RepositoryStatus {
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got = built_in.status(&location).unwrap_or_else(|error| panic!("the built-in status failed: {error:#}"));
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
    got
}

fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let got = native_status(checkout);
    assert_eq!(describe(&oracle_status(checkout)), describe(&got), "{what}");
    got
}

fn repo(sandbox: &Sandbox, files: &[(&str, &str)]) -> PathBuf {
    let path = sandbox.init("repo");
    for (name, text) in files {
        sandbox.write(&path, name, text);
    }
    run(&path, &["add", "-A"]);
    run(&path, &["commit", "--quiet", "-m", "first"]);
    path
}

/// Sparse checkouts, cone and not: the files outside are skip-worktree entries, absent from the folder and left alone.
#[test]
fn a_sparse_checkout_is_read_as_git_reads_it() {
    for (mode, folders) in [("--no-cone", "a/"), ("--cone", "a")] {
        let sandbox = Sandbox::new(&format!("g2_sparse{}", mode.len()));
        let path = repo(
            &sandbox,
            &[("a/1.txt", "one\n"), ("b/2.txt", "two\n"), ("c/d/3.txt", "three\n"), ("top.txt", "top\n")],
        );
        run(&path, &["sparse-checkout", "set", mode, folders]);
        assert!(!path.join("b").exists(), "{mode}: b is outside the sparse checkout");
        assert_same(&path, &format!("{mode}: clean"));
        sandbox.write(&path, "a/1.txt", "edited\n");
        sandbox.write(&path, "b/new.txt", "untracked outside\n");
        sandbox.write(&path, "a/new.txt", "untracked inside\n");
        assert_same(&path, &format!("{mode}: edits and untracked files in and out of the sparse checkout"));
        run(&path, &["add", "a/1.txt"]);
        // A file outside the sparse checkout that is there again: Git compares it, this read names it as unread.
        sandbox.write(&path, "top.txt", "changed top\n");
        let got = native_status(&path);
        let named: Vec<&str> = got.unread.iter().map(|u| u.path.as_str()).collect();
        if mode == "--no-cone" {
            assert_eq!(named, ["top.txt"], "{mode}: {got:?}");
        }
        let want = oracle_status(&path);
        let rows = |status: &RepositoryStatus| {
            status
                .changes
                .iter()
                .filter(|c| !named.contains(&c.path.as_str()))
                .map(|c| format!("{c:?}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(&want), rows(&got), "{mode}: a staged change as well, but for the named file");
    }
}

/// Settings that change only how Git trusts file times.
#[test]
fn the_stat_trust_settings_do_not_refuse_the_status() {
    let sandbox = Sandbox::new("g2_stat_trust");
    let path = repo(&sandbox, &[("a.txt", "one\n"), ("b.txt", "two\n"), ("c.txt", "three\n")]);
    run(&path, &["config", "core.trustctime", "false"]);
    run(&path, &["config", "core.checkstat", "minimal"]);
    run(&path, &["config", "core.ignorestat", "true"]);
    std::thread::sleep(std::time::Duration::from_millis(60));
    sandbox.write(&path, "a.txt", "edited\n");
    sandbox.write(&path, "new.txt", "new\n");
    assert_same(&path, "stat trust settings");
}

/// `status.renames=copies`: the renames are listed as Git lists them and the status says copies are not looked for.
#[test]
fn renames_copies_lists_the_renames_and_says_so() {
    let sandbox = Sandbox::new("g2_copies");
    let text: String = (0..40).map(|i| format!("line {i} of a file long enough to be recognised\n")).collect();
    let path = repo(&sandbox, &[("old.txt", &text), ("keep.txt", "k\n")]);
    run(&path, &["config", "status.renames", "copies"]);
    run(&path, &["mv", "old.txt", "new.txt"]);
    let got = assert_same(&path, "a rename with status.renames=copies");
    assert!(got.changes.iter().any(|c| c.index_code == 'R'), "{got:?}");
    assert!(got.notes.iter().any(|note| note.contains("copies")), "{:?}", got.notes);
    // Without the setting there is no note.
    run(&path, &["config", "status.renames", "true"]);
    assert!(native_status(&path).notes.is_empty());
}

fn submodule_fixture(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let library = sandbox.init("library");
    sandbox.write(&library, "lib.txt", "library\n");
    sandbox.commit(&library, "lib");
    let path = repo(sandbox, &[("a.txt", "a\n")]);
    run(
        &path,
        &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", library.to_str().unwrap(), "vendor/lib"],
    );
    run(&path, &["commit", "--quiet", "-m", "submodule"]);
    (path, library)
}

/// A submodule with an ignore rule: the row is shown and the status says that Git may leave parts of it out.
#[test]
fn a_submodule_ignore_rule_shows_the_row_with_a_note() {
    for rule in ["all", "dirty", "untracked"] {
        let sandbox = Sandbox::new(&format!("g2_sub_ignore_{rule}"));
        let (path, _) = submodule_fixture(&sandbox);
        run(&path, &["config", "submodule.vendor/lib.ignore", rule]);
        let inner = path.join("vendor/lib");
        sandbox.write(&inner, "second.txt", "second\n");
        run(&inner, &["add", "second.txt"]);
        sandbox.commit(&inner, "second");
        sandbox.write(&inner, "loose.txt", "untracked inside\n");
        let got = native_status(&path);
        assert!(got.notes.iter().any(|note| note.contains("vendor/lib")), "{rule}: {:?}", got.notes);
        assert!(
            got.changes.iter().any(|c| c.path == "vendor/lib" && c.is_submodule && c.commit_moved),
            "{rule}: {got:?}"
        );
    }
}

/// Without a rule there is no note, and the answer is Git's.
#[test]
fn a_submodule_without_a_rule_has_no_note_and_git_s_rows() {
    let sandbox = Sandbox::new("g2_sub_plain");
    let (path, _) = submodule_fixture(&sandbox);
    let inner = path.join("vendor/lib");
    sandbox.write(&inner, "loose.txt", "untracked inside\n");
    let got = assert_same(&path, "a submodule with an untracked file inside");
    assert!(got.notes.is_empty(), "{:?}", got.notes);
}

/// A shallow clone: its status, its History and its stash list are read.
#[test]
fn a_shallow_clone_is_read_and_so_is_its_stash_list() {
    let sandbox = Sandbox::new("g2_shallow");
    let origin = repo(&sandbox, &[("a.txt", "one\n")]);
    for i in 2..=3 {
        sandbox.write(&origin, "a.txt", &format!("version {i}\n"));
        sandbox.commit(&origin, &format!("commit {i}"));
    }
    let clone = sandbox.path(&["shallow"]);
    run(
        &sandbox.root,
        &[
            "clone",
            "--quiet",
            "--depth",
            "1",
            &format!("file:///{}", origin.display().to_string().replace('\\', "/").trim_start_matches('/')),
            clone.to_str().unwrap(),
        ],
    );
    assert!(clone.join(".git/shallow").exists(), "the fixture is shallow");
    sandbox.write(&clone, "a.txt", "stashed change\n");
    run(&clone, &["stash", "push", "--quiet", "-m", "saved work"]);
    sandbox.write(&clone, "a.txt", "working change\n");
    assert_same(&clone, "the status of a shallow clone");
    let built_in = native();
    let location = built_in.open(&clone).expect("open");
    let stashes = built_in.stashes(&location).expect("the stash list of a shallow clone");
    assert_eq!(stashes.len(), 1, "{stashes:?}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// A symbolic local branch is left out of the lists, nothing else: a worktree whose recorded path is relative is there too.
#[test]
fn a_symbolic_branch_is_skipped_alone_and_a_relative_worktree_is_listed() {
    let sandbox = Sandbox::new("g2_inventory_skips");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    run(&path, &["branch", "feature"]);
    run(&path, &["symbolic-ref", "refs/heads/alias", "refs/heads/feature"]);
    let linked = sandbox.path(&["linked"]);
    run(&path, &["worktree", "add", "--quiet", linked.to_str().unwrap(), "feature"]);
    let other = sandbox.path(&["other"]);
    run(&path, &["worktree", "add", "--quiet", "-b", "second", other.to_str().unwrap()]);
    let gitdir = path.join(".git/worktrees/other/gitdir");
    std::fs::write(&gitdir, "../../../../other/.git\n").unwrap();
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let inventory = built_in.read_inventory(&location, None).expect("the inventory");
    let branches: Vec<&str> = inventory.branches.iter().map(|b| b.name.as_str()).collect();
    assert!(branches.contains(&"main") || branches.contains(&"master"), "{branches:?}");
    assert!(branches.contains(&"feature") && !branches.contains(&"alias"), "{branches:?}");
    let gits = run(&path, &["worktree", "list", "--porcelain"]);
    let gits = gits.lines().filter_map(|line| line.strip_prefix("worktree ")).map(PathBuf::from);
    let real = |folders: Vec<PathBuf>| folders.iter().map(|folder| folder.canonicalize().unwrap()).collect::<Vec<_>>();
    let listed = real(inventory.worktrees.iter().map(|tree| tree.path.clone()).collect());
    assert_eq!(listed, real(gits.collect()));
    assert_eq!(listed.len(), 3, "{listed:?}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// A `.gitmodules` that is no configuration (here a path with `\`, as a person on Windows types it): `git status` stops
/// at it, and the refusal says which file it is.
#[test]
fn a_broken_gitmodules_is_named_by_the_refusal() {
    let sandbox = Sandbox::new("g2_broken_gitmodules");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    let library = path.join("library");
    run(&path, &["clone", "--quiet", ".", "library"]);
    let id = run(&library, &["rev-parse", "HEAD"]);
    run(&path, &["update-index", "--add", "--cacheinfo", &format!("160000,{},library", id.trim())]);
    let modules = |url: &str| format!("[submodule \"library\"]\n\tpath = library\n\turl = {url}\n");
    std::fs::write(path.join(".gitmodules"), modules("D:/work/library")).unwrap();
    assert_same(&path, "a submodule");
    // (the last one is a mistake libgit2 gives the line of itself)
    for (url, line) in [("D:\\work\\library", 3), ("https://u:sec\\ret@example.invalid/x", 3), ("x\n[secret", 4)] {
        std::fs::write(path.join(".gitmodules"), modules(url)).unwrap();
        let mut git = common::command();
        let theirs = git.args(["status", "--porcelain"]).current_dir(&path).output().unwrap();
        let said = String::from_utf8_lossy(&theirs.stderr);
        assert!(!theirs.status.success() && said.contains(&format!("line {line} in file")), "{said}");
        let built_in = native();
        let error = built_in.status(&built_in.open(&path).unwrap()).expect_err("a broken .gitmodules").to_string();
        assert!(error.contains(&format!(".gitmodules has a mistake in it, line {line}")), "{error}");
        assert!(!error.contains("ret") && !error.contains("work"), "{error}");
    }
}

/// One that cannot be read does not stop the status, as in Git (which warns).
#[cfg(unix)]
#[test]
fn a_gitmodules_that_cannot_be_read_does_not_stop_the_status() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("g2_unread_gitmodules");
    let path = repo(&sandbox, &[("a.txt", "one\n")]);
    run(&path, &["clone", "--quiet", ".", "library"]);
    let id = run(&path.join("library"), &["rev-parse", "HEAD"]);
    run(&path, &["update-index", "--add", "--cacheinfo", &format!("160000,{},library", id.trim())]);
    let modules = path.join(".gitmodules");
    std::fs::write(&modules, "[submodule \"library\"]\n\tpath = library\n\turl = ./library\n").unwrap();
    std::fs::set_permissions(&modules, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&modules).is_ok() {
        println!("not run: this account reads every file");
        return;
    }
    assert_same(&path, "an unreadable .gitmodules");
    std::fs::set_permissions(&modules, std::fs::Permissions::from_mode(0o644)).unwrap();
}
