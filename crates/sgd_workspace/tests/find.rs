//! The page "Find in files" through the real shell over real repositories: what it searches, what it lists and says,
//! and what a changed question, a hidden page, a refresh or another checkout leave of it.

mod common;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::TestAppContext;
use sgd_workspace::workflow::{FindEvent, FindRow, FindWorkflow, FoundView, WorkspaceView};

use common::{Harness, Sandbox, drain, pump, run};

fn repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    let repository = sandbox.repository(
        name,
        &[
            (".gitignore", "ignored.txt\n"),
            ("a.txt", "one needle\ntwo\nNEEDLE three\nneedles\n"),
            ("src/b.txt", "needle\n"),
        ],
    );
    sandbox.write(&repository, "new.txt", "a new needle\n");
    sandbox.write(&repository, "ignored.txt", "needle\n");
    repository
}

struct Page {
    app: Harness,
    find: gpui::Entity<FindWorkflow>,
}

impl Page {
    fn of(cx: &mut TestAppContext, checkout: &Path) -> Page {
        let app = Harness::open(cx, checkout);
        let find = app.controller.read_with(cx, |controller, _| controller.find().clone());
        Page { app, find }
    }

    fn open(cx: &mut TestAppContext, checkout: &Path) -> Page {
        let page = Page::of(cx, checkout);
        page.show(cx);
        page
    }

    fn show(&self, cx: &mut TestAppContext) {
        self.app.controller.update(cx, |controller, cx| controller.open_find(cx));
        self.settle(cx);
    }

    /// Until the pause after typing has passed, the search has ended and the shell is idle.
    fn settle(&self, cx: &mut TestAppContext) {
        self.app.when_idle(cx);
        drain(cx, 300);
        assert!(pump(cx, |cx| self.find.read_with(cx, |find, _| find.is_idle())), "the page did not become idle");
    }

    fn do_(&self, cx: &mut TestAppContext, what: impl FnOnce(&mut FindWorkflow, &mut gpui::Context<FindWorkflow>)) {
        self.find.update(cx, what);
        self.settle(cx);
    }

    fn type_(&self, cx: &mut TestAppContext, text: &str) {
        self.do_(cx, |find, cx| find.set_text(text, cx));
    }

    /// "path:line" for every line listed, "path:binary" for a binary file.
    fn lines(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.find.read_with(cx, |find, _| {
            find.files()
                .iter()
                .flat_map(|file| {
                    let binary = file.binary.then(|| format!("{}:binary", file.path));
                    file.lines.iter().map(|line| format!("{}:{}", file.path, line.number)).chain(binary)
                })
                .collect()
        })
    }

    fn summary(&self, cx: &mut TestAppContext) -> String {
        self.find.read_with(cx, |find, _| find.summary().to_string())
    }

    /// What the list says in place of rows.
    fn message(&self, cx: &mut TestAppContext) -> String {
        let state = self.find.read_with(cx, |find, _| find.state().clone());
        state.read_with(cx, |state, _| state.message().to_string())
    }

    fn rows(&self, cx: &mut TestAppContext) -> Vec<FindRow> {
        self.find.read_with(cx, |find, _| find.rows().to_vec())
    }

    fn selected(&self, cx: &mut TestAppContext) -> Option<FindRow> {
        self.find.read_with(cx, |find, _| find.selected())
    }

    fn shown(&self, cx: &mut TestAppContext) -> Option<String> {
        self.find.read_with(cx, |find, _| find.shown().map(|(file, line)| format!("{}:{}", file.path, line.number)))
    }

    fn is_open(&self, cx: &mut TestAppContext) -> bool {
        self.find.read_with(cx, |find, _| find.is_open())
    }

    fn view(&self, cx: &mut TestAppContext) -> WorkspaceView {
        self.app.controller.read_with(cx, |controller, _| controller.view())
    }

    fn set_view(&self, cx: &mut TestAppContext, view: WorkspaceView) {
        self.app.controller.update(cx, |controller, cx| controller.set_view(view, cx));
        self.settle(cx);
    }
}

