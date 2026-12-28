//! The built-in engine has no command route: a read that has two routes (in-process, then a Git program) and whose
//! in-process answer declines is `Unsupported` with that reason, and no Git program is asked for (no attempt is
//! recorded). Each case below is one such read, set up so the in-process answer declines.
//!
//! The same reads answer in-process on an ordinary repository: those controls are asserted first, so a decline here is
//! the case's doing and not a broken fixture. Git (the installed one) only builds the fixtures.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, DiffKind, DiffRequest, Git, ReadOptions, RepositoryLocation, Unsupported, unsupported};
use std::path::PathBuf;

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

struct Fixture {
    _sandbox: Sandbox,
    path: PathBuf,
    git: Git,
    location: RepositoryLocation,
    tip: String,
}

fn fixture(name: &str) -> Fixture {
    let sandbox = Sandbox::new(name);
    let path = sandbox.init("repo");
    sandbox.write(&path, "a.txt", "one\n");
    sandbox.write(&path, "b.txt", "two\n");
    sandbox.commit(&path, "first");
    sandbox.write(&path, "a.txt", "one changed\n");
    let tip = sandbox.commit(&path, "second");
    // An uncommitted edit, so the working patch of a.txt has lines.
    sandbox.write(&path, "a.txt", "one working copy\n");
    let git = native();
    let location = git.open(&path).expect("open");
    Fixture { _sandbox: sandbox, path, git, location, tip }
}

/// The error is `Unsupported` with a reason of its own (not the refused command's text), and nothing was asked for.
fn assert_declined<T: std::fmt::Debug>(result: anyhow::Result<T>, git: &Git, case: &str) -> Unsupported {
    let error = result.expect_err(case);
    let found = unsupported(&error).unwrap_or_else(|| panic!("{case}: not Unsupported: {error:#}")).clone();
    assert!(!found.requirement.is_empty(), "{case}: no reason");
    assert!(
        !found.requirement.contains("not built into Simple Git Desktop"),
        "{case}: the reason is the refused command's, not the decline's: {found:?}"
    );
    // The wording is plain: no jargon, and never a hint that installing Git would help.
    let text = error.to_string();
    for word in ["in-process", "Git program", "command route", "built-in"] {
        assert!(!text.contains(word), "{case}: {word:?} in {text:?}");
    }
    assert!(text.starts_with("Simple Git Desktop can't "), "{case}: {text}");
    assert!(git.cli_attempts().is_empty(), "{case}: a Git program was asked for: {:?}", git.cli_attempts());
    found
}

