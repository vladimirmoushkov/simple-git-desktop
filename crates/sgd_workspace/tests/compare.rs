//! The page "Compare branches" through the real shell over real repositories: which sides and view it opens with, what
//! each view lists, and what a refresh, a moved branch, a busy repository or a cancelled read leave on the page.

mod common;

use std::path::{Path, PathBuf};

use gpui::TestAppContext;
use sgd_core::DiffKind;
use sgd_workspace::shell::ViewStateKind;
use sgd_workspace::workflow::{CompareEvent, CompareSide, CompareView, CompareWorkflow, WorkspaceView};

use common::{Harness, Sandbox, drain, pump, run};

fn local(name: &str) -> CompareSide {
    CompareSide::Branch(format!("refs/heads/{name}"))
}

fn id(directory: &Path, revision: &str) -> String {
    run(directory, &["rev-parse", revision]).trim().to_string()
}

/// `feature` (checked out) has 2 commits `main` does not have, `main` has 3 that `feature` does not have.
fn repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    let repository = sandbox.repository(name, &[("README.md", "# test\n"), ("a.txt", "a\n")]);
    run(&repository, &["switch", "--quiet", "-c", "feature"]);
    sandbox.write(&repository, "feature.txt", "one\n");
    sandbox.commit(&repository, "Feature one");
    sandbox.write(&repository, "a.txt", "changed\n");
    sandbox.commit(&repository, "Feature two");
    run(&repository, &["switch", "--quiet", "main"]);
    for number in 1..=3 {
        sandbox.write(&repository, &format!("main-{number}.txt"), "main\n");
        sandbox.commit(&repository, &format!("Main {number}"));
    }
    run(&repository, &["switch", "--quiet", "feature"]);
    repository
}

struct Page {
    app: Harness,
    compare: gpui::Entity<CompareWorkflow>,
}

impl Page {
    fn of(cx: &mut TestAppContext, checkout: &Path) -> Page {
        let app = Harness::open(cx, checkout);
        let compare = app.controller.read_with(cx, |controller, _| controller.compare().clone());
        Page { app, compare }
    }

    fn open(cx: &mut TestAppContext, checkout: &Path, two: Option<CompareSide>) -> Page {
        let page = Page::of(cx, checkout);
        page.show(cx, two);
        page
    }

    fn show(&self, cx: &mut TestAppContext, two: Option<CompareSide>) {
        self.app.controller.update(cx, |controller, cx| controller.open_compare(two, cx));
        self.settle(cx);
    }

    fn settle(&self, cx: &mut TestAppContext) {
        self.app.when_idle(cx);
        let idle = |cx: &mut TestAppContext| {
            let comparison = self.compare.read_with(cx, |compare, _| compare.comparison().clone());
            self.compare.read_with(cx, |compare, _| compare.is_idle())
                && comparison.read_with(cx, |comparison, _| comparison.is_idle())
        };
        assert!(pump(cx, idle), "the page did not become idle");
    }

    fn do_(
        &self,
        cx: &mut TestAppContext,
        what: impl FnOnce(&mut CompareWorkflow, &mut gpui::Context<CompareWorkflow>),
    ) {
        self.compare.update(cx, what);
        self.settle(cx);
    }

    fn refresh(&self, cx: &mut TestAppContext) {
        self.app.refresh(cx);
        self.settle(cx);
    }

    /// What a refresh asks of the page (`by_person`: F5), without waiting for the answers.
    fn enter(&self, cx: &mut TestAppContext, by_person: bool) {
        let session = self.app.controller.read_with(cx, |controller, _| controller.session().cloned()).unwrap();
        self.compare.update(cx, |compare, cx| compare.enter(session, by_person, cx));
    }

    fn view(&self, cx: &mut TestAppContext) -> CompareView {
        self.compare.read_with(cx, |compare, _| compare.view())
    }

    fn counts(&self, cx: &mut TestAppContext) -> Option<(usize, usize)> {
        self.compare.read_with(cx, |compare, _| compare.counts())
    }

    fn names(&self, cx: &mut TestAppContext) -> (String, String) {
        self.compare.read_with(cx, |compare, _| (compare.side_name(true), compare.side_name(false)))
    }

    fn subjects(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.compare
            .read_with(cx, |compare, _| compare.commits().iter().map(|item| item.commit.subject.clone()).collect())
    }

    fn files(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.compare.read_with(cx, |compare, _| compare.visible_files().iter().map(|file| file.path.clone()).collect())
    }

    fn file(&self, cx: &mut TestAppContext) -> Option<String> {
        self.compare.read_with(cx, |compare, _| compare.selected_file().map(|file| file.path.clone()))
    }

    fn summary(&self, cx: &mut TestAppContext) -> String {
        self.compare.read_with(cx, |compare, _| compare.summary().to_string())
    }

    fn files_summary(&self, cx: &mut TestAppContext) -> String {
        self.compare.read_with(cx, |compare, _| compare.files_summary().to_string())
    }

    /// What the list of commits (else of files) says in place of rows.
    fn message(&self, cx: &mut TestAppContext, commits: bool) -> (ViewStateKind, String) {
        let state = self.compare.read_with(cx, |compare, _| {
            if commits { compare.commits_state().clone() } else { compare.files_state().clone() }
        });
        state.read_with(cx, |state, _| (state.kind(), state.message().to_string()))
    }

    /// The ends of the selected file's comparison: the old and the new commit.
    fn compared(&self, cx: &mut TestAppContext) -> Option<(Option<String>, Option<String>)> {
        let comparison = self.compare.read_with(cx, |compare, _| compare.comparison().clone());
        comparison.read_with(cx, |comparison, _| {
            comparison.request().map(|request| {
                assert_eq!(request.kind, DiffKind::Commit);
                (request.parent.clone(), request.commit.clone())
            })
        })
    }

    fn select_commit(&self, cx: &mut TestAppContext, index: usize) {
        let item = self.compare.read_with(cx, |compare, _| compare.commits()[index].clone());
        self.do_(cx, |compare, cx| compare.select_commit(Some(item), cx));
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[gpui::test]
fn it_opens_with_the_checked_out_branch_and_main(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "defaults");
    run(&checkout, &["branch", "master", "main"]);
    let page = Page::open(cx, &checkout, None);
    assert_eq!(page.names(cx), ("feature".into(), "main".into()));
    assert_eq!(page.counts(cx), Some((2, 3)));
    assert_eq!(page.app.controller.read_with(cx, |c, _| c.view()), WorkspaceView::History);
    let shown = page.app.controller.read_with(cx, |c, cx| c.active_comparison(cx));
    assert_eq!(shown, page.compare.read_with(cx, |compare, _| compare.comparison().clone()));

    // Without a local main: master.
    page.do_(cx, |compare, cx| compare.close(cx));
    run(&checkout, &["branch", "--quiet", "-m", "main", "trunk"]);
    let page = Page::open(cx, &checkout, None);
    assert_eq!(page.names(cx), ("feature".into(), "master".into()));
    // The named branch wins.
    page.show(cx, Some(local("trunk")));
    assert_eq!(page.names(cx), ("feature".into(), "trunk".into()));
}

#[gpui::test]
fn the_view_it_opens_with_follows_the_counts(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "views");
    let tree = id(&checkout, "HEAD^{tree}");
    let alone = run(&checkout, &["commit-tree", "-m", "alone", &tree]);
    run(&checkout, &["branch", "unrelated", alone.trim()]);
    run(&checkout, &["branch", "older", "feature~1"]);
    run(&checkout, &["branch", "newer", "feature"]);
    run(&checkout, &["switch", "--quiet", "older"]);
    let page = Page::open(cx, &checkout, Some(local("main")));
    assert_eq!((page.view(cx), page.counts(cx)), (CompareView::Ahead, Some((1, 3))));
    page.show(cx, Some(local("newer")));
    assert_eq!((page.view(cx), page.counts(cx)), (CompareView::Behind, Some((0, 1))));
    assert_eq!(page.subjects(cx), strings(&["Feature two"]));
    page.show(cx, Some(local("unrelated")));
    assert_eq!(page.view(cx), CompareView::Differences);
    run(&checkout, &["switch", "--quiet", "newer"]);
    page.refresh(cx);
    page.show(cx, Some(local("feature")));
    assert_eq!((page.view(cx), page.counts(cx)), (CompareView::Differences, Some((0, 0))));
}

