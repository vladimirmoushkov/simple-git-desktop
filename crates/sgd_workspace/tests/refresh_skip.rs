//! Port of `RefreshSkipTests.cs`: the checkout's change signal (`CheckoutWatchTests`, no Git) and the activation
//! refresh against real Git with a fake watcher (`RefreshSkipTests`).

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::TestAppContext;
use sgd_core::RepositoryLocation;
use sgd_workspace::operations::OperationOptions;
use sgd_workspace::platform::{ChangedCallback, FileWatcher, WatchHandle};
use sgd_workspace::workflow::CheckoutWatch;

use common::{Harness, Sandbox, pump, run};

type Watches = Arc<Mutex<Vec<(u64, PathBuf, Arc<ChangedCallback>)>>>;

/// A watcher the test drives: it records what is watched and raises the events the test chooses.
#[derive(Default)]
struct FakeWatcher {
    watches: Watches,
    next: std::sync::atomic::AtomicU64,
    fails: bool,
    /// The watches drain (their events are raised as they are made, so nothing is ever queued): the status reads only
    /// the journal's paths. Without, every status is a full read.
    drains: bool,
    /// While set, no watch is in place yet: `watch` waits (the watches start on a thread of their own).
    held: std::sync::atomic::AtomicBool,
}

struct Stop {
    id: u64,
    watches: Watches,
    drains: bool,
}

impl sgd_workspace::platform::Watching for Stop {
    fn drain(&self, _: Duration) -> bool {
        self.drains
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        self.watches.lock().unwrap().retain(|(id, _, _)| *id != self.id);
    }
}

impl FileWatcher for FakeWatcher {
    fn watch(&self, folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle> {
        if self.fails {
            anyhow::bail!("The folder cannot be watched.");
        }
        let waited = Instant::now();
        while self.held.load(std::sync::atomic::Ordering::SeqCst) && waited.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.watches.lock().unwrap().push((id, folder.to_path_buf(), Arc::new(changed)));
        Ok(Box::new(Stop { id, watches: self.watches.clone(), drains: self.drains }))
    }
}

impl FakeWatcher {
    fn watched(&self) -> Vec<PathBuf> {
        self.watches.lock().unwrap().iter().map(|(_, folder, _)| folder.clone()).collect()
    }

