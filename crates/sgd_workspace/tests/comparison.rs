//! Port of `CacheAndCancellationTests.cs` (`ComparisonKeyTests`, `ComparisonWorkflowTests`) and
//! `ComparisonNewlineGitTests.cs`.
//!
//! Left out: `LruCacheTests` (already ported next to `caching::LruCache`) and `LatestRequestTests` (Rust has no
//! `LatestRequest`: the latest request wins by replacing the read's `Task` and checking a generation, which
//! `latest_selection_wins_and_an_older_result_is_never_shown` covers). The newline tests read through the comparison
//! service, which reads patches through `Git::patch`, and compare the rows with the lines of Git's own `git diff`.

mod common;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{AppContext as _, TestAppContext};
use sgd_core::{DiffKind, DiffRequest, RepositoryLocation};
use sgd_model::{Document, FILLER, NO_NEWLINE_NOTE, Row, RowKind, Status};
use sgd_workspace::comparison::ComparisonService;
use sgd_workspace::workflow::{ComparisonEvent, ComparisonWorkflow};

use common::{Sandbox, oracle, pump, run};

fn request(directory: &Path, path: &str, kind: DiffKind) -> DiffRequest {
    DiffRequest {
        directory: directory.to_path_buf(),
        path: path.into(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

/// A folder that looks like a checkout to the key (C#: `ComparisonKeyTests`' fixture).
fn key_fixture(name: &str) -> (Sandbox, RepositoryLocation) {
    let sandbox = Sandbox::new(name);
    std::fs::create_dir_all(sandbox.path(&[".git"])).unwrap();
    std::fs::write(sandbox.path(&[".git", "index"]), "index-v1").unwrap();
    std::fs::write(sandbox.path(&["file.txt"]), "one\n").unwrap();
    let git = sandbox.path(&[".git"]);
    let location = RepositoryLocation {
        common_directory: git.clone(),
        git_directory: git,
        worktree_path: Some(sandbox.root.clone()),
        is_bare: false,
    };
    (sandbox, location)
}

fn touch_later(path: &Path) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
}

// C#: ComparisonKeyTests.Worktree_key_changes_when_the_file_changes.
#[test]
fn worktree_key_changes_when_the_file_changes() {
    let (sandbox, location) = key_fixture("key_file");
    let request = request(&sandbox.root, "file.txt", DiffKind::Worktree);
    let before = ComparisonService::create_key(&location, &request, Some("abc"));
    assert_eq!(before, ComparisonService::create_key(&location, &request, Some("abc")));

    std::fs::write(sandbox.path(&["file.txt"]), "one\ntwo\n").unwrap();
    touch_later(&sandbox.path(&["file.txt"]));
    assert_ne!(before, ComparisonService::create_key(&location, &request, Some("abc")));
}

/// Two linked worktrees of one repository share the common directory but not the checkout, the index or HEAD: the same
/// relative path in each is a different comparison, and a change in one never invalidates or reuses the other's.
#[test]
fn keys_of_two_worktrees_of_one_repository_are_separate() {
    let (first, first_location) = key_fixture("key_worktree_a");
    let second = Sandbox::new("key_worktree_b");
    let second_git = second.path(&[".git-worktree"]);
    std::fs::create_dir_all(&second_git).unwrap();
    std::fs::write(second_git.join("index"), "index-v1").unwrap();
    std::fs::write(second.path(&["file.txt"]), "one\n").unwrap();
    let second_location = RepositoryLocation {
        common_directory: first_location.common_directory.clone(),
        git_directory: second_git,
        worktree_path: Some(second.root.clone()),
        is_bare: false,
    };
    for kind in [DiffKind::Worktree, DiffKind::Index, DiffKind::Untracked, DiffKind::Conflict] {
        let in_first = request(&first.root, "file.txt", kind);
        let in_second = request(&second.root, "file.txt", kind);
        let key_first = ComparisonService::create_key(&first_location, &in_first, Some("abc"));
        let key_second = ComparisonService::create_key(&second_location, &in_second, Some("abc"));
        assert_ne!(key_first, key_second, "{kind:?}: the same path in two worktrees is one key");
    }
    // An edit in the second worktree (its file and its index) leaves the first's key alone, and changes the second's.
    for kind in [DiffKind::Worktree, DiffKind::Index, DiffKind::Untracked, DiffKind::Conflict] {
        let in_first = request(&first.root, "file.txt", kind);
        let in_second = request(&second.root, "file.txt", kind);
        let key_first = ComparisonService::create_key(&first_location, &in_first, Some("abc"));
        let key_second = ComparisonService::create_key(&second_location, &in_second, Some("abc"));
        touch_later(&second.path(&["file.txt"]));
        touch_later(&second_location.git_directory.join("index"));
        assert_eq!(key_first, ComparisonService::create_key(&first_location, &in_first, Some("abc")), "{kind:?}");
        assert_ne!(key_second, ComparisonService::create_key(&second_location, &in_second, Some("abc")), "{kind:?}");
    }
}

// C#: ComparisonKeyTests.Worktree_key_changes_when_the_index_or_head_changes.
#[test]
fn worktree_key_changes_when_the_index_or_head_changes() {
    let (sandbox, location) = key_fixture("key_index");
    let request = request(&sandbox.root, "file.txt", DiffKind::Index);
    let before = ComparisonService::create_key(&location, &request, Some("abc"));
    assert_ne!(before, ComparisonService::create_key(&location, &request, Some("def")));

    std::fs::write(sandbox.path(&[".git", "index"]), "index-v2-longer").unwrap();
    assert_ne!(before, ComparisonService::create_key(&location, &request, Some("abc")));
}

// C#: ComparisonKeyTests.Commit_key_is_immutable_and_ignores_the_worktree.
#[test]
fn commit_key_is_immutable_and_ignores_the_worktree() {
    let (sandbox, location) = key_fixture("key_commit");
    let mut request = request(&sandbox.root, "file.txt", DiffKind::Commit);
    request.commit = Some("a".repeat(40));
    request.parent = Some("b".repeat(40));
    let key = ComparisonService::create_key(&location, &request, Some("abc"));
    std::fs::write(sandbox.path(&["file.txt"]), "changed").unwrap();

    assert!(key.is_immutable());
    assert_eq!(key, ComparisonService::create_key(&location, &request, Some("zzz")));
    let whitespace = DiffRequest { ignore_whitespace: true, ..request.clone() };
    assert_ne!(key, ComparisonService::create_key(&location, &whitespace, Some("abc")));
}

/// A checkout with a small and a large worktree change (C#: `ComparisonWorkflowTests`' fixture).
fn workflow_fixture(name: &str) -> (Sandbox, std::path::PathBuf) {
    let sandbox = Sandbox::new(name);
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a1\na2\n");
    sandbox.write(&repo, "b.txt", &(0..3000).map(|i| format!("b{i}\n")).collect::<String>());
    sandbox.commit(&repo, "base");
    sandbox.write(&repo, "a.txt", "a1\nA2\n");
    sandbox.write(&repo, "b.txt", &(0..3000).map(|i| format!("B{i}\n")).collect::<String>());
    (sandbox, repo)
}

// C#: ComparisonWorkflowTests.Latest_selection_wins_and_an_older_result_is_never_shown.
#[gpui::test]
fn latest_selection_wins_and_an_older_result_is_never_shown(cx: &mut TestAppContext) {
    let (_sandbox, repo) = workflow_fixture("latest_wins");
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let service = Arc::new(ComparisonService::default());
    let workflow = cx.new(|cx| ComparisonWorkflow::new(service, "Select a file", cx));
    let shown = Rc::new(RefCell::new(Vec::<String>::new()));
    let _subscription = {
        let shown = shown.clone();
        cx.update(|cx| {
            cx.subscribe(&workflow, move |workflow, event: &ComparisonEvent, cx| {
                if let ComparisonEvent::DocumentChanged { .. } = event
                    && let Some(document) = workflow.read(cx).document()
                {
                    shown.borrow_mut().push(document.request.path.clone());
                }
            })
        })
    };

    // Ask for the large file, then immediately for the small one.
    workflow.update(cx, |workflow, cx| {
        workflow.show(git.clone(), location.clone(), request(&repo, "b.txt", DiffKind::Worktree), None, None, cx);
        workflow.show(git.clone(), location.clone(), request(&repo, "a.txt", DiffKind::Worktree), None, None, cx);
    });
    assert!(pump(cx, |cx| workflow.read_with(cx, |w, _| w.is_idle() && w.document().is_some())));
    common::drain(cx, 300);
    workflow.read_with(cx, |w, _| {
        let document = w.document().unwrap();
        assert_eq!(document.request.path, "a.txt");
        assert_eq!(document.document.status(), Status::Complete);
    });
    assert!(!shown.borrow().iter().any(|path| path == "b.txt"));
}

// C#: ComparisonWorkflowTests.Completed_worktree_comparison_is_reused_until_the_file_changes.
#[test]
fn completed_worktree_comparison_is_reused_until_the_file_changes() {
    let (_sandbox, repo) = workflow_fixture("reused");
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let service = ComparisonService::default();
    let request = request(&repo, "a.txt", DiffKind::Worktree);

    let loaded = service.read(&git, &location, &request, None).unwrap();
    assert_eq!(loaded.document.status(), Status::Complete);
    assert!(!loaded.from_cache);
    let cached = service.try_get_cached(&ComparisonService::create_key(&location, &request, None)).unwrap();
    assert!(Arc::ptr_eq(&loaded.document, &cached));

    std::fs::write(repo.join("a.txt"), "a1\nA2\nA3\n").unwrap();
    touch_later(&repo.join("a.txt"));
    assert!(service.try_get_cached(&ComparisonService::create_key(&location, &request, None)).is_none());
}

/// A link is told by itself, not by what it leads to: two goals that lead nowhere, to a folder, or to one and the same file are
/// two texts. The goals are of one length and the links of one moment, so that nothing but the text tells them apart.
#[cfg(unix)]
#[test]
fn a_link_that_leads_somewhere_else_is_not_shown_as_it_was() {
    let sandbox = Sandbox::new("links_reused");
    let repo = sandbox.repository("repo", &[("one/file", "text\n"), ("two/file", "text\n"), ("a file", "text\n")]);
    let link = repo.join("link");
    std::os::unix::fs::symlink("base", &link).unwrap();
    sandbox.commit(&repo, "A link");
    std::fs::hard_link(repo.join("a file"), repo.join("b file")).unwrap();
    let git = common::git();
    let location = git.open(&repo).unwrap();
    let asked = request(&repo, "link", DiffKind::Worktree);
    for goals in [["not/1", "not/2"], ["one", "two"], ["a file", "b file"], ["base/x", "base/y"]] {
        let service = ComparisonService::default();
        // both are made before the first is read, and only their names are changed then
        let made = goals.map(|goal| repo.join(".git").join(goal.replace('/', "-")));
        for (goal, made) in goals.iter().zip(&made) {
            std::os::unix::fs::symlink(goal, made).unwrap();
        }
        // (a disk may tell times apart that are nanoseconds from each other: the links are given one)
        let touched = std::process::Command::new("touch").args(["-h", "-t", "202601020304"]).args(&made).status();
        assert!(touched.unwrap().success());
        let time = |path: &Path| path.symlink_metadata().unwrap().modified().unwrap();
        assert_eq!(time(&made[0]), time(&made[1]), "two links of one moment");
        let mut keys = Vec::new();
        for (goal, made) in goals.iter().zip(&made) {
            std::fs::rename(made, &link).unwrap();
            keys.push(ComparisonService::create_key(&location, &asked, None));
            let loaded = service.read(&git, &location, &asked, None).unwrap();
            assert_eq!(texts(&loaded.document, loaded.document.new_side(), RowKind::Added), [*goal], "{goals:?}");
            assert!(!loaded.from_cache, "{goal}");
            assert!(service.read(&git, &location, &asked, None).unwrap().from_cache, "{goal}: nothing changed");
        }
        assert_ne!(keys[0], keys[1], "{goals:?}");
    }
}

fn rows<'a>(document: &'a Document, side: &[u32]) -> Vec<Row<'a>> {
    side.iter().filter(|&&id| id != FILLER).map(|&id| document.row(id)).collect()
}

