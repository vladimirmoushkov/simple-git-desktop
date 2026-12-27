//! Which body a dialog gets. C#: the `DataTemplate`s of `DialogHost.axaml` and `DialogViews.Register`. A dialog the
//! table does not know has no body (the host still draws its title, status and buttons).

use gpui::{AppContext as _, Context};
use sgd_workspace::dialogs::{AnyDialog, ConfirmationDialog, MessageDialog};
use sgd_workspace::header::{
    CloneDialog, DeleteWorktreeDialog, FolderPathDialog, LockWorktreeDialog, MoveWorktreeDialog, NewBranchDialog,
    NewWorktreeDialog, PublishDialog, RemoveLeftDialog, RewriteRemoteDialog, SavePathDialog, SwitchWithChangesDialog,
};
use sgd_workspace::settings::{
    GitHubAccountsDialog, IdentitiesDialog, IdentityFormDialog, RepositorySettingsDialog, SettingsDialog,
};
use sgd_workspace::signin::{
    CertificateDialog, CredentialsDialog, HostKeyChangedDialog, PassphraseDialog, RedirectRefusedDialog,
    SshQuestionDialog, UnknownHostDialog, WindowsAccountDialog,
};
use sgd_workspace::workflow::{
    AbortMergeDialog, AddSubmoduleDialog, CherryPickDialog, CommitEditorDialog, SquashDialog, StashDialog,
    UndoCommitDialog,
};

use super::abort_merge_view::AbortMergeView;
use super::cherry_pick_view::CherryPickView;
use super::commit_editor_view::CommitEditorView;
use super::form_view::form_body;
use super::github_accounts_view::GitHubAccountsView;
use super::host::{DialogBody, DialogHost};
use super::identities_view::IdentitiesView;
use super::repository_settings_view::RepositorySettingsView;
use super::settings_view::SettingsView;
use super::signin_views::{self, CredentialsView, PassphraseView, SshQuestionView};
use super::squash_view::SquashView;
use super::standard_views::{FnBody, confirmation, message_body, undo_commit};
use crate::palette::Palette;