#[gpui::test]
fn each_view_lists_its_commits_and_files_and_shows_the_first(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "lists");
    let (feature, main, base) = (id(&checkout, "feature"), id(&checkout, "main"), id(&checkout, "feature~2"));
    let page = Page::open(cx, &checkout, None);

    assert_eq!(page.subjects(cx), strings(&["Feature two", "Feature one"]));
    assert_eq!(page.summary(cx), "2 commits that main does not have");
    assert_eq!(page.files(cx), strings(&["a.txt", "feature.txt"]));
    assert_eq!(page.files_summary(cx), "2 files changed on feature since it split from main");
    assert_eq!(page.file(cx).as_deref(), Some("a.txt"));
    assert_eq!(page.compared(cx), Some((Some(base.clone()), Some(feature.clone()))));

    page.do_(cx, |compare, cx| compare.set_view(CompareView::Behind, cx));
    assert_eq!(page.subjects(cx), strings(&["Main 3", "Main 2", "Main 1"]));
    assert_eq!(page.summary(cx), "3 commits that feature does not have");
    assert_eq!(page.files(cx), strings(&["main-1.txt", "main-2.txt", "main-3.txt"]));
    assert_eq!(page.files_summary(cx), "3 files changed on main since it split from feature");
    assert_eq!(page.compared(cx), Some((Some(base), Some(main.clone()))));

    page.do_(cx, |compare, cx| compare.set_view(CompareView::Differences, cx));
    assert!(page.subjects(cx).is_empty());
    assert_eq!(page.files(cx), strings(&["a.txt", "feature.txt", "main-1.txt", "main-2.txt", "main-3.txt"]));
    assert_eq!(page.files_summary(cx), "5 files differ");
    assert_eq!(page.summary(cx), "From main to feature: green is what feature has");
    assert_eq!(page.compared(cx), Some((Some(main), Some(feature))));

    page.do_(cx, |compare, cx| compare.set_file_filter("MAIN-2", cx));
    assert_eq!(page.files(cx), strings(&["main-2.txt"]));
    assert_eq!(page.files_summary(cx), "1 of 5 files");
    page.do_(cx, |compare, cx| compare.set_file_filter("zzz", cx));
    assert_eq!(page.message(cx, false).1, "No changed file matches “zzz”");
}

#[gpui::test]
fn a_commit_narrows_the_files_and_back_widens_them(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "narrow");
    let (one, before) = (id(&checkout, "feature~1"), id(&checkout, "feature~2"));
    let page = Page::open(cx, &checkout, None);
    page.select_commit(cx, 1);
    assert_eq!(page.files(cx), strings(&["feature.txt"]));
    assert_eq!(page.files_summary(cx), format!("{} · 1 changed file", &one[..8]), "the ID as in the commit's row");
    assert_eq!(page.compared(cx), Some((Some(before), Some(one))));
    page.do_(cx, |compare, cx| compare.back(cx));
    assert_eq!(page.files(cx), strings(&["a.txt", "feature.txt"]));
    assert!(page.compare.read_with(cx, |compare, _| compare.is_open()));
    page.do_(cx, |compare, cx| compare.back(cx));
    assert!(!page.compare.read_with(cx, |compare, _| compare.is_open()));
}

#[gpui::test]
fn swap_exchanges_the_sides_and_reads_only_reversed_differences(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "swap");
    let (feature, main) = (id(&checkout, "feature"), id(&checkout, "main"));
    let page = Page::open(cx, &checkout, None);
    let files = page.compare.read_with(cx, |compare, _| compare.files().clone());

    page.compare.update(cx, |compare, cx| compare.swap(cx));
    // Nothing is read: the lists are the same ones.
    assert!(page.compare.read_with(cx, |compare, _| compare.is_idle()));
    assert_eq!(page.names(cx), ("main".into(), "feature".into()));
    assert_eq!((page.view(cx), page.counts(cx)), (CompareView::Behind, Some((3, 2))));
    assert_eq!(page.subjects(cx), strings(&["Feature two", "Feature one"]));
    assert!(std::sync::Arc::ptr_eq(&files, &page.compare.read_with(cx, |compare, _| compare.files().clone())));
    assert_eq!(page.summary(cx), "2 commits that main does not have");
    assert_eq!(page.files_summary(cx), "2 files changed on feature since it split from main");

    page.do_(cx, |compare, cx| compare.set_view(CompareView::Differences, cx));
    page.compare.update(cx, |compare, cx| compare.swap(cx));
    assert!(!page.compare.read_with(cx, |compare, _| compare.is_idle()), "the reversed differences are read");
    page.settle(cx);
    assert_eq!(page.names(cx), ("feature".into(), "main".into()));
    assert_eq!(page.compared(cx), Some((Some(main), Some(feature))));
}

#[gpui::test]
fn the_commits_are_paged(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = sandbox.init("paged");
    sandbox.import(&checkout, 205, "Commit");
    run(&checkout, &["switch", "--quiet", "-c", "start", "main~203"]);
    run(&checkout, &["switch", "--quiet", "main"]);
    let page = Page::open(cx, &checkout, Some(local("start")));
    let shown = |cx: &mut TestAppContext| {
        page.compare.read_with(cx, |compare, _| {
            (compare.commits().len(), compare.pager_text(), compare.can_go_newer(), compare.can_go_older())
        })
    };
    assert_eq!(shown(cx), (200, "1–200 of 203".into(), false, true));
    page.select_commit(cx, 0);
    page.do_(cx, |compare, cx| compare.older_page(cx));
    assert_eq!(shown(cx), (3, "201–203 of 203".into(), true, false));
    assert!(page.compare.read_with(cx, |compare, _| compare.selected_commit().is_none()));
    page.do_(cx, |compare, cx| compare.newer_page(cx));
    assert_eq!(shown(cx).1, "1–200 of 203");
}