#[gpui::test]
fn the_page_searches_what_is_typed_and_lists_files_with_their_lines(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-basic");
    let page = Page::open(cx, &repository(&sandbox, "repo"));
    assert_eq!(page.view(cx), WorkspaceView::History);
    assert!(page.is_open(cx));
    assert!(page.lines(cx).is_empty());
    assert_eq!(page.summary(cx), "");

    page.type_(cx, "needle");
    assert_eq!(page.lines(cx), ["a.txt:1", "a.txt:3", "a.txt:4", "new.txt:1", "src/b.txt:1"]);
    assert_eq!(page.summary(cx), "5 lines in 3 files");
    assert_eq!(page.message(cx), "");
    let rows = page.rows(cx);
    assert_eq!(rows[..4], [FindRow::File(0), FindRow::Line(0, 0), FindRow::Line(0, 1), FindRow::Line(0, 2)]);
    assert_eq!(rows.len(), 8);

    page.do_(cx, |find, cx| find.set_match_case(true, cx));
    assert_eq!(page.lines(cx), ["a.txt:1", "a.txt:4", "new.txt:1", "src/b.txt:1"]);
    page.do_(cx, |find, cx| find.set_whole_words(true, cx));
    assert_eq!(page.lines(cx), ["a.txt:1", "new.txt:1", "src/b.txt:1"]);
    page.do_(cx, |find, cx| find.set_new_files(false, cx));
    assert_eq!(page.lines(cx), ["a.txt:1", "src/b.txt:1"]);
    page.do_(cx, |find, cx| find.set_folder("src", cx));
    assert_eq!(page.lines(cx), ["src/b.txt:1"]);
    assert_eq!(page.summary(cx), "1 line in 1 file");

    page.do_(cx, |find, cx| {
        find.set_folder("", cx);
        find.set_whole_words(false, cx);
    });
    page.type_(cx, "ne+dles");
    assert!(page.lines(cx).is_empty(), "plain text: + means a plus");
    page.do_(cx, |find, cx| find.set_regex(true, cx));
    assert_eq!(page.lines(cx), ["a.txt:4"]);
}

#[gpui::test]
fn what_is_not_found_is_said_with_what_was_left_out(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-nothing");
    let page = Page::open(cx, &repository(&sandbox, "repo"));
    page.type_(cx, "haystack");
    assert!(page.rows(cx).is_empty());
    assert_eq!(page.message(cx), "No file has “haystack”. Ignored files are not searched.");
    page.do_(cx, |find, cx| find.set_new_files(false, cx));
    assert_eq!(page.message(cx), "No file has “haystack”. New files are not searched.");
    page.do_(cx, |find, cx| find.set_folder("nowhere", cx));
    assert_eq!(page.message(cx), "There is no file to search in “nowhere”. New files are not searched.");
    page.do_(cx, |find, cx| {
        find.set_folder("", cx);
        find.set_new_files(true, cx);
    });
    page.type_(cx, "");
    assert_eq!((page.message(cx), page.summary(cx)), (String::new(), String::new()));

    // What is no pattern in Git's language is said with its place; `\d` gets a hint and is searched.
    page.do_(cx, |find, cx| find.set_regex(true, cx));
    page.type_(cx, "a(");
    let message = page.message(cx);
    assert!(message.starts_with("At character "), "{message}");
    assert!(page.rows(cx).is_empty());
    page.type_(cx, "\\d");
    assert!(page.find.read_with(cx, |find, _| find.question().hint().is_some()));
    assert!(!page.rows(cx).is_empty(), "the letter d");
}

