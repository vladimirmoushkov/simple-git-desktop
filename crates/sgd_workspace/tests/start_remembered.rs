//! The start without a path: the first remembered checkout that still exists opens by itself (C#: `ShellViewModel.Start`
//! and `StartupRead.FirstExistingRecent`). The tests answer in the place of the thread that asks the folders, so a drive
//! that sleeps is one that has not answered yet. (`startup_read.rs` tests which entry is taken, `git_missing.rs` the
//! whole way with the real thread.)

mod common;

use std::path::Path;
use std::rc::Rc;

use gpui::TestAppContext;
use sgd_workspace::settings::RecentRepository;
use sgd_workspace::workflow::{Finder, StartupRead};

use common::{Harness, Sandbox, drain, pump};

fn remembered(checkout: &Path) -> RecentRepository {
    let text = checkout.to_string_lossy().into_owned();
    RecentRepository::new(checkout.join(".git").to_string_lossy(), &text, &text, None)
}

/// The app started without a path, with `list` in its settings, before the folders of the list have answered.
fn start(cx: &mut TestAppContext, list: &[&Path]) -> (Harness, Finder) {
    let git = common::git();
    let (startup, finder) = StartupRead::looking(git.clone());
    let recent: Vec<_> = list.iter().map(|checkout| remembered(checkout)).collect();
    let folder = Rc::new(Sandbox::new("start-remembered"));
    let harness = Harness::start_with(cx, git, None, Some(startup), None, folder, |settings| settings.recent = recent);
    drain(cx, 300);
    (harness, finder)
}

fn settled(harness: &Harness, cx: &mut TestAppContext) {
    assert!(pump(cx, |cx| harness.controller.read_with(cx, |c, _| !c.is_opening())), "the opening did not end");
    drain(cx, 300);
}

fn error_text(harness: &Harness, cx: &mut TestAppContext) -> Option<String> {
    harness.operations.read_with(cx, |o, _| o.error().map(|error| error.summary.clone()))
}

#[gpui::test]
fn the_last_repository_opens_by_itself_and_the_window_says_so_until_its_folder_answers(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("start-remembered");
    let last = sandbox.repository("last", &[("a.txt", "one\n")]);
    sandbox.write(&last, "a.txt", "two\n");
    let (harness, finder) = start(cx, &[&last]);

    assert!(!harness.shows_welcome(cx), "the welcome view does not show for a moment");
    assert!(harness.controller.read_with(cx, |c, _| c.is_opening()));
    let said = harness.shell.read_with(cx, |shell, cx| shell.status().read(cx).busy_text().to_string());
    assert_eq!(said, "Opening the last repository…");

    finder.found(Some(last));
    settled(&harness, cx);
    assert_eq!(harness.open_name(cx).as_deref(), Some("last"));
    assert_eq!(harness.unstaged_paths(cx), ["a.txt"]);
    assert_eq!(error_text(&harness, cx), None);
}

#[gpui::test]
fn what_somebody_opens_meanwhile_stays_open(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("start-remembered");
    let last = sandbox.repository("last", &[("a.txt", "one\n")]);
    let picked = sandbox.repository("picked", &[("b.txt", "one\n")]);
    let (harness, finder) = start(cx, &[&last]);
    // It opens although the other folder has still not answered.
    harness.controller.update(cx, |controller, cx| controller.open(&picked, cx));
    settled(&harness, cx);
    assert_eq!(harness.open_name(cx).as_deref(), Some("picked"));

    finder.found(Some(last));
    drain(cx, 300);
    settled(&harness, cx);
    assert_eq!(harness.open_name(cx).as_deref(), Some("picked"));
}

#[gpui::test]
fn a_failure_of_what_somebody_opens_meanwhile_stays_to_be_read(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("start-remembered");
    let last = sandbox.repository("last", &[("a.txt", "one\n")]);
    let plain = sandbox.path(&["plain"]);
    std::fs::create_dir_all(&plain).unwrap();
    let (harness, finder) = start(cx, &[&last]);
    harness.controller.update(cx, |controller, cx| controller.open(&plain, cx));
    settled(&harness, cx);
    let said = error_text(&harness, cx).expect("why it did not open");

    finder.found(Some(last));
    settled(&harness, cx);
    assert_eq!(harness.open_name(cx), None, "somebody chose something else");
    assert_eq!(error_text(&harness, cx), Some(said));
}

#[gpui::test]
fn cancel_leads_to_the_welcome_view_and_a_late_answer_opens_nothing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("start-remembered");
    let last = sandbox.repository("last", &[("a.txt", "one\n")]);
    let (harness, finder) = start(cx, &[&last]);
    assert!(harness.operations.update(cx, |operations, cx| operations.cancel(cx)));
    settled(&harness, cx);
    assert!(harness.shows_welcome(cx));

    finder.found(Some(last.clone()));
    settled(&harness, cx);
    assert!(harness.shows_welcome(cx));
    // The list is as it was, and what is chosen from it opens.
    harness.controller.update(cx, |controller, cx| controller.open(&last, cx));
    settled(&harness, cx);
    assert_eq!(harness.open_name(cx).as_deref(), Some("last"));
}