fn worktree_request(fixture: &Fixture, kind: DiffKind) -> DiffRequest {
    DiffRequest {
        directory: fixture.location.worktree_path.clone().expect("a checkout"),
        path: "a.txt".into(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

/// A replaced commit (`git replace`) changes what Git shows for a commit, which these reads do not follow.
fn replace_a_commit(f: &Fixture) {
    run(&f.path, &["replace", "HEAD", "HEAD~1"]);
}

#[test]
fn history_reads_every_page_and_names_but_declines_a_replaced_commit_with_its_reason() {
    let f = fixture("native_history_paging");
    // Controls: the first page, later pages (empty here) and a branch name are read in-process.
    let page = f.git.history_page(&f.location, &f.tip, 0, 200).expect("the first page");
    assert_eq!(page.items.len(), 2);
    let page = f.git.history_page(&f.location, &f.tip, 1, 200).expect("page 2");
    assert!(page.items.is_empty() && !page.has_next);
    let page = f.git.history_page(&f.location, "main", 0, 200).expect("a branch name");
    assert_eq!(page.items.len(), 2);
    assert!(f.git.cli_attempts().is_empty());
    // A name that is no commit fails as Git's `rev-parse` fails, not as unsupported.
    let error = f.git.history_page(&f.location, "no-such-branch", 0, 200).unwrap_err();
    assert!(unsupported(&error).is_none(), "{error:#}");
    // A replaced commit.
    replace_a_commit(&f);
    let found = assert_declined(f.git.history_page(&f.location, &f.tip, 0, 200), &f.git, "a replaced commit");
    assert_eq!(found.operation, "read the history");
}

#[test]
fn a_history_search_of_the_messages_is_read_and_a_replaced_commit_is_declined_with_its_reason() {
    let f = fixture("native_history_search");
    let found = f.git.history_search_page(&f.location, &f.tip, "first", 0, 50).expect("message search");
    assert_eq!(found.items.len(), 1);
    // A commit ID that exists is found as well.
    let found = f.git.history_search_page(&f.location, &f.tip, &f.tip[..12], 0, 50).expect("by ID");
    assert_eq!(found.items.len(), 1);
    assert!(f.git.cli_attempts().is_empty());
    replace_a_commit(&f);
    assert_declined(f.git.history_search_page(&f.location, &f.tip, "first", 0, 50), &f.git, "message search");
}

#[test]
fn the_files_of_a_commit_are_read_in_bare_repositories_and_large_indexes_and_a_replaced_commit_is_declined() {
    let f = fixture("native_commit_files");
    let files = f.git.commit_files(&f.location, &f.tip, None).expect("commit files");
    assert_eq!(files.len(), 1);
    // The size of the index no longer matters (a lowered limit changes nothing).
    f.git.set_read_options(ReadOptions { native_status_entry_limit: 1, ..Default::default() });
    assert_eq!(f.git.commit_files(&f.location, &f.tip, None).expect("a large index").len(), 1);

    // A bare repository.
    let sandbox = Sandbox::new("native_commit_files_bare");
    let bare = sandbox.path(&["bare.git"]);
    run(&f.path, &["clone", "--quiet", "--bare", f.path.to_str().unwrap(), bare.to_str().unwrap()]);
    let git = native();
    let location = git.open(&bare).expect("open bare");
    assert!(location.worktree_path.is_none());
    assert_eq!(git.commit_files(&location, &f.tip, None).expect("a bare repository").len(), 1);
    assert!(git.cli_attempts().is_empty());
    assert!(f.git.cli_attempts().is_empty());

    replace_a_commit(&f);
    assert_declined(f.git.commit_files(&f.location, &f.tip, None), &f.git, "a replaced commit");
}

#[test]
fn a_patch_that_is_not_made_in_process_is_unsupported_with_its_reason() {
    let f = fixture("native_patch");
    // Control: a small working file's patch is made in-process.
    let lines = f.git.patch(&f.location, &worktree_request(&f, DiffKind::Worktree)).expect("patch");
    assert!(!lines.is_empty());
    assert!(f.git.cli_attempts().is_empty());
    // An untracked file is made in-process too, and so is a patch with full context.
    std::fs::write(f.path.join("new.txt"), "new\n").unwrap();
    let mut request = worktree_request(&f, DiffKind::Untracked);
    request.path = "new.txt".into();
    assert!(!f.git.patch(&f.location, &request).expect("untracked").is_empty());
    let mut full = worktree_request(&f, DiffKind::Worktree);
    full.full_context = true;
    assert!(!f.git.patch(&f.location, &full).expect("full context").is_empty());
    assert!(f.git.cli_attempts().is_empty());
    // An untracked text file of 4 MiB is made in-process too (large text files are read like Git reads them).
    std::fs::write(f.path.join("big.txt"), "a line of text that repeats\n".repeat(160_000)).unwrap();
    let mut big = worktree_request(&f, DiffKind::Untracked);
    big.path = "big.txt".into();
    assert!(!f.git.patch(&f.location, &big).expect("untracked, large").is_empty());
    assert!(f.git.cli_attempts().is_empty());
    // A renamed file that is not staged (only staged changes and commits pair a rename).
    let mut renamed = worktree_request(&f, DiffKind::Worktree);
    renamed.old_path = Some("old.txt".into());
    let found = assert_declined(f.git.patch(&f.location, &renamed), &f.git, "renamed");
    assert!(found.requirement.contains("renamed"), "{found:?}");
    // A file with an attribute that changes how Git reads it (a filter of the person's own).
    run(&f.path, &["config", "filter.own.clean", "cat"]);
    std::fs::write(f.path.join(".gitattributes"), "*.own filter=own -text\n").unwrap();
    std::fs::write(f.path.join("notes.own"), "text\n").unwrap();
    let mut filtered = worktree_request(&f, DiffKind::Untracked);
    filtered.path = "notes.own".into();
    let found = assert_declined(f.git.patch(&f.location, &filtered), &f.git, "a filtered file");
    assert!(found.requirement.contains("attribute"), "{found:?}");
    // The text of a side for colouring that the in-process read cannot give.
    // Control: the committed text of a.txt is read in-process.
    let control = f.git.side_text(&f.location, &worktree_request(&f, DiffKind::Index), false).expect("control");
    assert!(control.is_some_and(|text| text.contains("one changed")));
    assert!(f.git.cli_attempts().is_empty());
    // A request made for a folder other than the checkout is not read in-process.
    let mut side = worktree_request(&f, DiffKind::Index);
    side.directory = f.path.parent().expect("a parent folder").to_path_buf();
    let found = assert_declined(f.git.side_text(&f.location, &side, false), &f.git, "side_text");
    assert_eq!(found.operation, "read the text of a file for syntax colouring");
}

#[test]
fn an_inventory_the_engine_cannot_read_is_unsupported_with_its_reason() {
    let f = fixture("native_inventory");
    let inventory = f.git.read_inventory(&f.location, None).expect("control");
    assert_eq!(inventory.branches.len(), 1);
    assert!(f.git.cli_attempts().is_empty());
    // An include (and an `includeIf "onbranch:"`) in the repository's configuration is followed.
    std::fs::write(f.path.join(".git").join("extra.cfg"), "[core]\n\tabbrev = 10\n").unwrap();
    run(&f.path, &["config", "include.path", "extra.cfg"]);
    run(&f.path, &["config", "includeIf.onbranch:main.path", "extra.cfg"]);
    let git = native();
    let location = git.open(&f.path).expect("open");
    assert_eq!(git.read_inventory(&location, None).expect("with includes").branches.len(), 1);
    assert!(git.cli_attempts().is_empty());
    // A remote's URL in a file that an `includeIf` brings in, beside `hasconfig:`: Git stops, and so does the open.
    run(&f.path, &["config", "includeIf.hasconfig:remote.*.url:*://*.example.com/**.path", "extra.cfg"]);
    std::fs::write(f.path.join(".git").join("extra.cfg"), "[remote \"other\"]\n\turl = https://x.example.org/y\n")
        .unwrap();
    let git = native();
    let error = git.open(&f.path).expect_err("a URL in an included file");
    assert!(format!("{error:#}").contains("remote.other.url"), "{error:#}");
    assert!(git.cli_attempts().is_empty());
}

#[test]
fn a_stash_list_the_engine_cannot_read_is_unsupported_with_its_reason() {
    let f = fixture("native_stash");
    run(&f.path, &["stash", "push", "--quiet", "-m", "saved"]);
    let git = native();
    let location = git.open(&f.path).expect("open");
    // Control.
    assert_eq!(git.stashes(&location).expect("stashes").len(), 1);
    assert!(git.cli_attempts().is_empty());
    // A grafts file changes what Git lists: the in-process read declines.
    std::fs::create_dir_all(f.path.join(".git").join("info")).unwrap();
    std::fs::write(f.path.join(".git").join("info").join("grafts"), "").unwrap();
    assert_declined(git.stashes(&location), &git, "a grafts file");
}

#[test]
fn sync_tips_and_ranges_the_engine_cannot_read_are_unsupported_with_their_reason() {
    let f = fixture("native_sync");
    // Control: HEAD is read in-process, and a branch with no upstream has none.
    let tips = f.git.read_sync_tips(&f.location).expect("tips");
    assert_eq!(tips.head.as_deref(), Some(f.tip.as_str()));
    assert!(tips.upstream.is_none());
    assert!(f.git.cli_attempts().is_empty());
    // A range and the newest unpublished commit are read in-process.
    let range = f.git.list_unpublished_commits(&f.location, 6).expect("unpublished commits");
    assert_eq!((range.commits.len(), range.count), (2, 2));
    let pending = f.git.read_pending_tip(&f.location, &f.tip, true, &Cancel::new()).expect("pending tip");
    assert_eq!(pending.map(|commit| commit.id), Some(f.tip.clone()));
    assert!(f.git.cli_attempts().is_empty());
    // A replaced commit is not followed: unsupported, with its reason.
    run(&f.path, &["replace", "HEAD", "HEAD~1"]);
    assert_declined(f.git.list_unpublished_commits(&f.location, 6), &f.git, "unpublished commits");
    assert_declined(f.git.read_pending_tip(&f.location, &f.tip, true, &Cancel::new()), &f.git, "pending tip");
    // HEAD at a commit that is not in the repository: the in-process read declines.
    std::fs::write(f.path.join(".git").join("HEAD"), format!("{}\n", "1".repeat(40))).unwrap();
    let git = native();
    let location = git.open(&f.path).expect("open");
    assert_declined(git.read_sync_tips(&location), &git, "HEAD at a missing commit");
}

#[test]
fn the_startup_read_shares_the_apps_engine() {
    let f = fixture("native_startup_shared");
    let result = sgd_core::start_read(f.path.clone(), f.git.clone()).wait().expect("not taken yet").expect("read");
    // Nothing the startup read did asked for a program (the remote list is native now).
    assert!(f.git.cli_attempts().is_empty(), "{:?}", f.git.cli_attempts());
    // The startup read's Git and the app's own instance are one engine, not two: the handles one opened are the other's.
    assert!(f.git.native_handles_opened() > 0, "the startup read opened a handle");
    assert_eq!(f.git.native_handles_opened(), result.git.native_handles_opened());
}

#[test]
fn speed_up_git_is_unsupported_with_its_reason_before_anything_is_asked_for() {
    let f = fixture("native_speed_up");
    let cancel = Cancel::new();
    let found = assert_declined(f.git.read_speed_up(&f.location, &cancel), &f.git, "read");
    assert_eq!(found.operation, "use Speed up Git");
    assert_declined(f.git.apply_speed_up(&f.location, &cancel), &f.git, "apply");
    assert_declined(f.git.remove_speed_up(&f.location, &cancel), &f.git, "remove");
}