/// A pattern the engine does not take and a folder that is none are about the question: they are said in the list, and nothing
/// failed in the status row.
#[gpui::test]
fn a_question_that_cannot_be_asked_is_no_failed_operation(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-question");
    let checkout = repository(&sandbox, "repo");
    let page = Page::open(cx, &checkout);
    let failed = |page: &Page, cx: &mut TestAppContext| {
        page.app.operations.read_with(cx, |operations, _| operations.error().map(|error| error.summary.clone()))
    };
    page.do_(cx, |find, cx| find.set_regex(true, cx));
    page.type_(cx, "(n)\\1");
    assert!(page.message(cx).contains("back references such as \\1 are not supported"), "{}", page.message(cx));
    assert_eq!(failed(&page, cx), None);

    page.type_(cx, "needle");
    for folder in ["../elsewhere", "src/../..", "/no/such/place/on/this/disk"] {
        page.do_(cx, |find, cx| find.set_folder(folder, cx));
        let message = page.message(cx);
        assert!(message.starts_with(&format!("There is no file to search in “{folder}”.")), "{message}");
        assert_eq!(failed(&page, cx), None, "{folder}");
    }
}

/// The folder as a person may write or paste it.
#[gpui::test]
fn the_folder_may_be_written_in_several_ways(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-folder");
    let checkout = repository(&sandbox, "repo");
    let page = Page::open(cx, &checkout);
    page.type_(cx, "needle");
    let whole = checkout.join("src").display().to_string();
    let file = checkout.join("src").join("b.txt").display().to_string();
    for folder in ["src", "src/", "./src", "/src", " src ", "src/../src", whole.as_str(), file.as_str()] {
        page.do_(cx, |find, cx| find.set_folder(folder, cx));
        assert_eq!(page.lines(cx), ["src/b.txt:1"], "{folder}");
    }
    let all = checkout.display().to_string();
    for folder in [all.as_str(), ".", "/", ""] {
        page.do_(cx, |find, cx| find.set_folder(folder, cx));
        assert_eq!(page.lines(cx).len(), 5, "{folder}");
    }
}

/// The line above the list counts what is there: binary files have no lines, and of a file with very many only the first are
/// listed.
#[gpui::test]
fn what_was_found_is_counted_as_it_is(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-count");
    let checkout = sandbox.repository("repo", &[("many.txt", "needle\n".repeat(1200).as_str())]);
    sandbox.write_bytes(&checkout, "a.bin", b"pin\0");
    sandbox.write_bytes(&checkout, "b.bin", b"pin needle\0");
    sandbox.write(&checkout, "c.txt", "pins\ncushion\n");
    let page = Page::open(cx, &checkout);
    page.type_(cx, "needle");
    assert_eq!(page.summary(cx), "More than 1,000 lines in 1 file, and 1 binary file");
    page.type_(cx, "pin");
    assert_eq!(page.summary(cx), "1 line in 1 file, and 2 binary files");
    page.type_(cx, "pin needle");
    assert_eq!(page.summary(cx), "1 binary file");
    // Such a file has nothing to fold or to go into.
    page.do_(cx, |find, cx| find.select_at(0, cx));
    page.do_(cx, |find, cx| find.activate(cx));
    assert!(!page.find.read_with(cx, |find, _| find.files()[0].folded));
    page.type_(cx, "pin");
    page.do_(cx, |find, cx| find.select_at(0, cx));
    page.do_(cx, |find, cx| find.fold(false, cx));
    assert_eq!(page.selected(cx), Some(FindRow::File(0)), "Right goes to a line of the file, and there is none");
    page.type_(cx, "cushion");
    assert_eq!(page.summary(cx), "1 line in 1 file");
}

/// "Copy path" writes a path as the system does.
#[gpui::test]
fn a_path_is_copied_with_the_separators_of_the_system(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-path");
    let checkout = repository(&sandbox, "repo");
    let page = Page::open(cx, &checkout);
    let path = page.find.read_with(cx, |find, _| find.full_path("src/b.txt")).expect("a path");
    assert!(path.ends_with(&format!("src{}b.txt", std::path::MAIN_SEPARATOR)), "{path}");
    assert!(Path::new(&path).is_file());
}