#[gpui::test]
fn a_branch_that_moved_is_read_again_and_the_selection_stays(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "moved");
    let page = Page::open(cx, &checkout, None);
    page.select_commit(cx, 1);
    let file = page.file(cx);
    sandbox.write(&checkout, "later.txt", "later\n");
    sandbox.commit(&checkout, "Feature three");
    page.refresh(cx);
    assert_eq!(page.counts(cx), Some((3, 3)));
    assert_eq!(page.subjects(cx), strings(&["Feature three", "Feature two", "Feature one"]));
    let selected =
        page.compare.read_with(cx, |compare, _| compare.selected_commit().map(|item| item.commit.subject.clone()));
    assert_eq!(selected.as_deref(), Some("Feature one"));
    assert_eq!(page.file(cx), file);
    assert_eq!(page.view(cx), CompareView::Ahead);

    // All of it: a file that is still listed stays selected; a page turn and a refresh keep the view.
    page.do_(cx, |compare, cx| compare.back(cx));
    let second = page.compare.read_with(cx, |compare, _| compare.visible_files()[1].clone());
    page.do_(cx, |compare, cx| compare.select_file(Some(second), cx));
    let kept = page.file(cx);
    run(&checkout, &["reset", "--quiet", "--hard", "main"]);
    run(&checkout, &["commit", "--quiet", "--allow-empty", "-m", "Again"]);
    sandbox.write(&checkout, "feature.txt", "one\n");
    sandbox.commit(&checkout, "Feature again");
    page.refresh(cx);
    assert_eq!(page.counts(cx), Some((2, 0)));
    assert_eq!(page.file(cx), kept);
}

#[gpui::test]
fn a_deleted_branch_is_named_and_the_other_side_stays(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "deleted");
    run(&checkout, &["branch", "topic", "main"]);
    let page = Page::open(cx, &checkout, Some(local("topic")));
    run(&checkout, &["branch", "--quiet", "-D", "topic"]);
    page.refresh(cx);
    let gone = "The branch topic no longer exists. Choose another one.";
    assert_eq!(page.message(cx, true), (ViewStateKind::Empty, gone.into()));
    assert_eq!(page.message(cx, false), (ViewStateKind::Empty, gone.into()));
    assert_eq!(page.counts(cx), None);
    assert!(page.files(cx).is_empty() && page.compared(cx).is_none());
    assert_eq!(page.names(cx).0, "feature");
    page.do_(cx, |compare, cx| compare.set_side(false, local("main"), cx));
    assert_eq!(page.counts(cx), Some((2, 3)));
}

#[gpui::test]
fn a_refresh_without_a_change_reads_nothing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "unchanged");
    let page = Page::open(cx, &checkout, None);
    let lists = |cx: &mut TestAppContext| {
        page.compare.read_with(cx, |compare, _| (compare.commits().clone(), compare.files().clone()))
    };
    let (commits, files) = lists(cx);
    // An automatic refresh: the window was activated again.
    sandbox.write(&checkout, "untracked.txt", "new\n");
    page.app.controller.update(cx, |controller, cx| controller.refresh(true, cx));
    page.settle(cx);
    let (after_commits, after_files) = lists(cx);
    assert!(std::sync::Arc::ptr_eq(&commits, &after_commits));
    assert!(std::sync::Arc::ptr_eq(&files, &after_files));
    // F5 reads the files again, since two settings can change them (`f5_is_not_lost_on_the_other_tab_or_in_a_busy_repository`).
    // Where they are the same, the list stays the same one.
    page.refresh(cx);
    let (after_commits, after_files) = lists(cx);
    assert!(std::sync::Arc::ptr_eq(&commits, &after_commits));
    assert!(std::sync::Arc::ptr_eq(&files, &after_files));
}

#[gpui::test]
fn the_latest_choice_wins(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "latest");
    run(&checkout, &["branch", "older", "main~2"]);
    let page = Page::open(cx, &checkout, None);
    page.compare.update(cx, |compare, cx| {
        compare.set_side(false, local("older"), cx);
        compare.set_side(false, local("main"), cx);
        compare.set_view(CompareView::Differences, cx);
        compare.set_side(false, local("older"), cx);
    });
    page.settle(cx);
    drain(cx, 100);
    assert_eq!(page.names(cx).1, "older");
    assert_eq!(page.counts(cx), Some((2, 1)));
    assert_eq!(page.subjects(cx), strings(&["Feature two", "Feature one"]));
    assert_eq!(page.files(cx), strings(&["a.txt", "feature.txt"]));
}

#[gpui::test]
fn cancelling_offers_try_again(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "cancelled");
    let page = Page::of(cx, &checkout);
    page.app.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    assert!(page.app.operations.update(cx, |operations, cx| operations.cancel(cx)));
    page.settle(cx);
    assert_eq!(page.message(cx, true), (ViewStateKind::Empty, "Comparing was cancelled".into()));
    let state = page.compare.read_with(cx, |compare, _| compare.commits_state().clone());
    let again = state.read_with(cx, |state, _| {
        assert_eq!(state.action_label().map(|label| label.to_string()).as_deref(), Some("Try again"));
        state.action().cloned().expect("an action")
    });
    assert!(!page.app.operations.read_with(cx, |operations, _| operations.has_error()));
    let window = cx.add_empty_window();
    window.update(|window, cx| again(window, cx));
    page.settle(cx);
    assert_eq!(page.counts(cx), Some((2, 3)));
}

#[gpui::test]
fn a_busy_repository_keeps_what_is_shown(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "busy");
    let page = Page::open(cx, &checkout, None);
    run(&checkout, &["commit", "--quiet", "--allow-empty", "-m", "Feature three"]);
    page.app.controller.read_with(cx, |controller, _| controller.find_reading_busy_next("compare"));
    page.refresh(cx);
    assert_eq!(page.counts(cx), Some((2, 3)));
    assert_eq!(page.subjects(cx).len(), 2);
    assert!(!page.app.operations.read_with(cx, |operations, _| operations.has_error()));
    page.refresh(cx);
    assert_eq!(page.counts(cx), Some((3, 3)));

    // A list found busy says so and is read with the next refresh.
    page.app.controller.read_with(cx, |controller, _| controller.find_reading_busy_next("compare-commits"));
    page.do_(cx, |compare, cx| compare.set_view(CompareView::Behind, cx));
    assert_eq!(page.message(cx, true).0, ViewStateKind::Empty);
    page.refresh(cx);
    assert_eq!(page.subjects(cx).len(), 3);

    // Files that are listed stay, without a sentence over them.
    let files = page.files(cx);
    page.app.controller.read_with(cx, |controller, _| controller.find_reading_busy_next("compare-files"));
    page.refresh(cx);
    assert_eq!(page.files(cx), files);
    assert_eq!(page.message(cx, false).0, ViewStateKind::Content);
}

