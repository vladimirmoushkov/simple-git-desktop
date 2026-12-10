//! Port of `DialogServiceTests` (tests/SimpleGit.Workspace.Tests/ShellTests.cs; the form-field test follows with
//! FormDialog), plus the covering, queue and load-behind rules of `DialogService` and `DialogViewModel`.

use super::*;
use gpui::TestAppContext;
use std::time::Duration;

/// A dialog that validates on accept: `Some(message)` fails with that error off the UI thread.
struct NameDialog {
    state: DialogState,
    name: String,
    rejection: Option<&'static str>,
    loaded: Vec<String>,
    load_failed: Option<String>,
    closed: Option<bool>,
}

impl NameDialog {
    fn new(rejection: Option<&'static str>) -> Self {
        let mut state = DialogState::new("New branch");
        state.primary_text = "Create branch".into();
        Self { state, name: String::new(), rejection, loaded: Vec::new(), load_failed: None, closed: None }
    }
}

impl EventEmitter<DialogEvent> for NameDialog {}

impl DialogModel for NameDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, _cx: &App) -> bool {
        !self.state.is_busy() && !self.name.trim().is_empty()
    }

    fn on_accepting(&mut self, _cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        match self.rejection {
            None => Accepting::Close,
            Some(message) => Accepting::Wait(cx.background_spawn(async move { Err(anyhow::anyhow!(message)) })),
        }
    }

    fn on_closed(&mut self, accepted: bool, _cx: &mut Context<Self>) {
        self.closed = Some(accepted);
    }
}

fn service(cx: &mut TestAppContext) -> Entity<DialogService> {
    cx.new(|_| DialogService::new())
}

fn current_is<D: DialogModel>(dialogs: &Entity<DialogService>, cx: &mut TestAppContext) -> Option<Entity<D>> {
    dialogs.read_with(cx, |d, _| d.current().and_then(AnyDialog::downcast::<D>))
}

#[gpui::test]
async fn one_dialog_at_a_time_and_the_rest_wait(cx: &mut TestAppContext) {
    let dialogs = service(cx);
    let first = dialogs.update(cx, |d, cx| {
        d.confirm(
            "Delete worktree?",
            "The folder and its files are removed.",
            Some(r"C:\dev\worktrees\orchard-hotfix".into()),
            "Delete worktree",
            true,
            cx,
        )
    });
    let second = dialogs.update(cx, |d, cx| d.show_message("Details", "fatal: rejected", None, false, cx));
    let confirmation = current_is::<ConfirmationDialog>(&dialogs, cx).expect("the confirmation is shown");
    assert_eq!(dialogs.read_with(cx, |d, _| d.pending()), 1);
    // Destructive: Enter cancels.
    assert_eq!(confirmation.read_with(cx, |c, _| c.dialog().default_button()), DialogDefault::Cancel);
    cx.update(|cx| confirmation.activate_default(cx));
    assert!(!first.await);
    let message = current_is::<MessageDialog>(&dialogs, cx).expect("the message follows");
    cx.update(|cx| message.accept(cx));
    second.await;
    assert!(dialogs.read_with(cx, |d, _| d.current().is_none()));
}

#[gpui::test]
async fn a_dialog_shown_over_another_returns_to_it(cx: &mut TestAppContext) {
    let dialogs = service(cx);
    let form = cx.new(|_| NameDialog::new(None));
    let shown = dialogs.update(cx, |d, cx| d.show(form.clone(), cx));
    let confirm =
        dialogs.update(cx, |d, cx| d.confirm_over("Discard changes?", "They are lost.", None, "Discard", true, cx));
    assert!(current_is::<ConfirmationDialog>(&dialogs, cx).is_some());
    assert_eq!(dialogs.read_with(cx, |d, _| d.covered().count()), 1);
    let confirmation = current_is::<ConfirmationDialog>(&dialogs, cx).unwrap();
    cx.update(|cx| confirmation.accept(cx));
    assert!(confirm.await);
    assert_eq!(current_is::<NameDialog>(&dialogs, cx).map(|e| e.entity_id()), Some(form.entity_id()));
    form.update(cx, |f, _| f.name = "feature/x".into());
    cx.update(|cx| form.accept(cx));
    assert!(shown.await);
    assert_eq!(form.read_with(cx, |f, _| f.closed), Some(true));
}

#[gpui::test]
async fn a_dialog_cancelled_while_it_waited_is_skipped(cx: &mut TestAppContext) {
    let dialogs = service(cx);
    let first = cx.new(|_| NameDialog::new(None));
    let waiting = cx.new(|_| NameDialog::new(None));
    let last = cx.new(|_| NameDialog::new(None));
    dialogs.update(cx, |d, cx| {
        let _first = d.show(first.clone(), cx);
        let _waiting = d.show(waiting.clone(), cx);
        let _last = d.show(last.clone(), cx);
    });
    cx.update(|cx| waiting.cancel(cx));
    cx.update(|cx| first.cancel(cx));
    assert_eq!(current_is::<NameDialog>(&dialogs, cx).map(|e| e.entity_id()), Some(last.entity_id()));
    assert_eq!(dialogs.read_with(cx, |d, _| d.pending()), 0);
}