    /// An event for `path` (None: events were lost) on every watch that covers it.
    fn raise(&self, path: Option<&Path>) {
        let watches: Vec<_> = self.watches.lock().unwrap().clone();
        for (_, folder, changed) in watches {
            let covers = path.is_none_or(|path| {
                path.to_string_lossy().to_lowercase().starts_with(&folder.to_string_lossy().to_lowercase())
            });
            if covers {
                changed(path);
            }
        }
    }
}

fn root() -> PathBuf {
    std::env::temp_dir().join("simplegit-watch-tests").join("repo")
}

fn main_location() -> RepositoryLocation {
    let root = root();
    let git = root.join(".git");
    location(git.clone(), git, root)
}

fn location(common: PathBuf, git: PathBuf, worktree: PathBuf) -> RepositoryLocation {
    RepositoryLocation { common_directory: common, git_directory: git, worktree_path: Some(worktree), is_bare: false }
}

/// Watches `location` and waits until the watches are in place (they start on a thread of their own).
fn watching(location: &RepositoryLocation, fake: Arc<FakeWatcher>) -> (Arc<CheckoutWatch>, Arc<FakeWatcher>) {
    let watch = CheckoutWatch::new(Some(fake.clone()));
    watch.watch(location);
    let started = Instant::now();
    while !watch.is_watching(location) && started.elapsed() < Duration::from_secs(5) && !fake.fails {
        std::thread::sleep(Duration::from_millis(5));
    }
    (watch, fake)
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

// C#: CheckoutWatchTests.The_working_tree_and_the_git_directories_are_separate_roots.
#[test]
fn the_working_tree_and_the_git_directories_are_separate_roots() {
    let root = root();
    let git_directory = root.join(".git");
    let folders = |location: &RepositoryLocation| -> Vec<String> {
        CheckoutWatch::roots(location).iter().map(|root| root.folder.clone()).collect()
    };
    assert_eq!(folders(&main_location()), [text(&root), text(&git_directory)]);
    let linked_path = std::env::temp_dir().join("simplegit-watch-tests").join("linked");
    let linked = location(git_directory.clone(), git_directory.join("worktrees").join("linked"), linked_path.clone());
    let roots = CheckoutWatch::roots(&linked);
    assert_eq!(
        roots.iter().map(|root| root.folder.clone()).collect::<Vec<_>>(),
        [text(&linked_path), text(&git_directory)]
    );
    // The linked worktree's own index is left out; the main checkout's index is a change of another checkout.
    assert!(roots[1].ignores(&text(&git_directory.join("worktrees").join("linked").join("index"))));
    assert!(!roots[1].ignores(&text(&git_directory.join("index"))));
    assert!(roots[0].ignores(&text(&linked_path.join(".git"))));
    let separate = location(
        git_directory,
        std::env::temp_dir().join("simplegit-watch-tests").join("modules").join("lib"),
        linked_path,
    );
    assert_eq!(CheckoutWatch::roots(&separate).len(), 3);
}

// C#: CheckoutWatchTests.Working_files_and_references_count_but_objects_and_the_own_index_do_not.
#[test]
fn working_files_and_references_count_but_objects_and_the_own_index_do_not() {
    let main = main_location();
    let (watch, fake) = watching(&main, Arc::default());
    assert!(watch.is_watching(&main));
    let root = root();
    let start = watch.sequence();
    fake.raise(Some(&root.join(".git").join("objects").join("ab").join("cdef")));
    fake.raise(Some(&root.join(".git").join("index")));
    fake.raise(Some(&root.join(".git").join("index.lock")));
    fake.raise(Some(&root.join(".git").join("fsmonitor--daemon").join("cookies").join("1")));
    assert_eq!(watch.sequence(), start);
    fake.raise(Some(&root.join("src").join("a.txt")));
    assert_ne!(watch.sequence(), start);
    let after_file = watch.sequence();
    fake.raise(Some(&root.join(".git").join("refs").join("heads").join("main")));
    assert_ne!(watch.sequence(), after_file);
    let after_ref = watch.sequence();
    fake.raise(None);
    assert_ne!(watch.sequence(), after_ref);
    let after_lost = watch.sequence();
    watch.mark_changed();
    assert_ne!(watch.sequence(), after_lost);
}

// C#: CheckoutWatchTests.A_folder_sequence_moves_only_for_events_below_it_or_lost_events.
#[test]
fn a_folder_sequence_moves_only_for_events_below_it_or_lost_events() {
    let (watch, fake) = watching(&main_location(), Arc::default());
    let root = root();
    let submodule = root.join("libs").join("lib-a");
    let first = watch.sequence_under(&submodule);
    assert!(first.is_some());
    fake.raise(Some(&root.join("README.md")));
    fake.raise(Some(&root.join("libs").join("lib-ab").join("x.txt"))); // a sibling whose name starts the same
    assert_eq!(watch.sequence_under(&submodule), first);
    fake.raise(Some(&submodule.join("src").join("one.txt")));
    let edited = watch.sequence_under(&submodule);
    assert_ne!(edited, first);
    fake.raise(None);
    assert_ne!(watch.sequence_under(&submodule), edited);
}

// C#: CheckoutWatchTests.A_root_that_cannot_be_watched_means_not_watching.
#[test]
fn a_root_that_cannot_be_watched_means_not_watching() {
    let main = main_location();
    let watch = CheckoutWatch::new(Some(Arc::new(FakeWatcher { fails: true, ..Default::default() })));
    watch.watch(&main);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!watch.is_watching(&main));
    assert_eq!(watch.sequence_under(&root()), None);
}

// C#: CheckoutWatchTests.Stopping_drops_the_watches_and_no_watcher_never_watches.
#[test]
fn stopping_drops_the_watches_and_no_watcher_never_watches() {
    let main = main_location();
    let (watch, fake) = watching(&main, Arc::default());
    assert_eq!(fake.watched().len(), 2);
    watch.stop();
    assert!(fake.watched().is_empty());
    assert!(!watch.is_watching(&main));
    let none = CheckoutWatch::new(None);
    none.watch(&main);
    assert!(!none.is_watching(&main));
}

/// The activation refresh against real Git with a fake watcher (C#: `RefreshSkipTests`' fixture): it reads nothing
/// while nothing changed, and reads again after an event, a lost event, a write by the app, or a change the stamps
/// see. F5 always reads.
struct Fixture {
    sandbox: Sandbox,
    repo: PathBuf,
    watcher: Arc<FakeWatcher>,
    harness: Harness,
}

impl Fixture {
    fn new(cx: &mut TestAppContext, name: &str) -> Fixture {
        Self::with(cx, name, FakeWatcher::default())
    }

    /// With watches that drain: a status after the first reads only what the watcher reported.
    fn draining(cx: &mut TestAppContext, name: &str) -> Fixture {
        Self::with(cx, name, FakeWatcher { drains: true, ..FakeWatcher::default() })
    }

