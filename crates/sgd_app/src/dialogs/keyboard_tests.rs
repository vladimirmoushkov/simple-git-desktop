//! Every dialog the app has, by keyboard: Tab and Shift+Tab go round all of its controls and never leave it, the
//! focused control shows, Escape cancels, and Enter runs the primary action - except where that destroys something,
//! where the dialog starts on Cancel. The dialogs are read from the sources, so a new one needs its row here.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use gpui::{AppContext as _, Role, TestAppContext, px, size};
use sgd_workspace::commands::{CommandRegistry, merge_commands, settings_commands};
use sgd_workspace::dialogs::{AnyDialog, DialogDefault, DialogModel, DialogService};
use sgd_workspace::header::{FolderPathDialog, SavePathDialog};
use sgd_workspace::signin::{RedirectPrompt, RedirectRefusedDialog};
use sgd_workspace::workflow::AddSubmoduleDialog;

use crate::controls::a11y::testing::{A11yNode, A11yTree};
use crate::views::test_support::{Sandbox, ViewHarness};

/// The roles the keyboard must stop on.
const CONTROLS: [Role; 9] = [
    Role::Button,
    Role::CheckBox,
    Role::RadioButton,
    Role::ComboBox,
    Role::TextInput,
    Role::PasswordInput,
    Role::MultilineTextInput,
    Role::ListBox,
    Role::Link,
];

const PRIMARY_ENTER: &str = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };

