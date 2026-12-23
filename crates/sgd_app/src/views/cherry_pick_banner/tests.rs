//! View tests of the cherry-pick banner: the equivalents of C#'s `CherryPickCheck` for what the band draws and presses
//! (a cherry-pick stopped before the app started, Continue waiting for the conflict, Abort asking first). The Git side
//! (the dialog, the order, the notices) is tested in `sgd_workspace`'s `cherry_pick`.

use std::path::{Path, PathBuf};

use gpui::{Entity, Role, TestAppContext, px, size};
use sgd_workspace::commands::{CommandRegistry, cherry_pick_commands as ids};
use sgd_workspace::dialogs::{AnyDialog, ConfirmationDialog, DialogDefault, DialogModel as _};
use sgd_workspace::workflow::CherryPickBanner;

use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common};
use common::run;

const LINES: &str = "a\nb\nc\nd\ne\nf\n";

/// main: Initial commit, Base (f.txt), "Log the sensor that timed out", "Retry sensor reads after a timeout" (edits f.txt
/// line a) and "Add g.txt". feature (checked out, from Base): "Feature edits line a" (conflicts with the retry).
fn repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    let checkout = sandbox.init(name);
    sandbox.write(&checkout, "README.md", "# demo\n");
    sandbox.commit(&checkout, "Initial commit");
    sandbox.write(&checkout, "f.txt", LINES);
    sandbox.commit(&checkout, "Base");
    run(&checkout, &["branch", "feature"]);
    sandbox.write(&checkout, "log.txt", "log the sensor\n");
    sandbox.commit(&checkout, "Log the sensor that timed out");
    sandbox.write(&checkout, "f.txt", &format!("a retry\n{}", &LINES[2..]));
    sandbox.commit(&checkout, "Retry sensor reads after a timeout");
    sandbox.write(&checkout, "g.txt", "g\n");
    sandbox.commit(&checkout, "Add g.txt");
    run(&checkout, &["switch", "--quiet", "feature"]);
    sandbox.write(&checkout, "f.txt", &format!("a feature\n{}", &LINES[2..]));
    sandbox.commit(&checkout, "Feature edits line a");
    checkout
}

/// A command run for its success (an expected failure: the cherry-pick stops on its conflict).
fn try_run(checkout: &Path, args: &[&str]) -> bool {
    common::try_run(checkout, args).is_ok()
}

/// The checkout with the retry cherry-picked onto feature and stopped on its conflict, as a terminal leaves it.
fn stopped(name: &str) -> (Sandbox, PathBuf, String) {
    let sandbox = Sandbox::new(name);
    let checkout = repository(&sandbox, "found");
    let tip = run(&checkout, &["rev-parse", "HEAD"]).trim().to_string();
    let retry = run(&checkout, &["rev-parse", "main~1"]).trim().to_string();
    assert!(!try_run(&checkout, &["cherry-pick", &retry]), "the cherry-pick should stop on a conflict");
    (sandbox, checkout, tip)
}

fn open(cx: &mut TestAppContext, checkout: &Path) -> (ViewHarness, Entity<CherryPickBanner>) {
    let mut view = ViewHarness::open(cx, checkout);
    let banner = view.read(|workspace, cx| workspace.shell().read(cx).cherry_pick().clone());
    assert!(view.wait_until(|_, cx| banner.read(cx).is_visible()), "the banner did not appear");
    view.settle();
    (view, banner)
}

fn commands(view: &mut ViewHarness) -> Entity<CommandRegistry> {
    view.shell.read_with(&view.cx, |shell, _| shell.commands().clone())
}