    fn with(cx: &mut TestAppContext, name: &str, watcher: FakeWatcher) -> Fixture {
        let sandbox = Sandbox::new(name);
        let repo = sandbox.repository("repo", &[("a.txt", "one\n"), ("b.txt", "two\n")]);
        sandbox.write(&repo, "a.txt", "one edited\n");
        let watcher = Arc::new(watcher);
        // the watches that drain are the built-in engine's speed-up: it reads the journal
        let harness = if watcher.drains {
            // The watches start once the checkout is open. Were they running during the open read, the journal would
            // be complete from it on, and the first activation could read only what changed.
            watcher.held.store(true, std::sync::atomic::Ordering::SeqCst);
            let harness = Harness::open_native_with(cx, &repo, watcher.clone()).0;
            watcher.held.store(false, std::sync::atomic::Ordering::SeqCst);
            harness
        } else {
            Harness::open_with(cx, &repo, Some(watcher.clone()))
        };
        let controller = harness.controller.clone();
        assert!(pump(cx, |cx| controller
            .read_with(cx, |c, _| { c.session().is_some_and(|session| c.watch().is_watching(&session.location)) })));
        let fixture = Fixture { sandbox, repo, watcher, harness };
        // The read right after opening has no baseline (the watcher started after it): the first activation reads.
        fixture.activate(cx);
        fixture
    }

    /// The worktree as Git reports it, which the watches cover: the temporary folder can be an 8.3 short path.
    fn worktree(&self, cx: &mut TestAppContext) -> PathBuf {
        self.harness.controller.read_with(cx, |c, _| {
            c.session().and_then(|session| session.location.worktree_path.clone()).expect("a worktree is open")
        })
    }

    /// How the last status was read: `"incremental"` when only the journal's paths were.
    fn route(&self, cx: &mut TestAppContext) -> Option<&'static str> {
        self.harness.controller.read_with(cx, |c, _| c.session().and_then(|session| session.git.last_route("status")))
    }

    /// Activation as the shell does it after its debounce; returns whether a status was read.
    fn activate(&self, cx: &mut TestAppContext) -> bool {
        let controller = self.harness.controller.clone();
        let (generation, skipped) = controller.read_with(cx, |c, _| (c.generation(), c.refreshes_skipped()));
        controller.update(cx, |c, cx| c.refresh_if_changed(cx));
        assert!(pump(cx, |cx| controller
            .read_with(cx, |c, _| c.generation() != generation || c.refreshes_skipped() != skipped)));
        self.harness.when_idle(cx);
        controller.read_with(cx, |c, _| c.generation() != generation)
    }
}

// C#: RefreshSkipTests.An_unchanged_checkout_is_not_read_again.
#[gpui::test]
fn an_unchanged_checkout_is_not_read_again(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "unchanged");
    assert!(!fixture.activate(cx));
    assert!(!fixture.activate(cx));
}

// C#: RefreshSkipTests.An_edit_the_watcher_reports_is_read.
#[gpui::test]
fn an_edit_the_watcher_reports_is_read(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "edit");
    fixture.sandbox.write(&fixture.repo, "b.txt", "two edited\n");
    fixture.watcher.raise(Some(&fixture.worktree(cx).join("b.txt")));
    assert!(fixture.activate(cx));
    assert!(fixture.harness.unstaged_paths(cx).iter().any(|path| path == "b.txt"));
    assert!(!fixture.activate(cx));
}

// C#: RefreshSkipTests.Object_files_alone_do_not_count.
#[gpui::test]
fn object_files_alone_do_not_count(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "objects");
    fixture.watcher.raise(Some(&fixture.worktree(cx).join(".git").join("objects").join("12").join("3456")));
    assert!(!fixture.activate(cx));
}

// C#: RefreshSkipTests.Lost_events_count_as_a_change.
#[gpui::test]
fn lost_events_count_as_a_change(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "lost");
    fixture.watcher.raise(None);
    assert!(fixture.activate(cx));
}

// C#: RefreshSkipTests.A_commit_the_watcher_missed_is_seen_by_the_stamps.
#[gpui::test]
fn a_commit_the_watcher_missed_is_seen_by_the_stamps(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "missed_commit");
    run(&fixture.repo, &["commit", "-q", "-am", "Commit from a terminal"]);
    assert!(fixture.activate(cx));
    assert!(fixture.harness.unstaged_paths(cx).is_empty());
}

// C#: RefreshSkipTests.A_stash_the_watcher_missed_is_seen_by_the_stash_stamp.
#[gpui::test]
fn a_stash_the_watcher_missed_is_seen_by_the_stash_stamp(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "missed_stash");
    run(&fixture.repo, &["stash", "push", "-q"]);
    assert!(fixture.activate(cx));
}

