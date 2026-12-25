//! View tests of the band of a switch that stopped halfway, as a start of the app finds it.

use std::path::{Path, PathBuf};

use gpui::TestAppContext;
use sgd_workspace::workflow::stopped_switch_text;

use crate::views::probe::UiBounds;
use crate::views::test_support::{Sandbox, ViewHarness, common};
use common::run;

/// `side` changes base.txt; the switch to it stopped after that file was written.
fn stopped(name: &str) -> (Sandbox, PathBuf) {
    stopped_between(name, "main", "side")
}

fn stopped_between(name: &str, from: &str, to: &str) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(name);
    let checkout = sandbox.repository("found", &[("base.txt", "base\n"), ("mine.txt", "mine\n")]);
    if from != "main" {
        run(&checkout, &["branch", "-m", from]);
    }
    run(&checkout, &["switch", "--quiet", "-c", to]);
    sandbox.write(&checkout, "base.txt", "side\n");
    sandbox.commit(&checkout, "Side");
    run(&checkout, &["switch", "--quiet", from]);
    sandbox.write(&checkout, "mine.txt", "changed\n");
    let git = sgd_core::Git::native(Vec::new());
    let location = git.open(&checkout).unwrap();
    sgd_core::native_write::set_failpoint(Some(Box::new(|at| (at == "index:install").then_some(false))));
    let answer = git.switch_noticing(&location, to, None, &sgd_core::Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    assert!(answer.unwrap_err().to_string().contains("stopped halfway"));
    (sandbox, checkout)
}

fn drawn(view: &mut ViewHarness) -> bool {
    view.wait_until(|_, cx| cx.try_global::<UiBounds>().is_some_and(|all| all.get("stopped-switch:text").is_some()))
}

fn gone(view: &mut ViewHarness) -> bool {
    let banner = view.shell.read_with(&view.cx, |shell, _| shell.stopped_switch().clone());
    let done = view.wait_until(move |_, cx| banner.read(cx).stopped().is_none());
    view.settle();
    done && view.bounds("stopped-switch:text").is_none()
}

fn open(cx: &mut TestAppContext, checkout: &Path) -> ViewHarness {
    let mut view = ViewHarness::open(cx, checkout);
    assert!(drawn(&mut view), "the band did not appear");
    view.settle();
    view
}

#[sgd_selfcheck_macros::view_test]
fn a_stopped_switch_is_finished_with_the_keyboard(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("stopped_finish");
    let mut view = open(cx, &checkout);
    let banner = view.shell.read_with(&view.cx, |shell, _| shell.stopped_switch().clone());
    assert_eq!(
        banner.read_with(&view.cx, |banner, _| stopped_switch_text(banner.stopped().unwrap())),
        "The switch to side stopped halfway. Some files already belong to that branch and show as changes: base.txt."
    );
    assert!(view.tab_to("Finish switching to side"));
    view.press("enter");
    let head = checkout.join(".git/HEAD");
    assert!(view.wait_until(move |_, _| std::fs::read_to_string(&head).unwrap().contains("side")), "not finished");
    assert!(gone(&mut view));
    assert_eq!(run(&checkout, &["status", "--porcelain"]).trim(), "M mine.txt");
}

#[sgd_selfcheck_macros::view_test]
fn the_second_button_goes_back(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("stopped_back");
    let mut view = open(cx, &checkout);
    assert!(view.tab_to("Go back to main"));
    view.press("shift-tab");
    assert_eq!(view.focused_name().as_deref(), Some("Finish switching to side"));
    view.click("stopped-switch:go-back");
    let file = checkout.join("base.txt");
    assert!(view.wait_until(move |_, _| std::fs::read_to_string(&file).unwrap() == "base\n"), "not gone back");
    assert!(gone(&mut view));
    assert_eq!(run(&checkout, &["status", "--porcelain"]).trim(), "M mine.txt");
    assert_eq!(run(&checkout, &["branch", "--show-current"]).trim(), "main");
}

/// The person discarded the file in a terminal: the record alone shows no band.
#[sgd_selfcheck_macros::view_test]
fn a_record_that_is_out_of_date_shows_no_band(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("stopped_old");
    run(&checkout, &["checkout", "--quiet", "--", "base.txt"]);
    assert!(checkout.join(".git/sgd-written").exists());
    let mut view = ViewHarness::open(cx, &checkout);
    view.settle();
    assert!(gone(&mut view));
}

/// A record of an older version names no branch: the band says so and offers no button.
#[sgd_selfcheck_macros::view_test]
fn a_record_without_a_name_is_told_without_a_button(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = stopped("stopped_unnamed");
    let record = checkout.join(".git/sgd-written");
    let old: Vec<String> = std::fs::read_to_string(&record)
        .unwrap()
        .lines()
        .filter(|line| !["to ", "wrote ", "gone "].iter().any(|word| line.starts_with(word)))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&record, old.concat()).unwrap();
    let mut view = open(cx, &checkout);
    assert!(view.bounds("stopped-switch:finish").is_none() && view.bounds("stopped-switch:go-back").is_none());
}

/// Long names in the smallest window: both buttons are inside it, the sentence keeps room beside them, and the band leaves the
/// window to the files.
#[sgd_selfcheck_macros::view_test]
fn long_branch_names_leave_room_for_the_sentence(cx: &mut TestAppContext) {
    let from = "release/2027-spring-with-the-long-name-of-a-team";
    let to = "feature/customer-portal-rework-with-a-very-long-branch-name-that-does-not-fit-anywhere";
    let (_sandbox, checkout) = stopped_between("stopped_long", from, to);
    let mut view = open(cx, &checkout);
    view.cx.simulate_resize(gpui::size(gpui::px(1040.), gpui::px(608.)));
    view.settle();
    let text = view.bounds("stopped-switch:text").unwrap();
    let (finish, back) =
        (view.bounds("stopped-switch:finish").unwrap(), view.bounds("stopped-switch:go-back").unwrap());
    assert!(text.size.width > gpui::px(400.) && text.size.height < gpui::px(100.), "{text:?}");
    assert!(text.right() <= finish.left() && finish.right() <= back.left(), "{text:?} {finish:?} {back:?}");
    assert!(back.right() <= gpui::px(1040.), "{back:?}");
    // the whole name is what a screen reader hears
    assert!(view.tab_to(&format!("Finish switching to {to}")));
}