/// The texts of one side's rows of one kind.
fn texts(document: &Document, side: &[u32], kind: RowKind) -> Vec<String> {
    rows(document, side).iter().filter(|r| r.kind() == kind).map(|r| r.text().to_string()).collect()
}

fn unified_has_note(document: &Document, hidden_lines_zero: bool) -> bool {
    use sgd_model::Layout;
    let pane = document.pane_rows(Layout::Unified, 0);
    pane.iter()
        .filter(|&&id| id != FILLER)
        .map(|&id| document.row(id))
        .any(|row| row.is_note() && (!hidden_lines_zero || row.hidden_lines() == 0))
}

// C#: ComparisonNewlineGitTests.A_retargeted_symbolic_link_shows_its_targets_without_a_newline_note_or_band.
#[test]
fn a_retargeted_symbolic_link_shows_its_targets_without_a_newline_note_or_band() {
    // Written through the index, so no file system support for links is needed (QA Linux D6: link.txt, new-link.txt).
    let sandbox = Sandbox::new("symlink");
    let repo = sandbox.repository("links", &[("readme.txt", "links\n")]);
    let link = |target: &str, name: &str| {
        let file = repo.join(format!("{name}.blob"));
        std::fs::write(&file, target).unwrap();
        let blob = run(&repo, &["hash-object", "-w", "--", &file.to_string_lossy()]).trim().to_string();
        std::fs::remove_file(&file).unwrap();
        run(&repo, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},{name}")]);
    };
    link("targets/one.txt", "link.txt");
    run(&repo, &["commit", "-q", "-m", "link"]);
    let first = common::head(&repo);
    link("targets/two.txt", "link.txt");
    link("targets/new.txt", "new-link.txt");
    run(&repo, &["commit", "-q", "-m", "retarget"]);
    let second = common::head(&repo);
    assert!(run(&repo, &["diff", &first, &second, "--", "link.txt"]).contains("\\ No newline at end of file"));

    let git = common::git();
    let location = git.open(&repo).unwrap();
    let service = ComparisonService::default();
    for path in ["link.txt", "new-link.txt"] {
        let mut request = request(&repo, path, DiffKind::Commit);
        request.commit = Some(second.clone());
        request.parent = Some(first.clone());
        let document = service.read(&git, &location, &request, None).unwrap().document;
        assert!(document.header.is_symlink, "{path}");
        let (removed, added) = oracle::changed_lines(&repo, &[&first, &second, "--", path]);
        assert_eq!(added.len(), 1, "{path}: Git shows one target");
        assert_eq!(texts(&document, document.new_side(), RowKind::Added), added, "{path}");
        assert_eq!(texts(&document, document.old_side(), RowKind::Removed), removed, "{path}");
        assert!(!unified_has_note(&document, false), "{path}");
        let sides = rows(&document, document.old_side()).into_iter().chain(rows(&document, document.new_side()));
        assert!(sides.into_iter().all(|row| row.invisible_change().is_none()), "{path}");
    }
}