#[gpui::test]
fn the_same_commit_no_common_commit_and_no_files_have_their_words(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "words");
    let tree = id(&checkout, "HEAD^{tree}");
    let alone = run(&checkout, &["commit-tree", "-m", "alone", &tree]);
    run(&checkout, &["branch", "unrelated", alone.trim()]);
    run(&checkout, &["branch", "copy", "feature"]);
    let same = run(&checkout, &["commit-tree", "-m", "same files", "-p", "feature", &tree]);
    run(&checkout, &["branch", "empty", same.trim()]);

    let page = Page::open(cx, &checkout, Some(local("copy")));
    let both = "Both are at the same commit";
    assert_eq!(page.message(cx, false).1, both);
    page.do_(cx, |compare, cx| compare.set_view(CompareView::Ahead, cx));
    assert_eq!(page.message(cx, true).1, both);

    page.show(cx, Some(local("empty")));
    assert_eq!(page.view(cx), CompareView::Behind);
    assert_eq!(page.message(cx, false).1, "No changed files to show");
    assert_eq!(page.files_summary(cx), "", "the list says it");
    page.do_(cx, |compare, cx| compare.set_view(CompareView::Ahead, cx));
    assert_eq!(page.message(cx, true).1, "empty has every commit of feature");
    page.do_(cx, |compare, cx| compare.set_view(CompareView::Differences, cx));
    assert_eq!(page.message(cx, false).1, "No differences to show");
    assert_eq!(page.files_summary(cx), "");

    page.show(cx, Some(local("unrelated")));
    page.do_(cx, |compare, cx| compare.set_view(CompareView::Ahead, cx));
    assert_eq!(page.message(cx, false).1, "These branches have no common commit. See Differences.");
    assert!(page.compared(cx).is_none());
}

#[gpui::test]
fn uncommitted_changes_are_named_only_for_the_checked_out_side(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "dirty");
    run(&checkout, &["branch", "topic", "main"]);
    sandbox.write(&checkout, "a.txt", "dirty\n");
    let page = Page::open(cx, &checkout, None);
    let notes = |cx: &mut TestAppContext| page.compare.read_with(cx, |compare, _| compare.notes());
    assert_eq!(notes(cx), vec!["Uncommitted changes are not included"]);
    page.do_(cx, |compare, cx| compare.set_side(true, local("topic"), cx));
    assert!(notes(cx).is_empty());
    page.do_(cx, |compare, cx| compare.set_side(false, local("feature"), cx));
    assert_eq!(notes(cx), vec!["Uncommitted changes are not included"]);
}

#[gpui::test]
fn a_detached_head_is_a_side(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "detached");
    run(&checkout, &["switch", "--quiet", "--detach"]);
    let page = Page::open(cx, &checkout, None);
    assert_eq!(page.names(cx), ("Detached HEAD".into(), "main".into()));
    assert_eq!(page.counts(cx), Some((2, 3)));
    let offered = page.compare.read_with(cx, |compare, _| (compare.branches_for(true), compare.branches_for(false)));
    let names = |list: &[sgd_workspace::workflow::HistoryBranch]| {
        list.iter().map(|branch| branch.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(names(&offered.0), strings(&["Detached HEAD", "feature"]));
    assert_eq!(names(&offered.1), strings(&["feature", "main"]));
}

#[gpui::test]
fn the_second_side_is_remembered_until_the_checkout_closes(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "remembered");
    run(&checkout, &["branch", "topic", "main"]);
    let page = Page::open(cx, &checkout, Some(local("topic")));
    page.do_(cx, |compare, cx| compare.close(cx));
    page.show(cx, None);
    assert_eq!(page.names(cx).1, "topic");
    page.app.controller.update(cx, |controller, cx| controller.close(cx));
    page.app.when_idle(cx);
    assert!(!page.compare.read_with(cx, |compare, _| compare.is_open()));
    let other = repository(&sandbox, "another");
    run(&other, &["branch", "topic", "main"]);
    let page = Page::open(cx, &other, None);
    assert_eq!(page.names(cx).1, "main");
}

#[gpui::test]
fn leaving_shows_history_as_it_was(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "leaving");
    let page = Page::of(cx, &checkout);
    page.app.enter_history(cx);
    let history = |cx: &mut TestAppContext| {
        page.app.history.read_with(cx, |history, _| {
            (history.commits().len(), history.selected_commit().map(|item| item.commit.id.clone()))
        })
    };
    let before = history(cx);
    page.show(cx, None);
    // To Changes and back: the page is still there, with what was selected.
    page.select_commit(cx, 1);
    page.app.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::Changes, cx));
    page.settle(cx);
    page.app.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::History, cx));
    page.settle(cx);
    assert!(page.compare.read_with(cx, |compare, _| compare.is_open() && compare.selected_commit().is_some()));
    assert_eq!(page.files(cx), strings(&["feature.txt"]));
    assert!(page.compared(cx).is_some());

    page.do_(cx, |compare, cx| compare.close(cx));
    page.app.wait_commits(cx);
    assert_eq!(history(cx), before);
    let shown = page.app.controller.read_with(cx, |c, cx| c.active_comparison(cx));
    assert_eq!(shown, page.app.history.read_with(cx, |history, _| history.comparison().clone()));
}

#[gpui::test]
fn the_file_commands_act_on_the_compared_file(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "commands");
    let page = Page::open(cx, &checkout, None);
    let comparison = page.app.controller.read_with(cx, |c, cx| c.active_comparison(cx));
    let path = comparison.read_with(cx, |comparison, _| comparison.request().map(|request| request.path.clone()));
    assert_eq!(path.as_deref(), Some("a.txt"));
    let shown = comparison.read_with(cx, |comparison, cx| {
        let said = comparison.state().read(cx).message().to_string();
        (comparison.document().is_some(), comparison.is_idle(), comparison.is_loading(), said)
    });
    assert!(shown.0, "{shown:?}");
}

#[gpui::test]
fn it_works_while_a_write_runs_and_in_a_bare_repository(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "source");
    let bare = sandbox.path(&["bare.git"]);
    run(&checkout, &["clone", "--quiet", "--bare", checkout.to_str().unwrap(), bare.to_str().unwrap()]);
    let page = Page::open(cx, &bare, Some(local("main")));
    assert_eq!((page.names(cx), page.counts(cx)), (("feature".into(), "main".into()), Some((2, 3))));
    assert_eq!(page.files(cx), strings(&["a.txt", "feature.txt"]));

    let page = Page::of(cx, &checkout);
    let write = page.app.operations.update(cx, |operations, cx| {
        operations.start("Writing…", sgd_workspace::operations::OperationOptions::WRITE, cx).expect("free")
    });
    page.app.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    let compare = page.compare.clone();
    assert!(pump(cx, |cx| compare.read_with(cx, |compare, _| compare.is_idle() && !compare.files().is_empty())));
    assert_eq!(page.counts(cx), Some((2, 3)));
    page.app.operations.update(cx, |operations, cx| operations.complete(write.id(), None, Vec::new(), cx));
}

#[gpui::test]
fn a_file_of_a_bare_repository_is_compared(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "source");
    let bare = sandbox.path(&["bare.git"]);
    run(&checkout, &["clone", "--quiet", "--bare", checkout.to_str().unwrap(), bare.to_str().unwrap()]);
    let page = Page::open(cx, &bare, Some(local("main")));
    assert_eq!(page.file(cx).as_deref(), Some("a.txt"));
    let comparison = page.compare.read_with(cx, |compare, _| compare.comparison().clone());
    let shown = |cx: &mut TestAppContext| {
        comparison.read_with(cx, |comparison, _| {
            comparison.document().is_some_and(|shown| shown.document.status() == sgd_model::Status::Complete)
        })
    };
    let arrived = pump(cx, shown);
    let said = comparison.read_with(cx, |comparison, cx| comparison.state().read(cx).message().to_string());
    assert!(arrived, "the file's comparison was not shown: {said}");
    let (old, new) = comparison.read_with(cx, |comparison, _| {
        let document = &comparison.document().unwrap().document;
        let lines = |side: &[u32]| -> Vec<String> {
            side.iter()
                .filter(|&&id| id != sgd_model::FILLER)
                .map(|&id| document.row(id))
                .filter(|row| row.is_change())
                .map(|row| row.text().to_string())
                .collect()
        };
        (lines(document.old_side()), lines(document.new_side()))
    });
    // (from main, the other branch, to feature: what `git diff main feature -- a.txt` shows)
    assert_eq!((old, new), (strings(&["a"]), strings(&["changed"])));
}