#[gpui::test]
fn a_remembered_folder_that_does_not_open_says_why_and_the_next_one_is_not_opened(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("start-remembered");
    let plain = sandbox.path(&["plain"]);
    std::fs::create_dir_all(&plain).unwrap();
    let next = sandbox.repository("next", &[("a.txt", "one\n")]);
    let (harness, finder) = start(cx, &[&plain, &next]);
    finder.found(Some(plain));
    settled(&harness, cx);

    assert_eq!(harness.open_name(cx), None);
    assert!(harness.shows_welcome(cx));
    // Nobody chose the folder, so the message names it.
    let (said, details) = harness.operations.read_with(cx, |o, _| {
        let error = o.error().expect("the reason stands on the status row");
        (error.summary.clone(), error.details.clone())
    });
    assert!(said.starts_with("plain did not open: "), "{said}");
    assert!(details.starts_with(&format!("{} did not open.", sandbox.path(&["plain"]).display())), "{details}");
    assert_eq!(harness.settings.read_with(cx, |settings, _| settings.current().recent.len()), 2, "the list stays");
}

#[gpui::test]
fn a_list_of_which_nothing_is_left_shows_the_welcome_view_and_says_nothing(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("start-remembered");
    let (harness, finder) = start(cx, &[&sandbox.path(&["gone"])]);
    finder.found(None);
    settled(&harness, cx);
    assert!(harness.shows_welcome(cx));
    assert_eq!(error_text(&harness, cx), None);
    assert_eq!(harness.notice(cx), None);
}

// ------------------------------------------------------------------------------------------------ a damaged settings file

/// The app started without a path over the settings file that `folder` holds.
fn start_over(cx: &mut TestAppContext, folder: &Rc<Sandbox>) -> Harness {
    let harness = Harness::start_with(cx, common::git(), None, None, None, folder.clone(), |_| {});
    drain(cx, 300);
    harness
}

#[gpui::test]
fn a_damaged_settings_file_is_kept_and_the_status_row_says_where(cx: &mut TestAppContext) {
    let folder = Rc::new(Sandbox::new("start-damaged"));
    std::fs::write(folder.path(&["settings.json"]), r#"{"Recent":[{"CheckoutPath":"/repos/orch"#).unwrap();
    let harness = start_over(cx, &folder);
    assert!(harness.shows_welcome(cx));
    let said =
        harness.operations.read_with(cx, |o, _| o.error().map(|error| error.details.clone())).expect("it is said");
    let kept = harness.settings.read_with(cx, |settings, _| settings.problem().unwrap().preserved_path.unwrap());
    assert!(said.starts_with("The settings file was damaged. It was kept as "), "{said}");
    assert!(said.contains(&*kept.to_string_lossy()), "{said}");
    assert!(std::fs::read_to_string(&kept).unwrap().contains("orch"), "what it held can still be read");
}

#[gpui::test]
fn a_damaged_settings_file_is_said_also_while_a_repository_opens(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("start-remembered");
    let given = sandbox.repository("given", &[("a.txt", "one\n")]);
    let folder = Rc::new(Sandbox::new("start-damaged"));
    std::fs::write(folder.path(&["settings.json"]), "not JSON").unwrap();
    let harness = Harness::start_with(cx, common::git(), Some(&given), None, None, folder.clone(), |_| {});
    settled(&harness, cx);
    assert_eq!(harness.open_name(cx).as_deref(), Some("given"));
    let said = error_text(&harness, cx).expect("it is said");
    assert!(said.starts_with("The settings file was damaged."), "{said}");
}

#[gpui::test]
fn settings_that_cannot_be_saved_are_said_on_the_status_row(cx: &mut TestAppContext) {
    // (the writer is a thread of its own and wakes the app from outside)
    cx.executor().allow_parking();
    let folder = Rc::new(Sandbox::new("start-unwritable"));
    let harness = start_over(cx, &folder);
    harness.shell.update(cx, |shell, cx| shell.report_failed_saves(cx));
    harness.settings.read_with(cx, |settings, _| settings.flush());
    assert_eq!(error_text(&harness, cx), None);
    // Something else stands where the settings' folder was.
    let place = folder.path(&[]);
    std::fs::remove_dir_all(&place).unwrap();
    std::fs::write(&place, "").unwrap();
    harness.settings.update(cx, |store, cx| store.update_in(cx, |settings| settings.sidebar_width = Some(400.)));
    let said = pump(cx, |cx| error_text(&harness, cx).is_some());
    std::fs::remove_file(&place).unwrap();
    std::fs::create_dir(&place).unwrap();
    assert!(said, "nobody says that the settings are not saved");
    let said = error_text(&harness, cx).unwrap();
    assert!(said.starts_with("Settings could not be saved to "), "{said}");
}