#[gpui::test]
async fn validation_keeps_the_dialog_open_with_its_error(cx: &mut TestAppContext) {
    let dialogs = service(cx);
    let form = cx.new(|_| NameDialog::new(Some("A branch named feature/x already exists.")));
    let _shown = dialogs.update(cx, |d, cx| d.show(form.clone(), cx));
    // Nothing to accept yet: Enter does nothing.
    cx.update(|cx| form.activate_default(cx));
    assert!(!form.read_with(cx, |f, _| f.dialog().is_busy()));
    form.update(cx, |f, _| f.name = "feature/x".into());
    cx.update(|cx| form.accept(cx));
    assert!(form.read_with(cx, |f, _| f.dialog().is_busy()));
    cx.run_until_parked();
    form.read_with(cx, |f, _| {
        assert!(!f.dialog().is_closed());
        assert!(!f.dialog().is_busy());
        assert_eq!(f.dialog().error.as_deref(), Some("A branch named feature/x already exists."));
    });
}

#[gpui::test]
async fn load_behind_applies_while_open_and_shows_its_text_after_150_ms(cx: &mut TestAppContext) {
    let dialogs = service(cx);
    let form = cx.new(|_| NameDialog::new(None));
    let _shown = dialogs.update(cx, |d, cx| d.show(form.clone(), cx));
    let (release, released) = oneshot::channel::<()>();
    let handled = form.update(cx, |f, cx| {
        f.load_behind(
            "Reading branches…",
            move |_| async move {
                let _ = released.await;
                Ok(vec!["main".to_string(), "feature/x".to_string()])
            },
            |f, branches, _| f.loaded = branches,
            |f, error, _| f.load_failed = Some(error.to_string()),
            cx,
        )
    });
    assert!(form.read_with(cx, |f, _| f.dialog().is_loading() && f.dialog().loading_text().is_none()));
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();
    assert_eq!(
        form.read_with(cx, |f, _| f.dialog().loading_text().map(|t| t.to_string())),
        Some("Reading branches…".into())
    );
    release.send(()).unwrap();
    cx.run_until_parked();
    let _ = handled.await;
    form.read_with(cx, |f, _| {
        assert_eq!(f.loaded, ["main", "feature/x"]);
        assert!(!f.dialog().is_loading());
        assert!(f.dialog().loading_text().is_none());
    });
}

#[gpui::test]
async fn a_newer_load_replaces_an_older_one_and_closing_drops_it(cx: &mut TestAppContext) {
    let dialogs = service(cx);
    let form = cx.new(|_| NameDialog::new(None));
    let _shown = dialogs.update(cx, |d, cx| d.show(form.clone(), cx));
    let (old_release, old_released) = oneshot::channel::<()>();
    let (new_release, new_released) = oneshot::channel::<()>();
    let (old_token, old_seen) = std::sync::mpsc::channel::<Cancel>();
    form.update(cx, |f, cx| {
        let _load1 = f.load_behind(
            "Reading…",
            move |cancel| {
                let _ = old_token.send(cancel);
                async move {
                    let _ = old_released.await;
                    Ok(vec!["old".to_string()])
                }
            },
            |f, v, _| f.loaded = v,
            |_, _, _| {},
            cx,
        );
        let _load2 = f.load_behind(
            "Reading…",
            move |_| async move {
                let _ = new_released.await;
                Ok(vec!["new".to_string()])
            },
            |f, v, _| f.loaded = v,
            |_, _, _| {},
            cx,
        );
    });
    cx.run_until_parked();
    // The older read was asked to stop (off the UI thread).
    assert!(old_seen.recv().unwrap().is_cancelled());
    let _ = old_release.send(());
    let _ = new_release.send(());
    cx.run_until_parked();
    assert_eq!(form.read_with(cx, |f, _| f.loaded.clone()), ["new"]);

    // A read still running when the dialog closes is dropped.
    let (late_release, late_released) = oneshot::channel::<()>();
    form.update(cx, |f, cx| {
        let _load3 = f.load_behind(
            "Reading…",
            move |_| async move {
                let _ = late_released.await;
                Err::<Vec<String>, _>(anyhow::anyhow!("fatal: too late"))
            },
            |f, v, _| f.loaded = v,
            |f, e, _| f.load_failed = Some(e.to_string()),
            cx,
        );
    });
    cx.update(|cx| form.cancel(cx));
    let _ = late_release.send(());
    cx.run_until_parked();
    form.read_with(cx, |f, _| {
        assert_eq!(f.load_failed, None);
        assert!(!f.dialog().is_loading());
        assert_eq!(f.closed, Some(false));
    });
}

#[gpui::test]
fn a_message_drops_details_that_repeat_it(cx: &mut TestAppContext) {
    let same = cx.new(|_| MessageDialog::new("Push failed", "fatal: rejected", Some(" fatal: rejected \n"), true));
    assert!(!same.read_with(cx, |m, _| m.has_details()));
    let longer =
        cx.new(|_| MessageDialog::new("Push failed", "fatal: rejected", Some("To origin\nfatal: rejected"), true));
    longer.read_with(cx, |m, _| {
        assert!(m.has_details());
        assert_eq!(m.dialog().width, 560.0);
        assert!(!m.dialog().has_cancel());
        assert_eq!(m.dialog().default_button(), DialogDefault::Primary);
    });
}