/// Puts a link into the index at `path`; nothing is made in the working folder, so no right to make links is needed.
fn put_link(checkout: &Path, path: &str, goal: &str) {
    let file = checkout.join(".git").join("goal");
    std::fs::write(&file, goal).unwrap();
    let blob = run(checkout, &["hash-object", "-w", "--no-filters", "--", &file.to_string_lossy()]).trim().to_string();
    run(checkout, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},{path}")]);
}

/// A file that is a link on the other branch: the list names the change, and the comparison has both parts.
#[gpui::test]
fn a_file_that_is_a_link_on_the_other_branch_shows_both(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "links");
    put_link(&checkout, "a.txt", "feature.txt");
    run(&checkout, &["commit", "-q", "-m", "A link"]);
    run(&checkout, &["reset", "-q", "--hard"]);
    let page = Page::open(cx, &checkout, None);
    for (view, swapped) in
        [(CompareView::Ahead, false), (CompareView::Differences, false), (CompareView::Differences, true)]
    {
        page.do_(cx, |compare, cx| compare.set_view(view, cx));
        if swapped {
            page.do_(cx, |compare, cx| compare.swap(cx));
        }
        let row = page.compare.read_with(cx, |compare, _| compare.selected_file().cloned()).unwrap();
        assert_eq!((row.path.as_str(), row.status_word.as_str()), ("a.txt", "Type changed"), "{view:?} {swapped}");
        assert!(row.accessible_name().contains("Type changed"), "{}", row.accessible_name());
        let comparison = page.compare.read_with(cx, |compare, _| compare.comparison().clone());
        comparison.read_with(cx, |comparison, _| {
            let shown = comparison.document().expect("a comparison");
            let document = &shown.document;
            let lines = |side: &[u32]| side.iter().map(|&id| document.row(id).text().to_string()).collect::<Vec<_>>();
            let (file, link) = (strings(&["a"]), strings(&["feature.txt"]));
            let expected = if swapped { (link, file) } else { (file, link) };
            assert_eq!((lines(document.old_side()), lines(document.new_side())), expected, "{view:?} {swapped}");
            assert_eq!(document.state_label().as_deref(), Some("Type changed"));
            assert!(shown.has_rows() && document.header.is_symlink);
        });
    }
}