#[gpui::test]
fn a_line_is_chosen_shown_and_folded(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-rows");
    let page = Page::open(cx, &repository(&sandbox, "repo"));
    let shown = Rc::new(Cell::new(0));
    let counter = shown.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&page.find, move |_, event: &FindEvent, _| {
            if *event == FindEvent::Shown {
                counter.set(counter.get() + 1);
            }
        })
    });
    page.type_(cx, "needle");
    assert_eq!(page.selected(cx), None);

    page.do_(cx, |find, cx| find.select_at(1, cx));
    assert_eq!(page.selected(cx), Some(FindRow::Line(0, 0)));
    assert_eq!(page.shown(cx), None, "selecting does not show");
    page.do_(cx, |find, cx| find.activate(cx));
    assert_eq!(page.shown(cx).as_deref(), Some("a.txt:1"));
    assert_eq!(shown.get(), 1);

    let rows = page.rows(cx).len();
    page.do_(cx, |find, cx| find.fold(true, cx));
    assert_eq!(page.rows(cx).len(), rows - 3);
    assert_eq!(page.selected(cx), Some(FindRow::File(0)), "the selection goes to the file that hides the line");
    page.do_(cx, |find, cx| find.activate(cx));
    assert_eq!(page.rows(cx).len(), rows, "Enter on a file unfolds it");

    // The same question again keeps the chosen line and what is folded.
    page.do_(cx, |find, cx| find.fold(true, cx));
    page.do_(cx, |find, cx| find.search(cx));
    assert_eq!(page.rows(cx).len(), rows - 3);
    assert_eq!(page.selected(cx), Some(FindRow::File(0)));

    // F5 finds the line that is shown beside the list again and goes on showing it.
    page.do_(cx, |find, cx| find.fold(false, cx));
    page.do_(cx, |find, cx| find.select(FindRow::Line(0, 1), cx));
    page.do_(cx, |find, cx| find.activate(cx));
    let shown = |page: &Page, cx: &mut TestAppContext| {
        page.find.read_with(cx, |find, _| find.shown().map(|(file, line)| (file.path.clone(), line.number)))
    };
    let before = shown(&page, cx);
    assert!(before.is_some());
    page.app.controller.update(cx, |controller, cx| controller.refresh(false, cx));
    page.settle(cx);
    assert_eq!(shown(&page, cx), before);
    assert_eq!(page.selected(cx), Some(FindRow::Line(0, 1)));
    // As a blame it is found again as one, also that of the file's own row; another line is a line in its file.
    let view = |page: &Page, cx: &mut TestAppContext| page.find.read_with(cx, |find, _| find.shown_in());
    assert_eq!(view(&page, cx), FoundView::File);
    page.do_(cx, |find, cx| find.blame(cx));
    page.do_(cx, |find, cx| find.search(cx));
    assert_eq!((shown(&page, cx), view(&page, cx)), (before.clone(), FoundView::Blame));
    page.do_(cx, |find, cx| find.select(FindRow::File(0), cx));
    page.do_(cx, |find, cx| find.search(cx));
    assert_eq!(shown(&page, cx), None, "what is selected is not what was shown");
    page.do_(cx, |find, cx| find.blame(cx));
    page.do_(cx, |find, cx| find.search(cx));
    assert_eq!((shown(&page, cx), view(&page, cx)), (Some(("a.txt".to_string(), 1)), FoundView::Blame));
    assert_eq!(page.selected(cx), Some(FindRow::File(0)));
    page.do_(cx, |find, cx| find.select(FindRow::Line(0, 1), cx));
    page.do_(cx, |find, cx| find.activate(cx));
    assert_eq!((shown(&page, cx), view(&page, cx)), (before, FoundView::File));
    // Another question has nothing beside it yet.
    page.type_(cx, "two");
    assert_eq!(shown(&page, cx), None);
}