// C#: ComparisonNewlineGitTests.The_side_without_a_final_newline_is_tagged_where_git_marks_it.
#[test]
fn the_side_without_a_final_newline_is_tagged_where_git_marks_it() {
    let cases = [
        ("crlf-to-none.txt", "keep\r\nlast\r\n", "keep\r\nlast", false, true),
        ("lf-to-none.txt", "keep\nlast\n", "keep\nlast", false, true),
        ("none-to-lf.txt", "keep\nlast", "keep\nlast\n", true, false),
        ("none-both-changed.txt", "keep\nold last", "keep\nnew last", true, true),
        ("none-both-unchanged.txt", "first\nlast", "changed\nlast", false, false),
    ];
    let sandbox = Sandbox::new("newline");
    for (file, committed, working, before_tagged, after_tagged) in cases {
        let repo = sandbox.repository(file.trim_end_matches(".txt"), &[]);
        sandbox.write(&repo, file, committed);
        run(&repo, &["add", file]);
        run(&repo, &["commit", "-q", "-m", "base"]);
        sandbox.write(&repo, file, working);

        // Git's own patch: which side's line the marker follows.
        let output = run(&repo, &["diff", "--no-color", "--", file]);
        let patch: Vec<&str> = output.split('\n').collect();
        let marked: Vec<char> = (1..patch.len())
            .filter(|&index| patch[index].starts_with("\\ No newline"))
            .filter_map(|index| patch[index - 1].chars().next())
            .collect();
        assert_eq!(marked.contains(&'-'), before_tagged, "{file}");
        assert_eq!(marked.contains(&'+'), after_tagged, "{file}");

        let git = common::git();
        let location = git.open(&repo).unwrap();
        let document = ComparisonService::default()
            .read(&git, &location, &request(&repo, file, DiffKind::Worktree), None)
            .unwrap()
            .document;
        assert_eq!(document.status(), Status::Complete, "{file}");
        let tagged = |side: &[u32]| -> Vec<(RowKind, String)> {
            rows(&document, side)
                .into_iter()
                .filter(|row| row.invisible_change() == Some(NO_NEWLINE_NOTE))
                .map(|row| (row.kind(), row.text().to_string()))
                .collect()
        };
        let before = tagged(document.old_side());
        let after = tagged(document.new_side());
        assert_eq!(before.len(), usize::from(before_tagged), "{file}");
        assert_eq!(after.len(), usize::from(after_tagged), "{file}");
        assert!(before.iter().all(|(kind, _)| *kind == RowKind::Removed), "{file}");
        assert!(after.iter().all(|(kind, _)| *kind == RowKind::Added), "{file}");
        assert!(before.iter().chain(&after).all(|(_, text)| text.split(' ').next_back() == Some("last")), "{file}");
        let sides = rows(&document, document.old_side()).into_iter().chain(rows(&document, document.new_side()));
        assert!(
            sides.into_iter().all(|row| !matches!(row.invisible_change(), Some("CRLF → LF" | "LF → CRLF"))),
            "{file}"
        );
        assert!(!unified_has_note(&document, true), "{file}");
        let (removed, added) = oracle::changed_lines(&repo, &["--", file]);
        assert_eq!(texts(&document, document.old_side(), RowKind::Removed), removed, "{file}");
        assert_eq!(texts(&document, document.new_side(), RowKind::Added), added, "{file}");
    }
}