/// The files follow the `ignore` setting of a submodule that the branch moved: both lists, all files since the split and
/// those of one commit, are read again when they are chosen again.
#[gpui::test]
fn a_hidden_submodule_leaves_the_files_and_comes_back(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let repo = sandbox.repository("hidden", &[("a.txt", "a\n")]);
    run(&repo, &["switch", "--quiet", "-c", "feature"]);
    sandbox.write(&repo, "a.txt", "b\n");
    sandbox.write(&repo, ".gitmodules", "[submodule \"lib\"]\n\tpath = vendor/lib\n");
    run(&repo, &["add", "-A"]);
    run(&repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{},vendor/lib", "a".repeat(40))]);
    sandbox.commit_staged(&repo, "Link");
    let page = Page::open(cx, &repo, Some(local("main")));
    for (rule, expected) in [
        ("none", &[".gitmodules", "a.txt", "vendor/lib"][..]),
        ("all", &[".gitmodules", "a.txt"][..]),
        ("dirty", &[".gitmodules", "a.txt", "vendor/lib"][..]),
    ] {
        run(&repo, &["config", "submodule.lib.ignore", rule]);
        let of_git = run(&repo, &["diff", "--name-only", "main", "feature"]);
        assert_eq!(of_git.lines().collect::<Vec<_>>(), expected, "{rule}");
        page.select_commit(cx, 0);
        assert_eq!(page.files(cx), expected, "one commit, {rule}");
        page.do_(cx, |compare, cx| compare.select_commit(None, cx));
        assert_eq!(page.files(cx), expected, "all files, {rule}");
    }
}

/// A setting can hide the only thing that differs. Nothing then claims that nothing differs, neither here nor in History.
#[gpui::test]
fn where_only_a_hidden_submodule_differs_nothing_claims_that_all_is_the_same(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let modules = "[submodule \"lib\"]\n\tpath = vendor/lib\n";
    let repo = sandbox.repository("only-hidden", &[("a.txt", "a\n"), (".gitmodules", modules)]);
    let link = |to: &str| format!("160000,{},vendor/lib", to.repeat(40));
    run(&repo, &["update-index", "--add", "--cacheinfo", &link("a")]);
    sandbox.commit_staged(&repo, "Link");
    run(&repo, &["switch", "--quiet", "-c", "feature"]);
    run(&repo, &["update-index", "--cacheinfo", &link("b")]);
    sandbox.commit_staged(&repo, "Move the link");
    run(&repo, &["config", "submodule.lib.ignore", "all"]);
    assert_eq!(run(&repo, &["diff", "--name-only", "main", "feature"]), "");
    assert_ne!(id(&repo, "main^{tree}"), id(&repo, "feature^{tree}"), "they differ all the same");

    let page = Page::open(cx, &repo, Some(local("main")));
    assert_eq!((page.view(cx), page.files(cx).len()), (CompareView::Ahead, 0));
    assert_eq!(page.message(cx, false), (ViewStateKind::Empty, "No changed files to show".into()));
    assert_eq!(page.files_summary(cx), "");
    page.select_commit(cx, 0);
    let one_commit = "No changes to show in this commit";
    assert_eq!(page.message(cx, false), (ViewStateKind::Empty, one_commit.into()));
    assert_eq!(page.files_summary(cx), format!("{} · No files to show", &id(&repo, "feature")[..8]));
    page.do_(cx, |compare, cx| compare.set_view(CompareView::Differences, cx));
    assert_eq!(page.message(cx, false), (ViewStateKind::Empty, "No differences to show".into()));
    assert_eq!(page.files_summary(cx), "");

    page.do_(cx, |compare, cx| compare.close(cx));
    page.app.wait_commits(cx);
    let (state, summary) = page
        .app
        .history
        .read_with(cx, |history, _| (history.files_state().clone(), history.files_summary().to_string()));
    assert_eq!(state.read_with(cx, |state, _| state.message().to_string()), one_commit);
    assert_eq!(summary, "No files to show");
}

/// How two commits stand to each other can change while both stay: F5 counts again.
#[gpui::test]
fn a_refresh_counts_again_after_more_of_the_history_was_fetched(cx: &mut TestAppContext) {
    for background in [false, true] {
        counts_again_after_a_fetch(cx, background);
    }
}

fn counts_again_after_a_fetch(cx: &mut TestAppContext, background: bool) {
    let sandbox = Sandbox::new("compare");
    let source = repository(&sandbox, "source");
    let clone = sandbox.path(&["clone"]);
    let url = format!("file://{}", source.display());
    let clone_text = clone.to_str().unwrap();
    run(&source, &["clone", "--quiet", "--depth", "1", "--no-single-branch", &url, clone_text]);
    let page = Page::open(cx, &clone, Some(CompareSide::Branch("refs/remotes/origin/main".into())));
    let notes = |cx: &mut TestAppContext| page.compare.read_with(cx, |compare, _| compare.notes());
    assert_eq!(page.counts(cx), Some((1, 1)));
    assert_eq!(notes(cx).len(), 1, "a note that only part of the history is here");

    run(&clone, &["fetch", "--quiet", "--unshallow"]);
    page.app.controller.update(cx, |controller, cx| controller.refresh(background, cx));
    page.settle(cx);
    let of_git = run(&clone, &["rev-list", "--left-right", "--count", "feature...origin/main"]);
    assert_eq!(of_git.split_whitespace().collect::<Vec<_>>(), ["2", "3"]);
    assert_eq!(page.counts(cx), Some((2, 3)), "in the background: {background}");
    assert!(notes(cx).is_empty(), "{:?}", notes(cx));
}

/// A local branch may be named like a remote one; the texts tell them apart as History's list does.
#[gpui::test]
fn a_remote_branch_is_marked_beside_a_local_one_of_its_name(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let source = repository(&sandbox, "source");
    let clone = sandbox.path(&["clone"]);
    run(&source, &["clone", "--quiet", source.to_str().unwrap(), clone.to_str().unwrap()]);
    let remote = CompareSide::Branch("refs/remotes/origin/main".into());
    let page = Page::open(cx, &clone, Some(remote.clone()));
    assert_eq!(page.names(cx), ("feature".into(), "origin/main".into()));
    run(&clone, &["branch", "origin/main", "feature"]);
    page.refresh(cx);
    assert_eq!(page.names(cx), ("feature".into(), "origin/main (remote)".into()));
    page.do_(cx, |compare, cx| compare.set_side(false, local("origin/main"), cx));
    assert_eq!(page.names(cx), ("feature".into(), "origin/main".into()));
}

/// Where the list has no file, the comparison does not ask for one to be selected.
#[gpui::test]
fn the_comparison_asks_for_a_file_only_where_one_is_listed(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let repo = repository(&sandbox, "hint");
    run(&repo, &["branch", "same"]);
    let page = Page::open(cx, &repo, Some(local("main")));
    let comparison = page.compare.read_with(cx, |compare, _| compare.comparison().clone());
    let said = |cx: &mut TestAppContext| {
        comparison.read_with(cx, |comparison, cx| comparison.state().read(cx).message().to_string())
    };
    page.do_(cx, |compare, cx| compare.set_file_filter("nothing of this name", cx));
    assert_eq!(said(cx), "", "a filter that matches no file");
    page.do_(cx, |compare, cx| compare.set_file_filter("", cx));
    page.do_(cx, |compare, cx| compare.select_file(None, cx));
    assert_eq!(said(cx), "Select a file to see its changes", "files are listed");
    page.do_(cx, |compare, cx| compare.set_side(false, local("same"), cx));
    assert!(page.files(cx).is_empty());
    assert_eq!(said(cx), "", "two branches at one commit");
}

fn tooltip(page: &Page, cx: &mut TestAppContext, view: CompareView) -> String {
    page.compare.read_with(cx, |compare, _| compare.choice_tooltip(view))
}

/// Before the commits are counted, and where they cannot be, the choices name no number; without a second side they say
/// nothing.
#[gpui::test]
fn a_choice_names_no_number_that_is_not_known(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "tooltips");
    run(&checkout, &["branch", "topic", "main"]);
    let page = Page::of(cx, &checkout);
    page.app.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    for view in [CompareView::Ahead, CompareView::Behind, CompareView::Differences] {
        assert_eq!(tooltip(&page, cx, view), "", "no second side yet");
    }
    page.settle(cx);
    page.app.controller.update(cx, |controller, cx| controller.open_compare(Some(local("topic")), cx));
    let without = ("Commits on feature that topic does not have", "Commits on topic that feature does not have");
    let both =
        |cx: &mut TestAppContext| (tooltip(&page, cx, CompareView::Ahead), tooltip(&page, cx, CompareView::Behind));
    assert_eq!(both(cx), (without.0.to_string(), without.1.to_string()));
    page.settle(cx);
    assert_eq!(both(cx), (format!("2 c{}", &without.0[1..]), format!("3 c{}", &without.1[1..])));
    run(&checkout, &["branch", "--quiet", "-D", "topic"]);
    page.refresh(cx);
    assert_eq!(both(cx), (without.0.to_string(), without.1.to_string()));
}

/// "Detached HEAD" is no branch that somebody deleted: a branch was checked out.
#[gpui::test]
fn a_detached_head_that_is_gone_is_not_called_a_branch(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "attached");
    run(&checkout, &["switch", "--quiet", "--detach"]);
    let page = Page::open(cx, &checkout, None);
    run(&checkout, &["switch", "--quiet", "feature"]);
    page.refresh(cx);
    let said = "A branch is checked out now. Choose one to compare.";
    assert_eq!(page.message(cx, true), (ViewStateKind::Empty, said.into()));
    assert_eq!(page.message(cx, false), (ViewStateKind::Empty, said.into()));
}

/// On a disk where capitals do not matter `HEAD` can say `topic` for the branch `Topic`. It is the checked-out branch, here
/// and in History's list.
#[gpui::test]
fn a_checked_out_branch_that_head_spells_otherwise_is_found(cx: &mut TestAppContext) {
    if !common::on_a_disk_that_ignores_capitals("a_checked_out_branch_that_head_spells_otherwise_is_found") {
        return;
    }
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "spelled");
    run(&checkout, &["branch", "--quiet", "-m", "feature", "Topic"]);
    std::fs::write(checkout.join(".git").join("HEAD"), "ref: refs/heads/topic\n").unwrap();
    let page = Page::open(cx, &checkout, Some(local("main")));
    assert_eq!(page.names(cx), ("Topic".into(), "main".into()), "{:?}", page.message(cx, true));
    assert_eq!(page.counts(cx), Some((2, 3)));
    page.refresh(cx);
    assert_eq!(page.counts(cx), Some((2, 3)));
    page.do_(cx, |compare, cx| compare.close(cx));
    page.app.wait_commits(cx);
    let first = page.app.history.read_with(cx, |history, _| history.branches().first().cloned()).expect("a branch");
    assert_eq!((first.name.as_str(), first.is_current), ("Topic", true));
}