enum Open {
    Sample(&'static str),
    Command(&'static str),
    Show(fn(&mut ViewHarness)),
}

struct Row {
    /// The dialog's type, as the sources name it.
    kind: &'static str,
    open: Open,
    is: fn(&AnyDialog) -> bool,
    /// Typed before Enter, where the primary action waits for it; a tab moves to the next field.
    fill: &'static str,
    /// The keys that run the primary action from where the dialog starts.
    accept: &'static str,
    /// The controls that are disabled as the dialog opens: by the keyboard they are passed over.
    disabled: &'static [&'static str],
}

macro_rules! row {
    ($kind:ident, $open:expr) => {
        row!($kind, $open, "", "enter", &[])
    };
    ($kind:ident, $open:expr, $fill:expr, $accept:expr, $disabled:expr) => {
        Row {
            kind: stringify!($kind),
            open: $open,
            is: |dialog| dialog.downcast::<sgd_workspace_dialogs::$kind>().is_some(),
            fill: $fill,
            accept: $accept,
            disabled: $disabled,
        }
    };
}

mod sgd_workspace_dialogs {
    pub use sgd_workspace::dialogs::{ConfirmationDialog, MessageDialog};
    pub use sgd_workspace::header::*;
    pub use sgd_workspace::settings::{
        GitHubAccountsDialog, IdentitiesDialog, IdentityFormDialog, RepositorySettingsDialog, SettingsDialog,
    };
    pub use sgd_workspace::signin::*;
    pub use sgd_workspace::workflow::*;
}

fn show<D: DialogModel>(view: &mut ViewHarness, make: impl FnOnce() -> D) {
    let service: gpui::Entity<DialogService> = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    view.cx.update(|_, cx| {
        let dialog = cx.new(|_| make());
        service.update(cx, |service, cx| {
            service.show_over(dialog, cx);
        });
    });
}

fn rows() -> Vec<Row> {
    use Open::{Command, Sample, Show};
    vec![
        row!(SettingsDialog, Command(settings_commands::OPEN_SETTINGS)),
        row!(IdentitiesDialog, Command(settings_commands::EDIT_IDENTITIES), "", "enter", &["Edit…", "Remove…"]),
        row!(
            IdentityFormDialog,
            Show(|view| {
                view.command(settings_commands::EDIT_IDENTITIES);
                view.settle();
                assert!(view.tab_to("Add identity…") || view.tab_to("Add…"), "no way to add an identity");
                view.press("enter");
            }),
            "Ada\tada@example.com",
            "enter",
            &["Add"]
        ),
        row!(RepositorySettingsDialog, Command(settings_commands::CONFIGURE_REMOTE)),
        // (the sample's store cannot save a sign-in)
        row!(GitHubAccountsDialog, Sample("github-accounts-two"), "", "enter", &["Sign in…"]),
        row!(ConfirmationDialog, Sample("confirm")),
        row!(ConfirmationDialog, Sample("confirm-destructive")),
        row!(ConfirmationDialog, Sample("discard")),
        row!(ConfirmationDialog, Sample("discard-many")),
        // (a question that became a refusal: "Close" alone)
        row!(ConfirmationDialog, Sample("discard-refused")),
        row!(ConfirmationDialog, Sample("push-elsewhere")),
        row!(MessageDialog, Sample("error")),
        row!(CloneDialog, Sample("clone"), "https://example.invalid/a.git", "enter", &["Clone"]),
        row!(NewWorktreeDialog, Sample("new-worktree"), "topic", "enter", &["Create worktree"]),
        row!(MoveWorktreeDialog, Sample("move-worktree")),
        row!(LockWorktreeDialog, Sample("lock-worktree")),
        row!(DeleteWorktreeDialog, Sample("delete-worktree")),
        row!(RemoveLeftDialog, Sample("remove-left-worktree"), "", "enter", &["Remove"]),
        row!(
            FolderPathDialog,
            Show(|view| show(view, || FolderPathDialog::new("Add repository", "Add"))),
            "/nowhere",
            "enter",
            &["Add"]
        ),
        row!(SavePathDialog, Show(|view| show(view, || SavePathDialog::new("Export patch", "Save", "a.patch")))),
        row!(NewBranchDialog, Sample("new-branch"), "topic", "enter", &["Create branch"]),
        row!(PublishDialog, Sample("publish")),
        row!(RewriteRemoteDialog, Sample("rewrite-remote"), "", "enter", &["Rewrite remote branch"]),
        row!(SwitchWithChangesDialog, Sample("switch")),
        row!(
            AddSubmoduleDialog,
            Show(|view| show(view, || AddSubmoduleDialog::new("orchard", "C:/orchard", HashSet::new()))),
            "https://example.invalid/web.git",
            "enter",
            &["Add submodule"]
        ),
        row!(UndoCommitDialog, Sample("undo")),
        // (Enter is a new line in the message)
        row!(SquashDialog, Sample("squash"), "", PRIMARY_ENTER, &[]),
        row!(CherryPickDialog, Sample("cherry-pick")),
        row!(CommitEditorDialog, Sample("commit-editor"), "", PRIMARY_ENTER, &[]),
        row!(AbortMergeDialog, Command(merge_commands::ABORT)),
        row!(StashDialog, Sample("stash")),
        row!(UnknownHostDialog, Sample("signin-unknown-host")),
        row!(HostKeyChangedDialog, Sample("signin-host-key-changed")),
        row!(PassphraseDialog, Sample("signin-passphrase"), "secret", "enter", &["Unlock key"]),
        row!(SshQuestionDialog, Sample("signin-ssh-question"), "answer", "enter", &["Send answer"]),
        row!(CredentialsDialog, Sample("signin-credentials"), "ada\tsecret", "enter", &["Sign in"]),
        row!(CredentialsDialog, Sample("signin-credentials-only-here"), "ada\tsecret", "enter", &["Sign in"]),
        row!(CredentialsDialog, Sample("signin-credentials-not-saved"), "ada\tsecret", "enter", &["Sign in"]),
        row!(WindowsAccountDialog, Sample("signin-windows-account")),
        row!(CertificateDialog, Sample("signin-certificate")),
        row!(
            RedirectRefusedDialog,
            Show(|view| show(view, || {
                RedirectRefusedDialog::new(RedirectPrompt {
                    from: "git.example.com".into(),
                    to: "https://elsewhere.example.net/orchard.git".into(),
                })
            }))
        ),
    ]
}

/// The dialog types of the app's sources (test modules aside).
fn dialogs_in_the_sources() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("../sgd_workspace/src")];
    folders.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for line in text.lines().map(str::trim) {
                if line == "mod tests {" {
                    break;
                }
                let kind = line
                    .split_once("DialogModel for ")
                    .filter(|_| line.starts_with("impl"))
                    .map(|(_, rest)| rest)
                    .or_else(|| line.strip_prefix("dialog_model!("));
                if let Some(kind) = kind {
                    let kind: String = kind.chars().take_while(|c| c.is_alphanumeric()).collect();
                    // (the macro's own `$ty`)
                    if !kind.is_empty() {
                        found.insert(kind);
                    }
                }
            }
        }
    }
    found
}

fn current(view: &mut ViewHarness) -> Option<AnyDialog> {
    let service = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    service.read_with(&view.cx, |service, _| service.current().cloned())
}

