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

/// Cancel while a hook of a cherry-pick runs: the pick stays in progress, the band comes, and it is said.
#[sgd_selfcheck_macros::view_test]
fn a_cherry_pick_cancelled_in_a_hook_shows_its_band_and_says_so(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("cp_cancel_hook");
    let checkout = repository(&sandbox, "found");
    let hook = sandbox.write(&checkout, ".git/hooks/prepare-commit-msg", "#!/bin/sh\n: > .git/started\nsleep 20\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = hook;

    let mut view = ViewHarness::open(cx, &checkout);
    let history = view.read(|workspace, cx| workspace.shell().read(cx).workspace().read(cx).history().clone());
    view.click("tab:history");
    let main = |cx: &gpui::App| history.read(cx).branches().iter().find(|branch| branch.name == "main").cloned();
    assert!(view.wait_until(|_, cx| main(cx).is_some()), "the branches were not read");
    let target = view.cx.update(|_, cx| main(cx)).unwrap();
    history.update(&mut view.cx, |history, cx| history.select_branch(&target, cx));
    assert!(view.wait_until(|_, cx| history.read(cx).commits().iter().any(|row| row.subject == "Add g.txt")));
    view.settle();
    let row = history.read_with(&view.cx, |history, _| {
        history.commits().iter().find(|row| row.subject == "Add g.txt").cloned().unwrap()
    });
    history.update(&mut view.cx, |history, cx| history.set_selection(vec![row.clone()], Some(row), cx));
    assert!(view.wait_until(|_, cx| history.read(cx).cherry_pick().allowed), "the pick is not allowed");
    assert!(view.command(ids::START));
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    assert!(view.wait_until(|_, cx| dialogs.read(cx).is_open()), "no dialog");
    let dialog: AnyDialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let (found, _cancel) = view.cancel_write_when(checkout.join(".git/started"));
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, cx| operations.read(cx).has_error()), "nothing is said");
    assert!(found.get(), "no write was seen");
    assert!(checkout.join(".git/started").exists(), "the hook did not run");
    let banner = view.read(|workspace, cx| workspace.shell().read(cx).cherry_pick().clone());
    assert!(view.wait_until(|_, cx| banner.read(cx).is_visible()), "the banner did not appear");
    view.settle();
    assert!(checkout.join(".git/CHERRY_PICK_HEAD").exists());
    let said = operations.read_with(&view.cx, |tracker, _| tracker.error().map(|error| error.details.clone()));
    let said = said.expect("the sentence did not stay");
    assert!(said.contains("It was cancelled. The picked changes are in the files and staged"), "{said}");
}

/// A file in conflict edited since the banner read the state: Skip reads again and asks, naming it; nothing is thrown
/// away before the yes.
#[sgd_selfcheck_macros::view_test]
fn skip_after_an_edit_asks_about_the_file(cx: &mut TestAppContext) {
    let (_sandbox, checkout, _tip) = stopped("cp_skip_edited");
    let (mut view, banner) = open(cx, &checkout);
    std::fs::write(checkout.join("f.txt"), "half resolved\n").unwrap();
    let (dialog, confirmation) = question(&mut view, "cherry-pick:skip");
    confirmation.read_with(&view.cx, |dialog, _| assert_eq!(dialog.target.as_deref(), Some("f.txt")));
    assert!(checkout.join(".git/CHERRY_PICK_HEAD").exists());
    assert_eq!(std::fs::read_to_string(checkout.join("f.txt")).unwrap(), "half resolved\n");
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, cx| !banner.read(cx).is_visible()), "the Skip did not work");
    assert!(!checkout.join(".git/CHERRY_PICK_HEAD").exists());
}

/// The Abort question is about what is there when it opens, not about what the banner read before.
#[sgd_selfcheck_macros::view_test]
fn abort_asks_about_the_state_read_as_the_question_opens(cx: &mut TestAppContext) {
    let (_sandbox, checkout, tip) = stopped("cp_abort_edited");
    let (mut view, banner) = open(cx, &checkout);
    std::fs::write(checkout.join("f.txt"), "half resolved\n").unwrap();
    view.click("cherry-pick:abort");
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    assert!(view.wait_until(|_, cx| dialogs.read(cx).is_open()), "Abort did not ask");
    let dialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    let ready = dialog.clone();
    assert!(view.wait_until(|_, cx| ready.can_accept(cx)), "the state was not read");
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, cx| !banner.read(cx).is_visible()), "the abort did not happen");
    assert_eq!(run(&checkout, &["rev-parse", "HEAD"]).trim(), tip);
}