/// A refresh while the two sides are being read leaves that reading alone: the person can still cancel it, and in a large
/// repository it comes to an end. What changed meanwhile is read after it.
#[gpui::test]
fn a_refresh_does_not_start_the_reading_again(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "patient");
    let page = Page::of(cx, &checkout);
    let refreshed = |cx: &mut TestAppContext| page.enter(cx, false);
    let readings = |cx: &mut TestAppContext| {
        page.app.operations.read_with(cx, |operations, _| {
            let ours = operations.running().iter().filter(|reading| reading.text().as_ref() == "Comparing branches…");
            ours.map(|reading| (reading.id(), reading.options().background)).collect::<Vec<_>>()
        })
    };
    page.app.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    let before = readings(cx);
    assert!(matches!(before[..], [(_, false)]), "one reading, which the status row shows: {before:?}");
    refreshed(cx);
    assert_eq!(readings(cx), before, "the same one goes on");
    assert!(page.app.operations.update(cx, |operations, cx| operations.cancel(cx)), "it can still be cancelled");
    page.settle(cx);
    assert_eq!(page.message(cx, true), (ViewStateKind::Empty, "Comparing was cancelled".into()));

    page.show(cx, None);
    page.do_(cx, |compare, cx| compare.close(cx));
    page.app.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    run(&checkout, &["commit", "--quiet", "--allow-empty", "-m", "Feature three"]);
    refreshed(cx);
    page.settle(cx);
    assert_eq!(page.counts(cx), Some((3, 3)));
}

/// A commit made outside while no branch is checked out, and a side chosen before the app saw it: the refresh that brings the
/// new HEAD compares it.
#[gpui::test]
fn a_detached_head_that_moved_is_compared_after_the_refresh(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "detached-moved");
    run(&checkout, &["branch", "topic", "main"]);
    run(&checkout, &["switch", "--quiet", "--detach"]);
    let page = Page::open(cx, &checkout, None);
    run(&checkout, &["commit", "--quiet", "--allow-empty", "-m", "Feature three"]);
    page.do_(cx, |compare, cx| compare.set_side(false, local("topic"), cx));
    page.app.controller.update(cx, |controller, cx| controller.refresh(true, cx));
    page.settle(cx);
    assert_eq!(page.counts(cx), Some((3, 3)));
    assert_eq!(page.subjects(cx)[0], "Feature three");
}

/// The checkout with a submodule whose link the branch moved, and the page open on its files.
fn page_with_a_submodule(cx: &mut TestAppContext, sandbox: &Sandbox, name: &str) -> (PathBuf, Page) {
    let repo = sandbox.repository(name, &[("a.txt", "a\n")]);
    run(&repo, &["switch", "--quiet", "-c", "feature"]);
    sandbox.write(&repo, ".gitmodules", "[submodule \"lib\"]\n\tpath = vendor/lib\n");
    run(&repo, &["add", "-A"]);
    run(&repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{},vendor/lib", "a".repeat(40))]);
    sandbox.commit_staged(&repo, "Link");
    let page = Page::open(cx, &repo, Some(local("main")));
    assert_eq!(page.files(cx), [".gitmodules", "vendor/lib"]);
    (repo, page)
}

/// F5 reads the files again, whatever tab is shown and also when the first try found the repository busy.
#[gpui::test]
fn f5_is_not_lost_on_the_other_tab_or_in_a_busy_repository(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let (repo, page) = page_with_a_submodule(cx, &sandbox, "f5");
    page.app.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::Changes, cx));
    page.settle(cx);
    run(&repo, &["config", "submodule.lib.ignore", "all"]);
    page.refresh(cx);
    page.app.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::History, cx));
    page.settle(cx);
    assert_eq!(page.files(cx), [".gitmodules"], "F5 on the Changes tab");

    for busy in ["compare", "compare-files"] {
        let (rule, expected) = match busy {
            "compare" => ("none", &[".gitmodules", "vendor/lib"][..]),
            _ => ("all", &[".gitmodules"][..]),
        };
        run(&repo, &["config", "submodule.lib.ignore", rule]);
        page.app.controller.read_with(cx, |controller, _| controller.find_reading_busy_next(busy));
        page.refresh(cx);
        assert_ne!(page.files(cx), expected, "{busy} was found busy");
        // (the reading that the app plans by itself)
        page.app.controller.update(cx, |controller, cx| controller.refresh(true, cx));
        page.settle(cx);
        assert_eq!(page.files(cx), expected, "after {busy} was found busy");
    }
}

/// The page opens on the branch whose history is shown.
#[gpui::test]
fn it_opens_with_the_branch_whose_history_is_shown(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "shown");
    run(&checkout, &["branch", "topic", "main~1"]);
    let page = Page::of(cx, &checkout);
    page.app.enter_history(cx);
    let history = page.app.history.clone();
    assert!(pump(cx, |cx| history.read_with(cx, |history, _| !history.branches().is_empty())));
    history.update(cx, |history, cx| {
        let topic = history.branches().iter().find(|branch| branch.name == "topic").cloned().unwrap();
        history.select_branch(&topic, cx);
    });
    page.app.wait_commits(cx);
    page.show(cx, None);
    assert_eq!(page.names(cx), ("feature".into(), "topic".into()));
    // A named branch wins, and on the open page the last one.
    page.show(cx, Some(local("main")));
    page.show(cx, None);
    assert_eq!(page.names(cx), ("feature".into(), "main".into()));
}

/// Swap keeps the file, and also exchanges a view that was chosen before the numbers came.
#[gpui::test]
fn swap_keeps_the_file_and_an_early_choice(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "swap-file");
    let page = Page::open(cx, &checkout, None);
    page.do_(cx, |compare, cx| compare.set_view(CompareView::Differences, cx));
    let third = page.compare.read_with(cx, |compare, _| compare.visible_files()[2].clone());
    page.do_(cx, |compare, cx| compare.select_file(Some(third.clone()), cx));
    page.do_(cx, |compare, cx| compare.swap(cx));
    assert_eq!(page.file(cx), Some(third.path.clone()));

    page.app.controller.update(cx, |controller, cx| controller.open_compare(Some(local("main")), cx));
    page.compare.update(cx, |compare, cx| {
        compare.set_view(CompareView::Behind, cx);
        compare.swap(cx);
    });
    page.settle(cx);
    assert_eq!(page.names(cx), ("main".into(), "feature".into()));
    assert_eq!(page.view(cx), CompareView::Ahead);
    assert_eq!(page.subjects(cx), strings(&["Main 3", "Main 2", "Main 1"]));
}

/// A list that a refresh reads again and finds as it was is not a new one: the views keep their place in it.
#[gpui::test]
fn a_list_that_did_not_change_is_not_announced(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "announced");
    let page = Page::open(cx, &checkout, None);
    let applied = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = applied.clone();
    let _seen = cx.update(|cx| {
        cx.subscribe(&page.compare, move |_, event: &CompareEvent, _| {
            if matches!(event, CompareEvent::CommitsApplied | CompareEvent::FilesApplied) {
                seen.set(seen.get() + 1);
            }
        })
    });
    page.refresh(cx);
    assert_eq!(applied.get(), 0, "F5 without a change");
    // The other side moved: the commits are read against it, the files since the split are the same ones.
    run(&checkout, &["branch", "--quiet", "-f", "main", "main~1"]);
    page.refresh(cx);
    assert_eq!(page.counts(cx), Some((2, 2)));
    assert_eq!(applied.get(), 1, "the other side moved");
    assert_eq!((page.files(cx), page.file(cx).as_deref()), (strings(&["a.txt", "feature.txt"]), Some("a.txt")));
}