/// The focused control of the dialog: its key and its name. A list's option stands for the list.
fn focused(view: &mut ViewHarness, kind: &str) -> (String, String, BTreeSet<(String, String)>) {
    let tree = A11yTree::of(&mut view.cx);
    let dialog = tree
        .nodes()
        .iter()
        .find(|node| node.is(Role::Dialog) || node.is(Role::AlertDialog))
        .unwrap_or_else(|| panic!("{kind}: no dialog in\n{}", tree.outline()));
    let inside = tree.descendants(dialog);
    let is_control = |node: &A11yNode| CONTROLS.iter().any(|role| node.is(*role));
    // A node is told by its role, its name and which of the same it is: the dump's keys are dealt out anew per frame.
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    let identities: HashMap<&str, String> = inside
        .iter()
        .filter(|node| is_control(node))
        // (an editable combo box is its text field to the keyboard)
        .filter(|node| {
            !(node.is(Role::ComboBox) && tree.descendants(node).iter().any(|child| child.is(Role::TextInput)))
        })
        .map(|node| {
            let n = seen.entry((node.role.clone(), node.name().to_string())).or_default();
            *n += 1;
            (node.key.as_str(), format!("{} {:?} #{n}", node.role, node.name()))
        })
        .collect();
    let controls: BTreeSet<(String, String)> = inside
        .iter()
        .filter(|node| identities.contains_key(node.key.as_str()))
        .map(|node| (identities[node.key.as_str()].clone(), node.name().to_string()))
        .collect();
    let mut node = tree.focused().unwrap_or_else(|| panic!("{kind}: nothing has the focus"));
    if node.is(Role::ListBoxOption) {
        node = inside
            .iter()
            .find(|list| list.is(Role::ListBox) && tree.descendants(list).iter().any(|option| option.key == node.key))
            .copied()
            .unwrap_or(node);
    }
    assert!(
        inside.iter().any(|other| other.key == node.key),
        "{kind}: the focus left the dialog, to {} {:?}\n{}",
        node.role,
        node.name(),
        tree.outline()
    );
    assert!(
        identities.contains_key(node.key.as_str()),
        "{kind}: the focus is on {} {:?}\n{}",
        node.role,
        node.name(),
        tree.outline()
    );
    (identities[node.key.as_str()].clone(), node.name().to_string(), controls)
}

/// The focused control is drawn whole inside the body that shows, or among the buttons under it.
fn assert_shows(view: &mut ViewHarness, kind: &str, name: &str) {
    view.draw();
    let at = view.bounds("dialog:focused").unwrap_or_else(|| panic!("{kind}: {name:?} has no focus mark"));
    let within = |area: Option<gpui::Bounds<gpui::Pixels>>| {
        area.is_some_and(|area| {
            at.top() >= area.top() - px(1.)
                && at.bottom() <= area.bottom() + px(1.)
                && at.left() >= area.left() - px(1.)
                && at.right() <= area.right() + px(1.)
        })
    };
    let (body, buttons) = (view.bounds("dialog:body"), view.bounds("dialog:buttons"));
    assert!(within(body) || within(buttons), "{kind}: {name:?} is out of sight: {at:?} in {body:?} / {buttons:?}");
}

fn open(view: &mut ViewHarness, row: &Row) {
    match row.open {
        Open::Sample(name) => {
            let shell = view.shell.clone();
            assert!(view.cx.update(|_, cx| crate::dialogs::samples::show(name, &shell, cx)), "no sample {name}");
        }
        Open::Command(id) => {
            let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
            let ran = view.cx.update(|window, cx| CommandRegistry::execute(&commands, id, window, cx));
            assert!(ran, "{}: {id} cannot run", row.kind);
        }
        Open::Show(make) => make(view),
    }
    view.settle();
    let dialog = current(view).unwrap_or_else(|| panic!("{}: no dialog opened", row.kind));
    assert!((row.is)(&dialog), "{}: another dialog opened", row.kind);
}