// C#: "a cherry-pick stopped before the app started shows its banner".
#[sgd_selfcheck_macros::view_test]
fn a_cherry_pick_stopped_before_the_app_started_shows_its_band_with_three_buttons(cx: &mut TestAppContext) {
    let (_sandbox, checkout, _tip) = stopped("cp_band_view");
    let (mut view, banner) = open(cx, &checkout);
    let headline = banner.read_with(&view.cx, |banner, _| banner.headline());
    assert_eq!(headline, "Cherry-pick stopped: 1 file has conflicts");

    // The band is under the status row (the chrome is 68 px) and its buttons are in a row at the right, inside it.
    let (cont, skip, abort) = (
        view.bounds("cherry-pick:continue").expect("Continue is drawn"),
        view.bounds("cherry-pick:skip").expect("Skip is drawn"),
        view.bounds("cherry-pick:abort").expect("Abort is drawn"),
    );
    assert!(cont.origin.y.as_f32() >= 68., "{cont:?}");
    assert!(cont.right() <= skip.origin.x && skip.right() <= abort.origin.x, "{cont:?} {skip:?} {abort:?}");
    assert!(abort.right().as_f32() <= 1270. - 12. + 0.5, "{abort:?}");
    assert!(cont.size.width.as_f32() >= 80.);
    // The body starts below the band: the Changes tab strip is under the buttons.
    let tab = view.bounds("tab:changes").expect("the Changes tab is drawn");
    assert!(tab.origin.y > cont.bottom(), "{tab:?} {cont:?}");

    // What a screen reader reads: the headline as a live region's text, the steps, the three buttons.
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Label, &headline);
    tree.expect(Role::Button, "Continue");
    tree.expect(Role::Button, "Skip this commit");
    tree.expect(Role::Button, "Abort…");
    let steps = banner.read_with(&view.cx, |banner, _| banner.steps());
    assert_eq!(steps.len(), 1);
    tree.expect(Role::Label, &steps[0].accessible_name());
    assert!(steps[0].accessible_name().starts_with("Stopped: "));

    // The window's own minimum size: nothing overflows.
    view.cx.simulate_resize(size(px(1040.), px(608.)));
    view.settle();
    let abort = view.bounds("cherry-pick:abort").expect("Abort is drawn at the minimum window");
    assert!(abort.right().as_f32() <= 1040. - 12. + 0.5, "{abort:?}");
    assert!(view.bounds("tab:changes").unwrap().origin.y.as_f32() > 68.);
}

// C#: "Continue waits for the conflict to be resolved", "taking the picked side resolves it and enables Continue".
#[sgd_selfcheck_macros::view_test]
fn continue_waits_for_the_conflict_and_finishes_the_cherry_pick(cx: &mut TestAppContext) {
    let (_sandbox, checkout, tip) = stopped("cp_continue_view");
    let (mut view, banner) = open(cx, &checkout);
    let registry = commands(&mut view);

    // Continue says why it cannot run, and a press does nothing.
    let tooltip =
        registry.read_with(&view.cx, |commands, _| commands.get(ids::CONTINUE).unwrap().tooltip().to_string());
    assert_eq!(tooltip, "Resolve and stage f.txt first");
    assert!(!registry.read_with(&view.cx, |commands, cx| commands.can_execute(ids::CONTINUE, cx)));
    view.click("cherry-pick:continue");
    assert!(banner.read_with(&view.cx, |banner, _| banner.is_visible()));

    // Resolve it in the checkout (as the conflict tools would), then refresh: Continue is enabled and finishes.
    std::fs::write(checkout.join("f.txt"), format!("a feature and retry\n{}", &LINES[2..])).unwrap();
    run(&checkout, &["add", "f.txt"]);
    view.press("f5");
    assert!(view.wait_until(|_, cx| banner.read(cx).can_continue()), "Continue was not enabled");
    view.settle();
    assert!(registry.read_with(&view.cx, |commands, cx| commands.can_execute(ids::CONTINUE, cx)));
    view.click("cherry-pick:continue");
    assert!(view.wait_until(|_, cx| !banner.read(cx).is_visible()), "the cherry-pick did not finish");
    view.settle();
    assert!(view.bounds("cherry-pick:continue").is_none(), "the band is gone");
    let subjects = run(&checkout, &["log", "--format=%s", "-2"]);
    assert_eq!(subjects.lines().collect::<Vec<_>>(), ["Retry sensor reads after a timeout", "Feature edits line a"]);
    assert_ne!(run(&checkout, &["rev-parse", "HEAD"]).trim(), tip);
}