/// What the person cancelled only the person starts again: not the refresh of the next activation.
#[gpui::test]
fn a_cancelled_reading_is_not_started_again_by_itself(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "stopped");
    let page = Page::of(cx, &checkout);
    page.app.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    assert!(page.app.operations.update(cx, |operations, cx| operations.cancel(cx)));
    page.settle(cx);
    let cancelled = (ViewStateKind::Empty, "Comparing was cancelled".to_string());
    page.app.controller.update(cx, |controller, cx| controller.refresh(true, cx));
    page.settle(cx);
    assert_eq!((page.message(cx, true), page.counts(cx)), (cancelled.clone(), None));
    for view in [WorkspaceView::Changes, WorkspaceView::History] {
        page.app.controller.update(cx, |controller, cx| controller.set_view(view, cx));
        page.settle(cx);
    }
    assert_eq!((page.message(cx, true), page.counts(cx)), (cancelled, None));
    page.refresh(cx);
    assert_eq!(page.counts(cx), Some((2, 3)), "F5");
}

/// With one branch there is nothing to compare with; the page goes on saying so after a refresh.
#[gpui::test]
fn a_page_without_a_second_side_goes_on_asking_for_one(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = sandbox.repository("alone", &[("a.txt", "a\n")]);
    let page = Page::open(cx, &checkout, None);
    let asks = (ViewStateKind::Empty, "Choose a branch to compare with".to_string());
    assert_eq!(page.message(cx, true), asks);
    for background in [true, false] {
        page.app.controller.update(cx, |controller, cx| controller.refresh(background, cx));
        page.settle(cx);
        assert_eq!((page.message(cx, true), page.message(cx, false)), (asks.clone(), asks.clone()));
    }
}

/// F5 while the page is closed: a setting that changes a list of two commits holds for the page's next opening.
#[gpui::test]
fn f5_before_the_page_is_opened_again_counts(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = renames(&sandbox, "renames");
    let of_git = || run(&checkout, &["diff", "--name-status", "-M", "main...feature"]).lines().count();
    let page = Page::open(cx, &checkout, None);
    assert_eq!((page.files(cx).len(), of_git()), (2, 2));
    page.do_(cx, |compare, cx| compare.close(cx));
    run(&checkout, &["config", "diff.renameLimit", "1"]);
    page.app.refresh_history(cx);
    page.show(cx, None);
    assert_eq!((page.files(cx).len(), of_git()), (4, 4), "{:?}", page.files(cx));
}

/// What `git replace` put in the place of a commit: F5 does not go on showing the old one.
#[gpui::test]
fn a_replaced_commit_is_not_shown_as_it_was(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "replaced");
    let page = Page::open(cx, &checkout, None);
    let (old, tree, parent) =
        (id(&checkout, "feature~1"), id(&checkout, "feature~1^{tree}"), id(&checkout, "feature~2"));
    let new = run(&checkout, &["commit-tree", "-m", "Another subject", "-p", &parent, &tree]);
    run(&checkout, &["replace", &old, new.trim()]);
    assert_eq!(run(&checkout, &["log", "--format=%s", "main..feature"]), "Feature two\nAnother subject\n");
    page.refresh(cx);
    let (kind, said) = page.message(cx, true);
    assert_eq!((kind, page.counts(cx), page.subjects(cx).len()), (ViewStateKind::Error, None, 0), "{said}");
    assert!(said.starts_with("Unable to compare these branches. ") && said.contains("git replace"), "{said}");
}

/// A repository whose `feature` renames and edits two files: 2 rows where renames are paired, 4 with a limit of 1.
fn renames(sandbox: &Sandbox, name: &str) -> PathBuf {
    let text = |name: &str| (1..=20).map(|line| format!("{name} {line}\n")).collect::<String>();
    let checkout = sandbox.repository(name, &[("one.txt", &text("one")), ("two.txt", &text("two"))]);
    run(&checkout, &["switch", "--quiet", "-c", "feature"]);
    for (old, new) in [("one", "three"), ("two", "four")] {
        std::fs::remove_file(checkout.join(format!("{old}.txt"))).unwrap();
        sandbox.write(&checkout, &format!("{new}.txt"), &(text(old) + "and more\n"));
    }
    sandbox.commit(&checkout, "Rename and edit");
    checkout
}

/// Runs `steps` single tasks; false when there were fewer.
fn step(cx: &mut TestAppContext, steps: usize) -> bool {
    (0..steps).all(|_| cx.executor().tick())
}

/// F5 while the files are being read with a setting that has changed since: whatever has come back by then, it is not what
/// the page shows in the end.
#[gpui::test]
fn files_read_before_f5_do_not_come_back_after_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = renames(&sandbox, "late-files");
    let page = Page::open(cx, &checkout, None);
    let mut steps = 0;
    loop {
        run(&checkout, &["config", "diff.renameLimit", "0"]);
        page.enter(cx, true);
        page.settle(cx);
        assert_eq!(page.files(cx).len(), 2, "{steps}");
        page.enter(cx, true);
        let more = step(cx, steps);
        run(&checkout, &["config", "diff.renameLimit", "1"]);
        page.enter(cx, true);
        page.settle(cx);
        assert_eq!(page.files(cx).len(), 4, "after {steps} steps");
        if !more {
            break;
        }
        steps += 1;
    }
    assert!(steps > 3, "{steps}");
}

/// The rest of the history arrives while a page of commits is being read: whatever has come back by then, the page lists
/// what it counts.
#[gpui::test]
fn commits_read_before_more_history_came_do_not_come_back_after_it(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "late-commits");
    run(&checkout, &["commit", "--quiet", "--allow-empty", "-m", "Feature three"]);
    let end = id(&checkout, "HEAD~1");
    let shallow = checkout.join(".git").join("shallow");
    let page = Page::open(cx, &checkout, None);
    let mut steps = 0;
    loop {
        std::fs::write(&shallow, format!("{end}\n")).unwrap();
        page.enter(cx, true);
        page.settle(cx);
        page.do_(cx, |compare, cx| compare.set_view(CompareView::Behind, cx));
        page.enter(cx, true);
        page.settle(cx);
        page.compare.update(cx, |compare, cx| compare.set_view(CompareView::Ahead, cx));
        let more = step(cx, steps);
        std::fs::remove_file(&shallow).unwrap();
        page.enter(cx, false);
        page.settle(cx);
        assert_eq!(page.counts(cx), Some((3, 3)), "after {steps} steps");
        assert_eq!(page.subjects(cx), ["Feature three", "Feature two", "Feature one"], "after {steps} steps");
        if !more {
            break;
        }
        steps += 1;
    }
    assert!(steps > 3, "{steps}");
}

/// The page shows only a sentence, and a reading finds the repository busy: the next one brings the sentence back.
#[gpui::test]
fn after_a_busy_reading_a_page_without_lists_says_again_why(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("compare");
    let checkout = repository(&sandbox, "busy-gone");
    run(&checkout, &["branch", "topic", "main"]);
    let page = Page::open(cx, &checkout, Some(local("topic")));
    run(&checkout, &["branch", "--quiet", "-D", "topic"]);
    page.refresh(cx);
    let gone = page.message(cx, true);
    assert!(gone.1.contains("no longer exists"), "{gone:?}");
    page.app.controller.read_with(cx, |controller, _| controller.find_reading_busy_next("compare"));
    page.enter(cx, false);
    page.settle(cx);
    assert_ne!(page.message(cx, true), gone, "it says that the repository is busy");
    page.enter(cx, false);
    page.settle(cx);
    assert_eq!(page.message(cx, true), gone);
}
