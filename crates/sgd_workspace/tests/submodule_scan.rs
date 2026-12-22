//! Port of `SubmoduleScanTests.cs`: submodules in Changes. The status leaves their content out; "changed inside" arrives
//! afterwards from one read per submodule, kept while the submodule's stamp and the watcher say nothing changed, and
//! read again by F5. And `SubmoduleListTests`: merging known submodule answers into the status lists (no Git).

mod common;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::TestAppContext;
use sgd_core::Change;
use sgd_workspace::platform::{ChangedCallback, FileWatcher, WatchHandle};
use sgd_workspace::workflow::{ChangesWorkflow, FileItem};

use common::{Harness, Sandbox, pump, run, status};

type Watches = Arc<Mutex<Vec<(u64, PathBuf, Arc<ChangedCallback>)>>>;

/// A watcher the test drives: it records what is watched and raises the events the test chooses (C#: `FakeWatcher`).
#[derive(Default)]
struct FakeWatcher {
    watches: Watches,
    next: std::sync::atomic::AtomicU64,
}

struct Stop {
    id: u64,
    watches: Watches,
}

impl sgd_workspace::platform::Watching for Stop {}

impl Drop for Stop {
    fn drop(&mut self) {
        self.watches.lock().unwrap().retain(|(id, _, _)| *id != self.id);
    }
}

impl FileWatcher for FakeWatcher {
    fn watch(&self, folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle> {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.watches.lock().unwrap().push((id, folder.to_path_buf(), Arc::new(changed)));
        Ok(Box::new(Stop { id, watches: self.watches.clone() }))
    }
}

impl FakeWatcher {
    fn watched(&self) -> Vec<PathBuf> {
        self.watches.lock().unwrap().iter().map(|(_, folder, _)| folder.clone()).collect()
    }

    /// An event for `path` on every watch that covers it.
    fn raise(&self, path: &Path) {
        let watches: Vec<_> = self.watches.lock().unwrap().clone();
        for (_, folder, changed) in watches {
            if path.to_string_lossy().to_lowercase().starts_with(&folder.to_string_lossy().to_lowercase()) {
                changed(Some(path));
            }
        }
    }
}

struct Scan {
    app: Harness,
    watcher: Arc<FakeWatcher>,
    root: PathBuf,
    // Dropped last: deletes the folders.
    _sandbox: Sandbox,
}

/// `super` with three submodules (gitlinks with a `.gitmodules` entry, what `git submodule add` leaves without its
/// clone): lib-a edited inside, lib-b clean, lib-c with a commit the superproject does not record.
fn open(cx: &mut TestAppContext) -> Scan {
    let sandbox = Sandbox::new("submodule-scan");
    let root = sandbox.repository("super", &[("README.md", "super\n")]);
    let mut gitmodules = String::new();
    for name in ["lib-a", "lib-b", "lib-c"] {
        sandbox.repository(&format!("super/libs/{name}"), &[("src/one.txt", &format!("{name}\n"))]);
        gitmodules.push_str(&format!("[submodule \"libs/{name}\"]\n\tpath = libs/{name}\n\turl = ../{name}.git\n"));
    }
    sandbox.write(&root, ".gitmodules", &gitmodules);
    sandbox.commit(&root, "Add the libraries");
    sandbox.write(&root, "libs/lib-a/src/one.txt", "edited inside\n");
    let lib_c = root.join("libs").join("lib-c");
    sandbox.write(&lib_c, "src/two.txt", "committed inside\n");
    sandbox.commit(&lib_c, "Move lib-c");
    let watcher = Arc::new(FakeWatcher::default());
    let app = Harness::open_with(cx, &root, Some(watcher.clone()));
    let scan = Scan { app, watcher, root, _sandbox: sandbox };
    scan.settled(cx);
    scan
}

impl Scan {
    fn settled(&self, cx: &mut TestAppContext) {
        self.app.when_idle(cx);
        let scan = self.app.controller.read_with(cx, |controller, _| controller.submodules().clone());
        assert!(pump(cx, |cx| scan.read_with(cx, |scan, _| !scan.is_busy())), "the submodule scan did not settle");
        self.app.when_idle(cx);
    }

    fn rows(&self, cx: &mut TestAppContext) -> Vec<(String, bool, String)> {
        self.app.changes.read_with(cx, |changes, _| {
            changes
                .unstaged()
                .iter()
                .map(|item| (item.path.clone(), item.changed_inside(), item.letter.to_string()))
                .collect()
        })
    }

    fn tooltips(&self, cx: &mut TestAppContext) -> Vec<(String, String)> {
        self.app.changes.read_with(cx, |changes, _| {
            changes.unstaged().iter().map(|item| (item.path.clone(), item.tooltip.to_string())).collect()
        })
    }