// C#: "Abort asks first, and Cancel is the default", "Abort returns the branch to where it was".
#[sgd_selfcheck_macros::view_test]
fn abort_asks_first_and_returns_the_branch_to_where_it_was(cx: &mut TestAppContext) {
    let (_sandbox, checkout, tip) = stopped("cp_abort_view");
    let (mut view, banner) = open(cx, &checkout);
    view.click("cherry-pick:abort");
    assert!(
        view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).current().is_some()),
        "Abort did not ask"
    );
    let dialog: AnyDialog =
        view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).current().cloned()).unwrap();
    let confirmation = dialog.downcast::<ConfirmationDialog>().expect("a confirmation");
    confirmation.read_with(&view.cx, |dialog, _| {
        assert!(dialog.dialog().destructive);
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
        assert!(dialog.message.starts_with("This returns feature to where it was"), "{}", dialog.message);
    });
    // Cancel keeps the cherry-pick.
    view.cx.update(|_, cx| dialog.cancel(cx));
    view.settle();
    assert!(banner.read_with(&view.cx, |banner, _| banner.is_visible()));
    // Accepting aborts it.
    view.click("cherry-pick:abort");
    assert!(view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).current().is_some()));
    let dialog: AnyDialog =
        view.shell.read_with(&view.cx, |shell, cx| shell.dialogs().read(cx).current().cloned()).unwrap();
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, cx| !banner.read(cx).is_visible()), "Abort did not finish");
    view.settle();
    assert_eq!(run(&checkout, &["rev-parse", "HEAD"]).trim(), tip);
    assert!(run(&checkout, &["status", "--porcelain"]).trim().is_empty());
}

// DESIGN: "the status row then shows the path, not Continue in Terminal"; the conflicted row and the comparison's header
// carry their Conflict tags. C#: `StatusViewModel.IdleText` and the `tag conflict` row.
#[sgd_selfcheck_macros::view_test]
fn the_status_row_shows_the_path_and_the_conflict_tags_show_while_the_banner_owns_the_state(cx: &mut TestAppContext) {
    let (_sandbox, checkout, _tip) = stopped("cp_status_view");
    let (mut view, banner) = open(cx, &checkout);
    assert!(banner.read_with(&view.cx, |banner, _| banner.is_visible()));

    let status = view.read(|workspace, cx| workspace.shell().read(cx).status().read(cx).idle_text().to_string());
    assert!(!status.contains("Continue in Terminal"), "{status:?}");
    assert!(status.ends_with("found"), "the status row says {status:?}");

    // The conflicted row has its tag, and the comparison's header names the unmerged state, at both window sizes.
    assert!(view.wait_until(|workspace, cx| workspace.shell().read(cx).changes(cx).read(cx).unstaged().len() == 1));
    view.settle();
    assert!(view.bounds("conflict-tag:0").is_some(), "the conflicted row has no Conflict tag");
    view.click("unstaged:0");
    view.settle();
    for width in [1270., 1040.] {
        view.cx.simulate_resize(size(px(width), px(608.)));
        view.settle();
        let tag = view.bounds("header:tag").expect("the header's state tag is drawn");
        let segments = view.bounds("layout:unified").expect("the layout segments are drawn");
        assert!(tag.right().as_f32() + 8. <= segments.origin.x.as_f32() - 2. + 0.5, "{width}: {tag:?} {segments:?}");
        A11yTree::of(&mut view.cx).expect(Role::Label, "Conflict · both modified");
    }
}

/// The band's buttons and the conflict tools are tab stops: Enter and Space press them.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_the_band_s_buttons_and_the_conflict_tools(cx: &mut TestAppContext) {
    let (_sandbox, checkout, _tip) = stopped("cp_tab_view");
    let (mut view, banner) = open(cx, &checkout);
    // Continue waits for the conflict, so Tab passes over it.
    let buttons = ["cherry-pick:continue", "cherry-pick:skip", "cherry-pick:abort"];
    assert!(view.tab_to("Skip this commit"));
    assert_eq!(view.ringed(&buttons), Some("cherry-pick:skip"));
    view.press("tab");
    assert_eq!(view.ringed(&buttons), Some("cherry-pick:abort"));
    view.press("enter");
    assert!(view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open()), "Abort asks");
    view.press("escape");
    view.settle();
    let tools: Vec<String> = A11yTree::of(&mut view.cx)
        .all(Role::Button)
        .iter()
        .map(|node| node.name().to_string())
        .filter(|name| name.starts_with("Use ") || name == "Open in editor" || name == "Mark resolved and stage")
        .collect();
    assert_eq!(tools.len(), 4, "{tools:?}");
    assert!(view.tab_to(&tools[0]), "Tab did not reach {}", tools[0]);
    assert!(view.bounds("button:focus-ring").is_some());
    view.press("tab");
    assert_eq!(view.focused_name().as_deref(), Some(tools[1].as_str()));
    // Space on "Use theirs" resolves the file: Continue can run.
    view.press("space");
    view.settle();
    let registry = commands(&mut view);
    assert!(view.wait_until(|_, cx| registry.read(cx).can_execute(ids::CONTINUE, cx)));
    assert!(banner.read_with(&view.cx, |banner, _| banner.is_visible()));
}