#[sgd_selfcheck_macros::view_test]
fn every_dialog_of_the_app_works_by_keyboard(cx: &mut TestAppContext) {
    let rows = rows();
    let listed: BTreeSet<String> = rows.iter().map(|row| row.kind.to_string()).collect();
    assert_eq!(dialogs_in_the_sources(), listed, "a dialog has no row here, or a row no dialog");

    // A repository with a remote, in a merge that waits for its commit and has a change that aborting would lose: the
    // commands of some dialogs need that.
    let sandbox = Sandbox::new("view_dialog_keyboard");
    let checkout = sandbox.repository("orchard", &[("a.txt", "one\n")]);
    let run = |args: &[&str]| crate::views::minigit::run(&checkout, args);
    run(&["remote", "add", "origin", "https://example.invalid/orchard.git"]);
    run(&["switch", "-c", "side"]);
    sandbox.write(&checkout, "a.txt", "theirs\n");
    sandbox.commit(&checkout, "Theirs");
    run(&["switch", "main"]);
    sandbox.write(&checkout, "a.txt", "ours\n");
    sandbox.commit(&checkout, "Ours");
    assert!(crate::views::minigit::try_run(&checkout, &["merge", "side"]).is_err(), "the merge stops at a conflict");
    sandbox.write(&checkout, "a.txt", "both\n");
    run(&["add", "a.txt"]);
    sandbox.write(&checkout, "a.txt", "changed since\n");
    let mut view = ViewHarness::open(cx, &checkout);
    view.cx.simulate_resize(size(px(1040.), px(608.)));
    view.settle();

    // Where the button is disabled, the key that runs it from the message does nothing.
    open(&mut view, rows.iter().find(|row| row.kind == "SquashDialog").unwrap());
    let dialog = current(&mut view).unwrap();
    let squash = dialog.downcast::<sgd_workspace_dialogs::SquashDialog>().unwrap();
    view.cx.update(|_, cx| squash.update(cx, |squash, cx| squash.set_message("", cx)));
    view.settle();
    view.press(PRIMARY_ENTER);
    view.settle();
    let state = view.cx.update(|_, cx| (dialog.state(cx).outcome(), dialog.state(cx).is_busy()));
    assert_eq!(state, (None, false), "SquashDialog: {PRIMARY_ENTER} ran a disabled button");
    view.press("escape");
    view.settle();

    for row in &rows {
        open(&mut view, row);
        let kind = row.kind;
        let (first, first_name, controls) = focused(&mut view, kind);
        for name in row.disabled {
            assert!(controls.iter().any(|(_, other)| other == name), "{kind}: no control {name:?}: {controls:?}");
        }
        let expected: BTreeSet<&String> =
            controls.iter().filter(|(_, name)| !row.disabled.contains(&name.as_str())).map(|(key, _)| key).collect();
        for key in ["tab", "shift-tab"] {
            let mut reached = vec![first.clone()];
            loop {
                view.press(key);
                let (at, name, _) = focused(&mut view, kind);
                if at == first {
                    break;
                }
                assert!(!reached.contains(&at), "{kind}: {key} comes to {name:?} twice before the round is closed");
                assert!(reached.len() < 80, "{kind}: {key} does not come back to {first_name:?}");
                assert_shows(&mut view, kind, &name);
                reached.push(at);
            }
            let reached: BTreeSet<&String> = reached.iter().collect();
            let missed: Vec<_> =
                controls.iter().filter(|(k, _)| expected.contains(k) && !reached.contains(k)).collect();
            let extra: Vec<_> = controls.iter().filter(|(k, _)| !expected.contains(k) && reached.contains(k)).collect();
            assert!(
                missed.is_empty() && extra.is_empty(),
                "{kind}: {key} misses {missed:?}, reaches disabled {extra:?}"
            );
        }

        let dialog = current(&mut view).unwrap();
        view.press("escape");
        view.settle();
        let outcome = view.cx.update(|_, cx| dialog.state(cx).outcome());
        assert_eq!(outcome, Some(false), "{kind}: Escape does not cancel");
        if current(&mut view).is_some() {
            view.press("escape");
            view.settle();
        }

        open(&mut view, row);
        let dialog = current(&mut view).unwrap();
        let on_cancel = view.cx.update(|_, cx| dialog.state(cx).default_button() == DialogDefault::Cancel);
        if on_cancel {
            let (_, name, _) = focused(&mut view, kind);
            let cancel = view.cx.update(|_, cx| dialog.state(cx).cancel_text.clone()).unwrap();
            assert_eq!(name, cancel.as_ref(), "{kind}: does not start on Cancel");
            view.press("enter");
            view.settle();
            let outcome = view.cx.update(|_, cx| dialog.state(cx).outcome());
            assert_eq!(outcome, Some(false), "{kind}: Enter does not take the safe answer");
        } else {
            for (n, text) in row.fill.split('\t').enumerate() {
                if n > 0 {
                    view.press("tab");
                }
                if !text.is_empty() {
                    view.cx.simulate_input(text);
                    view.cx.run_until_parked();
                }
            }
            view.press(row.accept);
            view.settle();
            let ran = view.cx.update(|_, cx| {
                let state = dialog.state(cx);
                state.outcome() == Some(true) || state.is_busy() || state.has_error()
            });
            assert!(ran, "{kind}: {} does not run the primary action", row.accept);
            view.press("escape");
            view.settle();
        }
        assert!(!current(&mut view).is_some_and(|dialog| (row.is)(&dialog)), "{kind}: the dialog stays");
        // (the one it was opened over)
        if current(&mut view).is_some() {
            view.press("escape");
            view.settle();
            assert!(current(&mut view).is_none(), "{kind}: a dialog stays open");
        }
    }
}