/// Builds the view of `dialog`'s body (`None` when the dialog type has no view yet).
pub fn build_body(dialog: &AnyDialog, scroll: &gpui::ScrollHandle, cx: &mut Context<DialogHost>) -> Option<DialogBody> {
    macro_rules! forms {
        ($($ty:ty),* $(,)?) => {$(
            if let Some(model) = dialog.downcast::<$ty>() {
                return Some(form_body(model, cx));
            }
        )*};
    }
    forms!(
        AddSubmoduleDialog,
        CloneDialog,
        FolderPathDialog,
        SavePathDialog,
        NewWorktreeDialog,
        MoveWorktreeDialog,
        LockWorktreeDialog,
        RemoveLeftDialog,
        NewBranchDialog,
        PublishDialog,
        RewriteRemoteDialog,
        StashDialog,
        IdentityFormDialog,
    );
    macro_rules! confirmations {
        ($($ty:ty),* $(,)?) => {$(
            if let Some(model) = dialog.downcast::<$ty>() {
                // (read as it is drawn: a question can fill in what it says while it is open)
                let reader = model.clone();
                let view = cx.new(|cx| {
                    FnBody::new(
                        &model,
                        move |_, cx| {
                            let model = reader.read(cx);
                            confirmation(model.message.clone(), model.target.clone(), None, None, Palette::get(cx))
                        },
                        cx,
                    )
                });
                return Some(DialogBody::plain(view));
            }
        )*};
    }
    confirmations!(DeleteWorktreeDialog, SwitchWithChangesDialog);
    if let Some(model) = dialog.downcast::<ConfirmationDialog>() {
        let reader = model.clone();
        let view = cx.new(|cx| {
            FnBody::new(
                &model,
                move |_, cx| {
                    let model = reader.read(cx);
                    let (message, target, also) = (model.message.clone(), model.target.clone(), model.also.clone());
                    let also_whole = model.also_whole.clone();
                    confirmation(message, target, also, also_whole, Palette::get(cx))
                },
                cx,
            )
        });
        return Some(DialogBody::plain(view));
    }
    if let Some(model) = dialog.downcast::<AbortMergeDialog>() {
        let view = cx.new(|cx| AbortMergeView::new(model, cx));
        return Some(DialogBody::plain(view));
    }
    if let Some(model) = dialog.downcast::<MessageDialog>() {
        let reader = model.clone();
        let view = cx.new(|cx| {
            let copy = cx.focus_handle().tab_stop(true);
            let toggle = cx.focus_handle().tab_stop(true);
            FnBody::new(&model, move |window, cx| message_body(&reader, &copy, &toggle, window, cx), cx)
        });
        return Some(DialogBody::plain(view));
    }
    if let Some(model) = dialog.downcast::<UndoCommitDialog>() {
        let reader = model.clone();
        let view = cx.new(|cx| FnBody::new(&model, move |_, cx| undo_commit(reader.read(cx), Palette::get(cx)), cx));
        return Some(DialogBody::plain(view));
    }
    if let Some(model) = dialog.downcast::<CommitEditorDialog>() {
        let view = cx.new(|cx| CommitEditorView::new(model, cx));
        return Some(DialogBody::new(view, |view: &CommitEditorView, cx| view.first_focus(cx)));
    }
    if let Some(model) = dialog.downcast::<SquashDialog>() {
        let view = cx.new(|cx| SquashView::new(model, cx));
        return Some(DialogBody::new(view, |view: &SquashView, cx| view.first_focus(cx)));
    }
    if let Some(model) = dialog.downcast::<CherryPickDialog>() {
        let view = cx.new(|cx| CherryPickView::new(model, cx));
        // No field to fill in: it starts on its primary button.
        return Some(DialogBody::new(view, |_: &CherryPickView, _| None));
    }
    if let Some(model) = dialog.downcast::<SettingsDialog>() {
        let view = cx.new(|cx| SettingsView::new(model, scroll, cx));
        return Some(DialogBody::new(view, |view: &SettingsView, cx| view.first_focus(cx)));
    }
    if let Some(model) = dialog.downcast::<RepositorySettingsDialog>() {
        let view = cx.new(|cx| RepositorySettingsView::new(model, cx));
        return Some(DialogBody::new(view, |view: &RepositorySettingsView, cx| view.first_focus(cx)));
    }
    if let Some(model) = dialog.downcast::<IdentitiesDialog>() {
        let view = cx.new(|cx| IdentitiesView::new(model, cx));
        return Some(DialogBody::new(view, |view: &IdentitiesView, _| view.first_focus()));
    }
    if let Some(model) = dialog.downcast::<GitHubAccountsDialog>() {
        let view = cx.new(|cx| GitHubAccountsView::new(model, cx));
        return Some(DialogBody::new(view, |view: &GitHubAccountsView, _| view.first_focus()));
    }
    macro_rules! static_bodies {
        ($($ty:ty => |$dialog:ident, $stops:ident, $window:ident, $cx:ident| $draw:expr),* $(,)?) => {$(
            if let Some(model) = dialog.downcast::<$ty>() {
                let reader = model.clone();
                let view = cx.new(|cx| {
                    let $stops: signin_views::CopyStops = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
                    FnBody::new(
                        &model,
                        move |$window, $cx| {
                            let $dialog = reader.read($cx);
                            $draw
                        },
                        cx,
                    )
                });
                return Some(DialogBody::plain(view));
            }
        )*};
    }
    static_bodies!(
        UnknownHostDialog => |dialog, stops, window, cx| signin_views::unknown_host(dialog, &stops, window, cx),
        HostKeyChangedDialog => |dialog, stops, window, cx| signin_views::host_key_changed(dialog, &stops, window, cx),
        WindowsAccountDialog => |dialog, _stops, _window, cx| signin_views::windows_account(dialog, cx),
        CertificateDialog => |dialog, stops, window, cx| signin_views::certificate(dialog, &stops, window, cx),
        RedirectRefusedDialog => |dialog, stops, window, cx| signin_views::redirect_refused(dialog, &stops, window, cx),
    );
    if let Some(model) = dialog.downcast::<PassphraseDialog>() {
        let view = cx.new(|cx| PassphraseView::new(model, cx));
        return Some(DialogBody::new(view, |view: &PassphraseView, cx| view.first_focus(cx)));
    }
    if let Some(model) = dialog.downcast::<SshQuestionDialog>() {
        let view = cx.new(|cx| SshQuestionView::new(model, cx));
        return Some(DialogBody::new(view, |view: &SshQuestionView, cx| view.first_focus(cx)));
    }
    if let Some(model) = dialog.downcast::<CredentialsDialog>() {
        let view = cx.new(|cx| CredentialsView::new(model, cx));
        return Some(DialogBody::new(view, |view: &CredentialsView, cx| view.first_focus(cx)));
    }
    None
}