/// The state is read again behind the Abort question: what that read says is what the question shows.
#[sgd_selfcheck_macros::view_test]
fn abort_shows_what_was_read_behind_the_question(cx: &mut TestAppContext) {
    let (_sandbox, checkout, _) = stopped("cp_abort_drawn");
    let (mut view, _banner) = open(cx, &checkout);
    let todo = checkout.join(".git").join("sequencer");
    std::fs::create_dir_all(&todo).unwrap();
    std::fs::write(todo.join("todo"), "not a line of a todo list\n").unwrap();
    view.click("cherry-pick:abort");
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    assert!(view.wait_until(|_, cx| dialogs.read(cx).is_open()), "Abort did not ask");
    let dialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    let ready = dialog.clone();
    assert!(view.wait_until(|_, cx| ready.can_accept(cx)), "the state was not read");
    view.settle();
    let message =
        dialog.downcast::<ConfirmationDialog>().unwrap().read_with(&view.cx, |dialog, _| dialog.message.to_string());
    assert!(message.contains("what it applied"), "the read says nothing new: {message}");
    let shown = A11yTree::of(&mut view.cx).outline();
    assert!(shown.contains(&message), "{shown}");
}

/// `stopped`, with `staged` more files staged by hand meanwhile.
fn staged_and_stopped(name: &str, staged: usize) -> (Sandbox, PathBuf) {
    let (sandbox, checkout, _) = stopped(name);
    for n in 1..=staged {
        std::fs::write(checkout.join(format!("file-{n}.txt")), "x\n").unwrap();
        run(&checkout, &["add", &format!("file-{n}.txt")]);
    }
    (sandbox, checkout)
}

fn question(view: &mut ViewHarness, button: &str) -> (AnyDialog, Entity<ConfirmationDialog>) {
    view.click(button);
    let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    assert!(view.wait_until(|_, cx| dialogs.read(cx).is_open()), "{button} did not ask");
    let dialog = dialogs.read_with(&view.cx, |dialogs, _| dialogs.current().cloned()).unwrap();
    let ready = dialog.clone();
    assert!(view.wait_until(|_, cx| ready.can_accept(cx)), "the list was not read");
    let confirmation = dialog.downcast::<ConfirmationDialog>().expect("a confirmation");
    (dialog, confirmation)
}

#[sgd_selfcheck_macros::view_test]
fn skip_names_the_staged_files_that_would_be_lost(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = staged_and_stopped("cp_skip_lost", 7);
    let (mut view, _banner) = open(cx, &checkout);
    let (dialog, confirmation) = question(&mut view, "cherry-pick:skip");
    confirmation.read_with(&view.cx, |dialog, _| {
        assert_eq!(dialog.dialog().title.as_ref(), "Skip this commit?");
        assert_eq!(dialog.dialog().default_button(), DialogDefault::Cancel);
        assert!(dialog.message.contains("can't be brought back"), "{}", dialog.message);
        assert_eq!(
            dialog.target.as_deref(),
            Some("file-1.txt\nfile-2.txt\nfile-3.txt\nfile-4.txt\nfile-5.txt\nand 2 more")
        );
    });
    // Cancel loses nothing.
    view.cx.update(|_, cx| dialog.cancel(cx));
    view.settle();
    assert!(checkout.join(".git/CHERRY_PICK_HEAD").exists());
    assert!(checkout.join("file-7.txt").exists());
}

#[sgd_selfcheck_macros::view_test]
fn abort_names_the_staged_files_that_would_be_lost(cx: &mut TestAppContext) {
    let (_sandbox, checkout) = staged_and_stopped("cp_abort_lost", 1);
    let (mut view, banner) = open(cx, &checkout);
    let (dialog, confirmation) = question(&mut view, "cherry-pick:abort");
    confirmation.read_with(&view.cx, |dialog, _| {
        assert!(dialog.message.ends_with("They can't be brought back by the app."), "{}", dialog.message);
        assert_eq!(dialog.target.as_deref(), Some("file-1.txt"));
    });
    // What was read behind the dialog is what it shows, not only what its model holds.
    view.settle();
    let shown = A11yTree::of(&mut view.cx).outline();
    assert!(shown.contains("They can't be brought back by the app."), "{shown}");
    view.cx.update(|_, cx| dialog.accept(cx));
    assert!(view.wait_until(|_, cx| !banner.read(cx).is_visible()), "the abort did not happen");
}