    fn reads_started(&self, cx: &mut TestAppContext) -> usize {
        let scan = self.app.controller.read_with(cx, |controller, _| controller.submodules().clone());
        scan.read_with(cx, |scan, _| scan.reads_started())
    }
}

fn row(path: &str, changed_inside: bool, letter: &str) -> (String, bool, String) {
    (path.to_string(), changed_inside, letter.to_string())
}

// C#: SubmoduleScanTests.The_caption_arrives_after_the_status_and_matches_gits_recursive_answer.
#[gpui::test]
fn the_caption_arrives_after_the_status_and_matches_gits_recursive_answer(cx: &mut TestAppContext) {
    let scan = open(cx);
    let session_status =
        scan.app.controller.read_with(cx, |controller, _| controller.session().unwrap().status.clone());
    assert!(!session_status.submodule_content);
    assert!(!session_status.changes.iter().any(|change| change.path == "libs/lib-a"));

    let rows = scan.rows(cx);
    assert!(rows.contains(&row("libs/lib-a", true, "M")), "{rows:?}");
    assert!(rows.contains(&row("libs/lib-c", false, "M")), "{rows:?}");
    assert!(!rows.iter().any(|row| row.0 == "libs/lib-b"));

    // The same rows as Git's own recursive status, in its order.
    let recursive: Vec<String> = status(&scan.root).into_iter().map(|(_, path)| path).collect();
    assert_eq!(recursive, rows.iter().map(|row| row.0.clone()).collect::<Vec<_>>());
    let item = scan.app.unstaged(cx, "libs/lib-a");
    assert!(item.accessible_name().contains(FileItem::CHANGED_INSIDE_CAPTION), "{}", item.accessible_name());
    assert!(item.tooltip.contains(FileItem::CHANGED_INSIDE_TOOLTIP), "{}", item.tooltip);
}

// C#: SubmoduleScanTests.An_activation_reads_only_the_submodule_the_watcher_saw_change.
#[gpui::test]
fn an_activation_reads_only_the_submodule_the_watcher_saw_change(cx: &mut TestAppContext) {
    let scan = open(cx);
    let location = scan.app.controller.read_with(cx, |controller, _| controller.session().unwrap().location.clone());
    let watch = scan.app.controller.read_with(cx, |controller, _| controller.watch().clone());
    assert!(pump(cx, |_| watch.is_watching(&location)));
    // The first activation reads once more (the open's read had no baseline); then only what changed.
    scan.watcher.raise(&scan.root.join("README.md"));
    scan.app.controller.update(cx, |controller, cx| controller.refresh_if_changed(cx));
    scan.settled(cx);
    let reads = scan.reads_started(cx);

    std::fs::write(scan.root.join("libs").join("lib-b").join("untracked.txt"), "new inside\n").unwrap();
    scan.watcher.raise(&scan.root.join("libs").join("lib-b").join("untracked.txt"));
    let generation = scan.app.controller.read_with(cx, |controller, _| controller.generation());
    scan.app.controller.update(cx, |controller, cx| controller.refresh_if_changed(cx));
    let scanner = scan.app.controller.read_with(cx, |controller, _| controller.submodules().clone());
    let seen = pump(cx, |cx| scanner.read_with(cx, |scan, _| scan.changed_inside().contains("libs/lib-b")));
    if !seen {
        let (now, skipped) = scan
            .app
            .controller
            .read_with(cx, |controller, _| (controller.generation(), controller.refreshes_skipped()));
        panic!(
            "generation {generation} -> {now}, skipped {skipped}, reads {reads} -> {}, watched {:?}",
            scan.reads_started(cx),
            scan.watcher.watched()
        );
    }
    scan.settled(cx);
    assert_eq!(scan.reads_started(cx), reads + 1);
    assert!(scan.rows(cx).contains(&row("libs/lib-b", true, "M")));
}

// C#: SubmoduleScanTests.F5_reads_every_submodule_again.
#[gpui::test]
fn f5_reads_every_submodule_again(cx: &mut TestAppContext) {
    let scan = open(cx);
    let reads = scan.reads_started(cx);
    scan.app.refresh(cx);
    scan.settled(cx);
    let after = scan.reads_started(cx);
    assert_eq!(after, reads + 3, "reads {reads} -> {after}");
}

// C#: SubmoduleScanTests.Cleaning_a_submodule_removes_its_row_after_the_next_read.
#[gpui::test]
fn cleaning_a_submodule_removes_its_row_after_the_next_read(cx: &mut TestAppContext) {
    let scan = open(cx);
    run(&scan.root.join("libs").join("lib-a"), &["checkout", "--", "."]);
    scan.watcher.raise(&scan.root.join("libs").join("lib-a").join("src").join("one.txt"));
    scan.app.refresh(cx);
    scan.settled(cx);
    assert!(!scan.rows(cx).iter().any(|row| row.0 == "libs/lib-a"));
}

fn tracked(path: &str, submodule: bool) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code: '.',
        worktree_code: 'M',
        is_untracked: false,
        is_unmerged: false,
        is_submodule: submodule,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

fn set(paths: &[&str]) -> HashSet<String> {
    paths.iter().map(|path| path.to_string()).collect()
}

// C#: SubmoduleListTests.A_submodule_with_changes_inside_is_placed_in_path_order_before_untracked_files.
#[test]
fn a_submodule_with_changes_inside_is_placed_in_path_order_before_untracked_files() {
    let untracked = Change {
        path: "new.txt".into(),
        index_code: '?',
        worktree_code: '?',
        is_untracked: true,
        ..tracked("new.txt", false)
    };
    let changes = [tracked("a.txt", false), tracked("libs/c", true), tracked("z.txt", false), untracked];
    let merged = ChangesWorkflow::with_changed_inside(&changes, &set(&["libs/b", "libs/c", "zz"]));
    let paths: Vec<&str> = merged.iter().map(|change| change.path.as_str()).collect();
    assert_eq!(paths, ["a.txt", "libs/b", "libs/c", "z.txt", "zz", "new.txt"]);
    for change in merged.iter().filter(|change| ["libs/b", "libs/c", "zz"].contains(&change.path.as_str())) {
        assert!(change.changed_inside, "{}", change.path);
    }
    assert!(!merged.iter().find(|change| change.path == "a.txt").unwrap().changed_inside);
}

// C#: SubmoduleListTests.A_staged_submodule_commit_with_changes_inside_also_shows_unstaged.
#[test]
fn a_staged_submodule_commit_with_changes_inside_also_shows_unstaged() {
    let staged = Change { index_code: 'M', worktree_code: '.', ..tracked("libs/a", true) };
    let merged = ChangesWorkflow::with_changed_inside(&[staged], &set(&["libs/a"]));
    assert_eq!(merged.len(), 1);
    assert_eq!(
        merged[0],
        Change { index_code: 'M', worktree_code: 'M', changed_inside: true, ..tracked("libs/a", true) }
    );
}

/// M3 of the review of the guards: a count of the changes inside a submodule that panics or fails was read as "nothing
/// changed inside", and a submodule whose only changes are inside it left Changes. It is shown as changed inside
/// (without a number) and the next scan reads it again.
#[gpui::test]
fn a_count_that_fails_or_panics_shows_the_submodule_as_changed_inside_not_as_clean(cx: &mut TestAppContext) {
    for (label, panic) in [("a panic", true), ("an error", false)] {
        // the fixture's own reads run first: the failure is set for the counts of the scan after F5
        let scan = open(cx);
        assert!(scan.rows(cx).contains(&row("libs/lib-a", true, "M")));
        sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
            (name == "read:submodule-count").then_some(panic)
        })));
        scan.app.refresh(cx);
        scan.settled(cx);
        sgd_core::native_write::set_failpoint(None);
        let rows = scan.rows(cx);
        // every submodule's count failed: all three are shown as changed inside, none is missing
        for path in ["libs/lib-a", "libs/lib-b", "libs/lib-c"] {
            assert!(rows.iter().any(|row| row.0 == path && row.1), "{label}: {path} is not shown ({rows:?})");
        }
        // I1 of the recheck: the tooltip does not claim modified files; it says that it is not known
        for (path, tooltip) in scan.tooltips(cx).iter().filter(|(path, _)| path.starts_with("libs/")) {
            assert!(
                tooltip.contains("not known") && !tooltip.contains("The submodule has modified"),
                "{label}: {path}: {tooltip}"
            );
        }
        // the next scan, without the failure, reads again and shows the truth
        scan.app.refresh(cx);
        scan.settled(cx);
        let rows = scan.rows(cx);
        assert!(rows.contains(&row("libs/lib-a", true, "M")), "{label}: {rows:?}");
        assert!(!rows.iter().any(|row| row.0 == "libs/lib-b"), "{label}: a clean submodule stays out ({rows:?})");
        let tooltips = scan.tooltips(cx);
        assert!(
            tooltips.iter().any(
                |(path, tip)| path == "libs/lib-a" && tip.contains("The submodule has modified or untracked files")
            ),
            "{label}: a read count says what it found ({tooltips:?})"
        );
    }
}