// C#: RefreshSkipTests.A_write_by_the_app_counts_as_a_change.
#[gpui::test]
fn a_write_by_the_app_counts_as_a_change(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "app_write");
    fixture.harness.operations.update(cx, |operations, cx| {
        let operation = operations.start("Writing…", OperationOptions::WRITE, cx).unwrap();
        operations.complete(operation.id(), None, Vec::new(), cx);
    });
    assert!(fixture.activate(cx));
}

// C#: RefreshSkipTests.F5_always_reads.
#[gpui::test]
fn f5_always_reads(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx, "f5");
    let controller = fixture.harness.controller.clone();
    let generation = controller.read_with(cx, |c, _| c.generation());
    fixture.harness.refresh(cx);
    assert_ne!(controller.read_with(cx, |c, _| c.generation()), generation);
    // F5's read is a baseline too.
    assert!(!fixture.activate(cx));
}

/// The speed-up (design note `speedup-native`, 3.3): with watches that drain, a refresh reads again only the paths the
/// watcher reported, and the answer is the full read's. The read right after opening and the one after the watches
/// started are full (a change made before they ran raised no event); a commit made in a terminal (another index) is
/// read in full again.
#[gpui::test]
fn an_edit_the_watcher_reports_is_all_that_is_read_again(cx: &mut TestAppContext) {
    let fixture = Fixture::draining(cx, "edit_alone");
    assert_eq!(fixture.route(cx), Some("native"), "the first reads are full");
    fixture.sandbox.write(&fixture.repo, "b.txt", "two edited\n");
    fixture.watcher.raise(Some(&fixture.worktree(cx).join("b.txt")));
    assert!(fixture.activate(cx));
    assert_eq!(fixture.route(cx), Some("incremental"));
    let mut paths = fixture.harness.unstaged_paths(cx);
    paths.sort();
    assert_eq!(paths, ["a.txt", "b.txt"], "the kept row and the one read again");
    fixture.sandbox.write(&fixture.repo, "c.txt", "new\n");
    fixture.watcher.raise(Some(&fixture.worktree(cx).join("c.txt")));
    fixture.harness.refresh(cx);
    assert_eq!(fixture.route(cx), Some("incremental"), "F5 reads only what changed too");
    assert!(fixture.harness.unstaged_paths(cx).iter().any(|path| path == "c.txt"));
    run(&fixture.repo, &["add", "c.txt"]);
    run(&fixture.repo, &["commit", "-q", "-am", "Commit from a terminal"]);
    assert!(fixture.activate(cx));
    assert_ne!(fixture.route(cx), Some("incremental"), "another index is read in full");
    assert!(fixture.harness.unstaged_paths(cx).is_empty());
}

/// T4 (design note `speedup-native`, section 7): events the watcher lost (an injected None) and a flood of 200,000
/// events (past the journal's bound) both end in a full read with the right answer; the next edit is read alone again.
#[gpui::test]
fn lost_events_and_a_flood_of_events_end_in_a_full_read(cx: &mut TestAppContext) {
    let fixture = Fixture::draining(cx, "flood");
    let worktree = fixture.worktree(cx);
    fixture.sandbox.write(&fixture.repo, "b.txt", "two edited\n");
    fixture.watcher.raise(Some(&worktree.join("b.txt")));
    assert!(fixture.activate(cx));
    assert_eq!(fixture.route(cx), Some("incremental"));

    fixture.sandbox.write(&fixture.repo, "lost.txt", "written while events were lost\n");
    fixture.watcher.raise(None);
    assert!(fixture.activate(cx));
    assert_eq!(fixture.route(cx), Some("native"), "lost events: a full read");
    assert!(fixture.harness.unstaged_paths(cx).iter().any(|path| path == "lost.txt"));

    fixture.sandbox.write(&fixture.repo, "flood/kept.txt", "kept\n");
    for n in 0..200_000 {
        fixture.watcher.raise(Some(&worktree.join(format!("flood/gone{}.tmp", n % 1000))));
    }
    assert!(fixture.activate(cx));
    assert_eq!(fixture.route(cx), Some("native"), "a flood: a full read");
    let mut paths = fixture.harness.unstaged_paths(cx);
    paths.sort();
    assert_eq!(paths, ["a.txt", "b.txt", "flood/kept.txt", "lost.txt"]);

    fixture.sandbox.write(&fixture.repo, "a.txt", "one edited again\n");
    fixture.watcher.raise(Some(&worktree.join("a.txt")));
    assert!(fixture.activate(cx));
    assert_eq!(fixture.route(cx), Some("incremental"), "after the full read the journal answers again");
}