/// Something staged while the question is open: nothing is done, and the question comes again with it.
#[sgd_selfcheck_macros::view_test]
fn a_list_that_grew_while_the_question_was_open_is_asked_about_again(cx: &mut TestAppContext) {
    for button in ["cherry-pick:skip", "cherry-pick:abort"] {
        let (_sandbox, checkout) = staged_and_stopped("cp_lost_grew", 1);
        let (mut view, _banner) = open(cx, &checkout);
        let (dialog, _) = question(&mut view, button);
        std::fs::write(checkout.join("late.txt"), "late\n").unwrap();
        run(&checkout, &["add", "late.txt"]);
        view.cx.update(|_, cx| dialog.accept(cx));
        let dialogs = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
        let named = |cx: &gpui::App| {
            let current = dialogs.read(cx).current().cloned()?;
            current.downcast::<ConfirmationDialog>()?.read(cx).target.clone()
        };
        assert!(
            view.wait_until(|_, cx| named(cx).is_some_and(|files| files.contains("late.txt"))),
            "{button}: not asked again"
        );
        assert!(checkout.join(".git/CHERRY_PICK_HEAD").exists(), "{button} went through");
    }
}

/// What a question says and lists, both parts.
fn said(view: &ViewHarness, confirmation: &Entity<ConfirmationDialog>) -> [String; 4] {
    confirmation.read_with(&view.cx, |dialog, _| {
        let (also, more) = dialog.also.clone().unzip();
        [Some(dialog.message.clone()), dialog.target.clone(), also, more]
            .map(|text| text.map(|text| text.to_string()).unwrap_or_default())
    })
}

/// Git takes an edited file in conflict away without a word: Skip and Abort name it, beside what is staged.
#[sgd_selfcheck_macros::view_test]
fn skip_and_abort_name_the_edited_files_in_conflict(cx: &mut TestAppContext) {
    for (button, staged) in
        [("cherry-pick:skip", 0), ("cherry-pick:skip", 2), ("cherry-pick:abort", 0), ("cherry-pick:abort", 2)]
    {
        let case = format!("{button}, {staged} staged");
        let (_sandbox, checkout) = staged_and_stopped("cp_lost_conflict", staged);
        std::fs::write(checkout.join("f.txt"), "half resolved\n").unwrap();
        let (mut view, banner) = open(cx, &checkout);
        let (dialog, confirmation) = question(&mut view, button);
        let [message, files, also, more] = said(&view, &confirmation);
        let conflicts = "which are in conflict, is removed too";
        if staged == 0 {
            assert!(message.contains(conflicts) && !message.contains("staged changes"), "{case}: {message}");
            assert_eq!((files.as_str(), also.as_str()), ("f.txt", ""), "{case}");
        } else {
            assert!(message.contains("staged changes of these files"), "{case}: {message}");
            assert_eq!(files, "file-1.txt\nfile-2.txt", "{case}");
            assert!(also.contains(conflicts), "{case}: {also}");
            assert_eq!(more, "f.txt", "{case}");
        }
        view.settle();
        let shown = A11yTree::of(&mut view.cx).outline();
        assert!(shown.contains(conflicts), "{case}: {shown}");
        // Cancel loses nothing; the yes goes through.
        view.cx.update(|_, cx| dialog.cancel(cx));
        view.settle();
        assert_eq!(std::fs::read_to_string(checkout.join("f.txt")).unwrap(), "half resolved\n", "{case}");
        let (dialog, _) = question(&mut view, button);
        view.cx.update(|_, cx| dialog.accept(cx));
        assert!(view.wait_until(|_, cx| !banner.read(cx).is_visible()), "{case}: not done");
        assert_ne!(std::fs::read_to_string(checkout.join("f.txt")).unwrap(), "half resolved\n", "{case}");
    }
}

/// A cherry-pick whose details cannot be read is never aborted in silence: the files that can be listed are, and else
/// the question says that they could not be.
#[sgd_selfcheck_macros::view_test]
fn abort_of_an_unreadable_pick_says_what_would_be_lost(cx: &mut TestAppContext) {
    for index_readable in [true, false] {
        let (_sandbox, checkout, _) = stopped("cp_abort_unread");
        std::fs::write(checkout.join("f.txt"), "half resolved\n").unwrap();
        let (mut view, _banner) = open(cx, &checkout);
        let todo = checkout.join(".git").join("sequencer");
        std::fs::create_dir_all(&todo).unwrap();
        std::fs::write(todo.join("todo"), "not a line of a todo list\n").unwrap();
        if !index_readable {
            std::fs::write(checkout.join(".git/index"), "not an index").unwrap();
        }
        let (_dialog, confirmation) = question(&mut view, "cherry-pick:abort");
        let [message, files, ..] = said(&view, &confirmation);
        if index_readable {
            assert!(message.contains("which are in conflict"), "{message}");
            assert_eq!(files, "f.txt");
        } else {
            assert!(message.contains("What would be lost could not be read."), "{message}");
            assert_eq!(files, "");
        }
    }
}