#[gpui::test]
fn what_was_found_still_stands_after_a_visit_elsewhere(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-back");
    let checkout = repository(&sandbox, "repo");
    let page = Page::open(cx, &checkout);
    page.type_(cx, "needle");
    let before = page.lines(cx);
    sandbox.write(&checkout, "later.txt", "needle\n");

    // Changes and back: the page as it was, without another search.
    page.set_view(cx, WorkspaceView::Changes);
    page.set_view(cx, WorkspaceView::History);
    assert!(page.is_open(cx));
    assert_eq!(page.lines(cx), before);

    // Closed and opened again: the same.
    page.do_(cx, |find, cx| find.close(cx));
    assert!(!page.is_open(cx));
    page.show(cx);
    assert_eq!(page.lines(cx), before);

    // The window's own refresh leaves it; F5 searches again.
    page.app.controller.update(cx, |controller, cx| controller.refresh(true, cx));
    page.settle(cx);
    assert_eq!(page.lines(cx), before);
    page.app.controller.update(cx, |controller, cx| controller.refresh(false, cx));
    page.settle(cx);
    assert!(page.lines(cx).contains(&"later.txt:1".to_string()));

    // A search that the person left before it ended runs when the page is back.
    page.find.update(cx, |find, cx| {
        find.set_text("three", cx);
        find.search(cx);
        find.leave(cx);
    });
    page.settle(cx);
    assert!(page.lines(cx).is_empty());
    page.app.controller.update(cx, |controller, cx| controller.set_view(WorkspaceView::Changes, cx));
    page.settle(cx);
    page.set_view(cx, WorkspaceView::History);
    assert_eq!(page.lines(cx), ["a.txt:3"]);
}

#[gpui::test]
fn one_page_covers_history_and_another_checkout_starts_anew(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-other");
    let page = Page::open(cx, &repository(&sandbox, "repo"));
    page.type_(cx, "needle");
    let compare = page.app.controller.read_with(cx, |controller, _| controller.compare().clone());

    page.app.controller.update(cx, |controller, cx| controller.open_compare(None, cx));
    page.settle(cx);
    assert!(!page.is_open(cx));
    assert!(compare.read_with(cx, |compare, _| compare.is_open()));
    page.show(cx);
    assert!(page.is_open(cx));
    assert!(!compare.read_with(cx, |compare, _| compare.is_open()));
    assert_eq!(page.lines(cx).len(), 5);

    let other = sandbox.repository("other", &[("c.txt", "needle\n")]);
    page.app.controller.update(cx, |controller, cx| controller.open(&other, cx));
    page.settle(cx);
    assert!(!page.is_open(cx));
    assert!(page.lines(cx).is_empty());
    assert!(page.find.read_with(cx, |find, _| find.question().text.is_empty()));
}

#[gpui::test]
fn a_bare_repository_is_searched_in_a_commit(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-bare");
    let source = repository(&sandbox, "repo");
    run(&source, &["clone", "--quiet", "--bare", ".", "../bare.git"]);
    let page = Page::open(cx, &sandbox.path(&["bare.git"]));
    assert!(page.is_open(cx));
    let commit = page.find.read_with(cx, |find, _| find.commit().cloned()).expect("the commit that is searched");
    assert_eq!(commit.id, run(&source, &["rev-parse", "HEAD"]).trim());
    assert!(commit.caption().starts_with("In commit "), "{}", commit.caption());

    page.type_(cx, "needle");
    assert_eq!(page.lines(cx), ["a.txt:1", "a.txt:3", "a.txt:4", "src/b.txt:1"]);
    assert_eq!(page.find.read_with(cx, |find, _| find.full_path("a.txt")), None);
    page.type_(cx, "haystack");
    assert_eq!(page.message(cx), "No file has “haystack”.");
}

#[gpui::test]
fn a_repository_without_a_commit_searches_its_new_files(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("find-unborn");
    let checkout = sandbox.init("repo");
    sandbox.write(&checkout, "first.txt", "needle\n");
    let page = Page::open(cx, &checkout);
    page.type_(cx, "needle");
    assert_eq!(page.lines(cx), ["first.txt:1"]);
}
