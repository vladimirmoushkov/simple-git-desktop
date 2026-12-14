//! Port of `SettingsDialogTests` (tests/SimpleGit.Workspace.Tests/SettingsDialogTests.cs), the Settings-group tests of
//! `DiagnosticsTests`, and the two Repository settings tests of `SpeedUpGitTests`. GPUI's test executor plays the C#
//! `WaitFor` loops (`run_until_parked`); a `TestHost` plays `TestShell`.
//!
//! The cases that need the shell (`SettingsFeature`: the commands, the open-once rule, the editor launch, the Copy
//! diagnostics command) are in `tests/settings_shell.rs`; `Nested_dialogs_*` is covered by `dialogs/tests.rs`.

use futures::FutureExt as _;
use gpui::{AppContext as _, Entity, TestAppContext};
use sgd_core::GitSpeedUpState;

use super::settings_host::{SpeedUpRead, ready_shared};
use super::test_host::TestHost;
use super::*;
use crate::dialogs::{AnyDialog, ConfirmationDialog, DialogActions as _, DialogDefault, DialogModel};
use crate::platform::{DetectedTool, OsFamily, OsInfo, ThemePreference, ToolCatalog};

pub(super) fn work() -> GitIdentity {
    GitIdentity::new("Alex Morgan", "alex@work.example")
}

pub(super) fn home() -> GitIdentity {
    GitIdentity::new("Alex", "alex@home.example")
}

pub(super) fn current_is<D: DialogModel>(host: &TestHost, cx: &mut TestAppContext) -> Option<Entity<D>> {
    host.host.dialogs.read_with(cx, |dialogs, _| dialogs.current().and_then(AnyDialog::downcast::<D>))
}

pub(super) fn is_closed<D: DialogModel>(dialog: &Entity<D>, cx: &TestAppContext) -> bool {
    dialog.read_with(cx, |dialog, _| dialog.dialog().is_closed())
}

pub(super) fn error_of<D: DialogModel>(dialog: &Entity<D>, cx: &TestAppContext) -> Option<String> {
    dialog.read_with(cx, |dialog, _| dialog.dialog().error.as_ref().map(ToString::to_string))
}

fn open_settings(host: &TestHost, cx: &mut TestAppContext) -> (Entity<SettingsDialog>, crate::dialogs::Completion) {
    let settings_host = host.host.clone();
    let dialog = cx.new(|cx| SettingsDialog::new(settings_host, cx));
    let shown = host.show(&dialog, cx);
    (dialog, shown)
}

pub(super) fn no_tools(host: &TestHost) {
    host.host.set_tools(ready_shared(ToolCatalog::default()));
}

#[gpui::test]
async fn settings_opens_at_once_while_discovery_is_still_running(cx: &mut TestAppContext) {
    let host = TestHost::with(|settings| settings.git_path = Some(r"C:\Git\cmd\git.exe".into()), false, cx);
    let (send, receive) = futures::channel::oneshot::channel::<ToolCatalog>();
    host.host.set_tools(async move { receive.await.unwrap_or_default() }.boxed_local().shared());

    let (dialog, shown) = open_settings(&host, cx);
    cx.run_until_parked();
    assert!(current_is::<SettingsDialog>(&host, cx).is_some());
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.is_discovering());
        assert_eq!(dialog.git_path(), r"C:\Git\cmd\git.exe"); // saved values are there at once
        assert_eq!(dialog.git_hint(), Some("Looking for Git installations…"));
    });

    send.send(ToolCatalog {
        git: vec![r"C:\Program Files\Git\cmd\git.exe".into(), r"D:\git\git.exe".into()],
        editors: vec![DetectedTool { name: "Visual Studio Code".into(), path: r"C:\Code\Code.exe".into() }],
    })
    .unwrap();
    cx.run_until_parked();
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.git_candidates().len(), 3);
        assert!(dialog.git_candidates().iter().any(|path| path == r"C:\Git\cmd\git.exe")); // the saved path stays selectable
        assert!(dialog.git_hint().unwrap().starts_with("2 Git installations found"));
        assert_eq!(dialog.editor_candidates(), [r"C:\Code\Code.exe"]);
    });
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
}

#[gpui::test]
async fn theme_applies_live_and_cancel_restores_it(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    no_tools(&host);
    let (dialog, shown) = open_settings(&host, cx);
    dialog.update(cx, |dialog, cx| dialog.set_theme(ThemePreference::Dark, cx));
    assert_eq!(host.theme(cx), ThemePreference::Dark);
    dialog.update(cx, |dialog, cx| dialog.set_theme(ThemePreference::Light, cx));
    assert_eq!(host.theme(cx), ThemePreference::Light);
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
    assert_eq!(host.theme(cx), ThemePreference::System);
    assert_eq!(host.current_settings(cx).theme, ThemePreference::System);
}

#[gpui::test]
async fn save_stores_theme_editor_and_default_identity(cx: &mut TestAppContext) {
    let host = TestHost::with(
        |settings| {
            settings.author_profiles.extend([work(), home()]);
        },
        false,
        cx,
    );
    no_tools(&host);
    let editor = host.root.join(if cfg!(windows) { "editor.exe" } else { "editor" });
    std::fs::write(&editor, "").unwrap();
    let editor = editor.to_string_lossy().into_owned();
    let (dialog, shown) = open_settings(&host, cx);
    // Discovery rebuilds the identity list when the Git global identity read completes.
    cx.run_until_parked();
    assert!(!dialog.read_with(cx, |dialog, _| dialog.is_discovering()));
    dialog.update(cx, |dialog, cx| {
        dialog.set_theme(ThemePreference::Dark, cx);
        dialog.set_editor_path(&editor, cx);
        let choice = dialog.identity_choices().iter().find(|choice| choice.identity() == Some(&home())).cloned();
        dialog.set_default_identity(choice.expect("the profile is listed"), cx);
    });
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    assert!(is_closed(&dialog, cx));
    let stored = host.current_settings(cx);
    assert_eq!(stored.theme, ThemePreference::Dark);
    assert_eq!(host.theme(cx), ThemePreference::Dark);
    assert_eq!(stored.editor_path.as_deref(), Some(editor.as_str()));
    assert_eq!(CommitIdentities::default_identity(&stored), Some(home()));
    assert_eq!(host.notice(cx).as_deref(), Some("Settings saved"));
    assert!(host.shell.used_git.borrow().is_empty()); // the Git path did not change
}

#[gpui::test]
async fn a_changed_git_path_is_handed_to_the_shell(cx: &mut TestAppContext) {
    // Not in the C# tests (they could not tell): `UseGit` is called exactly when the path changed.
    let host = TestHost::new(cx);
    no_tools(&host);
    let Ok(git) = sgd_core::Git::find() else { return };
    let executable = git.executable().expect("a command Git").to_string_lossy().into_owned();
    let (dialog, shown) = open_settings(&host, cx);
    cx.run_until_parked();
    dialog.update(cx, |dialog, cx| dialog.set_git_path(&executable, cx));
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    assert_eq!(*host.shell.used_git.borrow(), [Some(executable.clone())]);
    assert_eq!(host.current_settings(cx).git_path.as_deref(), Some(executable.as_str()));
}

#[gpui::test]
async fn missing_executables_are_rejected_with_r32_message(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    no_tools(&host);
    let (dialog, shown) = open_settings(&host, cx);
    let missing = host.root.join("missing").join("git.exe").to_string_lossy().into_owned();
    dialog.update(cx, |dialog, cx| {
        dialog.set_git_path(&missing, cx);
        dialog.set_editor_path("relative.exe", cx);
    });
    cx.update(|cx| dialog.accept(cx));
    cx.run_until_parked();
    assert!(!is_closed(&dialog, cx));
    assert_eq!(error_of(&dialog, cx).as_deref(), Some("Choose existing Git and editor executables."));
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.git_error().unwrap().ends_with("does not exist."));
        assert!(dialog.editor_error().unwrap().starts_with("Enter the full path"));
    });
    assert!(!cx.update(|cx| dialog.read(cx).can_accept(cx)));
    dialog.update(cx, |dialog, cx| {
        dialog.set_editor_path("", cx);
        dialog.set_git_path("", cx);
    });
    assert!(cx.update(|cx| dialog.read(cx).can_accept(cx)));
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
}

#[gpui::test]
async fn identity_edits_inside_settings_are_kept_until_settings_is_saved(cx: &mut TestAppContext) {
    // Inconsistency 15: R32 saved identity edits even when the outer dialog was cancelled.
    let host = TestHost::with(
        |settings| {
            settings.author_profiles.push(work());
            CommitIdentities::set_default(settings, Some(&work()));
        },
        false,
        cx,
    );
    no_tools(&host);
    let (settings, shown) = open_settings(&host, cx);
    cx.run_until_parked(); // discovery rebuilds the identity list

    let editing = cx.update(|cx| SettingsDialog::edit_identities(&settings, cx));
    cx.run_until_parked();
    let identities = current_is::<IdentitiesDialog>(&host, cx).expect("the identities dialog is shown");
    // Shown over Settings, not queued behind it.
    assert_eq!(host.host.dialogs.read_with(cx, |dialogs, _| dialogs.covered().count()), 1);
    assert_eq!(identities.read_with(cx, |dialog, _| dialog.dialog().primary_text.to_string()), "Done");
    identities.update(cx, |dialog, _| dialog.editor.replace(0, &home()).unwrap());
    cx.update(|cx| identities.accept(cx));
    editing.await;
    assert!(current_is::<SettingsDialog>(&host, cx).is_some()); // Settings comes back
    settings.read_with(cx, |dialog, _| {
        assert!(dialog.has_identity_edits());
        // The edited default is remapped in the draft.
        assert_eq!(dialog.default_identity().identity(), Some(&home()));
    });
    assert_eq!(host.current_settings(cx).author_profiles, [work()]); // nothing written yet

    cx.update(|cx| settings.cancel(cx));
    assert!(!shown.await);
    assert_eq!(host.current_settings(cx).author_profiles, [work()]);
    assert_eq!(CommitIdentities::default_identity(&host.current_settings(cx)), Some(work()));
    assert!(!host.host.dialogs.read_with(cx, |dialogs, _| dialogs.is_open()));

    // Same edit, then Save.
    let (settings, shown) = open_settings(&host, cx);
    cx.run_until_parked();
    let editing = cx.update(|cx| SettingsDialog::edit_identities(&settings, cx));
    cx.run_until_parked();
    let identities = current_is::<IdentitiesDialog>(&host, cx).unwrap();
    identities.update(cx, |dialog, _| dialog.editor.replace(0, &home()).unwrap());
    cx.update(|cx| identities.accept(cx));
    editing.await;
    cx.update(|cx| settings.accept(cx));
    assert!(shown.await);
    let stored = host.current_settings(cx);
    assert_eq!(stored.author_profiles, [home()]);
    assert_eq!(CommitIdentities::default_identity(&stored), Some(home()));
}

#[gpui::test]
async fn the_identities_command_is_its_own_save_and_cancel_unit(cx: &mut TestAppContext) {
    let host = TestHost::with(|settings| settings.author_profiles.push(work()), false, cx);
    let open = |host: &TestHost, cx: &mut TestAppContext| {
        let profiles = host.current_settings(cx).author_profiles;
        let settings_host = host.host.clone();
        let dialog = cx.new(|_| IdentitiesDialog::new(settings_host, IdentityEditor::new(&profiles, &[]), false));
        let shown = host.show(&dialog, cx);
        (dialog, shown)
    };
    let (dialog, shown) = open(&host, cx);
    assert_eq!(dialog.read_with(cx, |dialog, _| dialog.dialog().primary_text.to_string()), "Save");
    dialog.update(cx, |dialog, _| dialog.editor.add(&home()).unwrap());
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
    assert_eq!(host.current_settings(cx).author_profiles, [work()]);

    let (dialog, shown) = open(&host, cx);
    dialog.update(cx, |dialog, _| dialog.editor.add(&home()).unwrap());
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    assert_eq!(host.current_settings(cx).author_profiles, [work(), home()]);
    assert_eq!(host.notice(cx).as_deref(), Some("Commit identities saved"));
}

#[gpui::test]
async fn removing_an_identity_asks_naming_it_and_defaults_to_keep(cx: &mut TestAppContext) {
    let host = TestHost::with(|settings| settings.author_profiles.extend([work(), home()]), false, cx);
    let profiles = host.current_settings(cx).author_profiles;
    let settings_host = host.host.clone();
    let dialog = cx.new(|_| IdentitiesDialog::new(settings_host, IdentityEditor::new(&profiles, &[]), false));
    let shown = host.show(&dialog, cx);

    let removing = cx.update(|cx| IdentitiesDialog::remove(&dialog, Some(1), cx));
    cx.run_until_parked();
    let confirm = current_is::<ConfirmationDialog>(&host, cx).expect("a confirmation is shown");
    confirm.read_with(cx, |confirm, _| {
        assert_eq!(confirm.target.as_ref().map(ToString::to_string).as_deref(), Some("Alex <alex@home.example>"));
        assert_eq!(confirm.dialog().default_button(), DialogDefault::Cancel); // destructive: Enter keeps it
    });
    cx.update(|cx| confirm.activate_default(cx));
    removing.await;
    assert_eq!(dialog.read_with(cx, |dialog, _| dialog.editor.entries().len()), 2);
    assert!(current_is::<IdentitiesDialog>(&host, cx).is_some());

    let removing = cx.update(|cx| IdentitiesDialog::remove(&dialog, Some(1), cx));
    cx.run_until_parked();
    let confirm = current_is::<ConfirmationDialog>(&host, cx).unwrap();
    cx.update(|cx| confirm.accept(cx));
    removing.await;
    assert_eq!(dialog.read_with(cx, |dialog, _| dialog.editor.entries().len()), 1);

    // Adding a duplicate through the form is refused with R32's message.
    let adding = cx.update(|cx| IdentitiesDialog::add(&dialog, cx));
    cx.run_until_parked();
    let form = current_is::<IdentityFormDialog>(&host, cx).expect("the form is shown");
    form.update(cx, |form, cx| form.set(&work().name, &work().email, cx));
    cx.update(|cx| form.accept(cx));
    cx.run_until_parked();
    assert_eq!(error_of(&form, cx).as_deref(), Some("This identity already exists."));
    cx.update(|cx| form.cancel(cx));
    adding.await;
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
}

#[gpui::test]
async fn repository_settings_save_alias_and_app_default_without_git(cx: &mut TestAppContext) {
    let common = host_common("simplegit-missing-repo");
    let main = std::path::Path::new(&common).parent().unwrap().to_string_lossy().into_owned();
    let entry = RecentRepository::new(common.clone(), main.clone(), main, None);
    let host = TestHost::with(
        {
            let entry = entry.clone();
            move |settings| {
                settings.recent.push(entry);
                CommitIdentities::set_default(settings, Some(&work()));
            }
        },
        false,
        cx,
    );
    let settings_host = host.host.clone();
    let dialog = cx.new(|cx| RepositorySettingsDialog::new(settings_host, entry, None, cx));
    let shown = host.show(&dialog, cx);
    cx.run_until_parked();
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.dialog().title.to_string()),
        "Repository settings · simplegit-missing-repo"
    );

    // No Git here: the remote section reports it, alias and identity still save.
    dialog.read_with(cx, |dialog, _| {
        assert!(!dialog.is_working());
        assert!(dialog.status_is_error());
        assert_eq!(dialog.identity_choices()[1].caption, "App default · Alex Morgan <alex@work.example>");
    });
    dialog.update(cx, |dialog, cx| {
        dialog.set_alias(" Orchard ", cx);
        let choice = dialog.identity_choices()[1].clone();
        dialog.set_identity(choice, cx);
    });
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    let stored = host.current_settings(cx);
    assert_eq!(stored.recent.len(), 1);
    assert_eq!(stored.recent[0].alias.as_deref(), Some("Orchard"));
    assert_eq!(CommitIdentities::choice_for(&stored, &common), RepositoryIdentityChoice::AppDefault);
    assert!(stored.author_by_repository.is_empty());
    assert_eq!(host.shell.saved_repositories.borrow().len(), 1);
    assert_eq!(host.notice(cx).as_deref(), Some("Repository settings saved"));
}

fn host_common(name: &str) -> String {
    std::env::temp_dir().join(name).join(".git").to_string_lossy().into_owned()
}

// ---------------------------------------------------------------------- DiagnosticsTests (Settings group)

#[gpui::test]
async fn settings_has_check_for_updates_on_by_default_and_save_keeps_the_choice(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    no_tools(&host);
    let (dialog, shown) = open_settings(&host, cx);
    dialog.read_with(cx, |dialog, cx| {
        assert!(dialog.show_check_for_updates(cx));
        assert!(dialog.check_for_updates());
        assert_eq!(
            (dialog.check_for_updates_label(), dialog.check_for_updates_hint()),
            ("Check for updates", UpdateCheck::SETTING_HINT)
        );
        assert!(dialog.check_for_updates_hint().contains("api.github.com"));
        assert!(dialog.about_text().starts_with("Simple Git Desktop "));
        assert!(!dialog.edition_text().is_empty());
    });
    dialog.update(cx, |dialog, cx| dialog.set_check_for_updates(false, cx));
    assert!(host.current_settings(cx).check_for_updates); // only Save stores it
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    assert!(!host.current_settings(cx).check_for_updates);
}

/// The legal notices (GPL-3.0 section 5(d)) are in the About group of every edition, and say the same as the C# app's.
#[gpui::test]
async fn the_about_group_carries_the_legal_notices_in_every_edition(cx: &mut TestAppContext) {
    for packaged in [false, true] {
        let host = TestHost::with(|_| {}, packaged, cx);
        no_tools(&host);
        let (dialog, _shown) = open_settings(&host, cx);
        dialog.read_with(cx, |dialog, _| {
            let lines: Vec<&str> = dialog.licence_text().split('\n').collect();
            assert_eq!(
                lines,
                [SettingsDialog::COPYRIGHT_TEXT, SettingsDialog::LICENSE_TEXT, SettingsDialog::LICENSE_WHERE_TEXT]
            );
            assert_eq!(lines[0], "Copyright \u{a9} 2026 Vladimir Moushkov");
            assert!(lines[1].contains("GNU General Public License, version 3 or later"));
            assert!(lines[1].contains("no warranty"));
            assert!(lines[2].contains("licenses folder"));
            assert!(lines[2].contains(&format!("github.com/{}", crate::settings::UpdateCheck::PROJECT_SLUG)));
            assert!(dialog.about_text().starts_with("Simple Git Desktop "));
        });
        cx.update(|cx| dialog.cancel(cx));
        cx.run_until_parked();
    }
}

#[gpui::test]
async fn the_store_edition_has_no_update_setting_and_save_leaves_it_alone(cx: &mut TestAppContext) {
    let host = TestHost::with(|_| {}, true, cx);
    no_tools(&host);
    let (dialog, shown) = open_settings(&host, cx);
    assert!(!dialog.read_with(cx, |dialog, cx| dialog.show_check_for_updates(cx)));
    assert_eq!(
        DiagnosticsReport::edition(OsFamily::Windows, true, Some("SimpleGitDesktop")),
        "Microsoft Store package"
    );
    dialog.update(cx, |dialog, cx| dialog.set_check_for_updates(false, cx));
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    assert!(host.current_settings(cx).check_for_updates);
}

#[gpui::test]
async fn copy_diagnostics_says_so_in_settings(cx: &mut TestAppContext) {
    let host = TestHost::new(cx);
    no_tools(&host);
    let (dialog, shown) = open_settings(&host, cx);
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.diagnostics_hint().to_string()),
        SettingsDialog::DIAGNOSTICS_ABOUT
    );
    // The shell's command copies the text, then tells the open dialog.
    cx.update(|cx| host.host.diagnostics_copied(cx));
    assert_eq!(
        dialog.read_with(cx, |dialog, _| dialog.diagnostics_hint().to_string()),
        SettingsDialog::DIAGNOSTICS_COPIED_TEXT
    );
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
}

// ---------------------------------------------------------------------- SpeedUpGitTests (Repository settings)

/// A read that answers as told and records nothing else (C#: `FakeSpeedUpGit.ReadAsync`).
struct FakeRead(std::sync::Mutex<Result<GitSpeedUpState, String>>);

impl SpeedUpRead for FakeRead {
    fn read(
        &self,
        _git: &sgd_core::Git,
        _location: &sgd_core::RepositoryLocation,
        _cancel: &sgd_core::Cancel,
    ) -> anyhow::Result<GitSpeedUpState> {
        self.0
            .lock()
            .unwrap()
            .clone()
            .map_err(|message| anyhow::Error::new(sgd_core::GitError { message, exit_code: -1 }))
    }
}

fn off() -> GitSpeedUpState {
    GitSpeedUpState {
        file_monitor_supported: true,
        file_monitor_unavailable: None,
        file_monitor_on: false,
        custom_file_monitor: false,
        untracked_cache_on: false,
    }
}

pub(super) fn entry_for(location: &sgd_core::RepositoryLocation, directory: &std::path::Path) -> RecentRepository {
    let main = directory.to_string_lossy().into_owned();
    RecentRepository::new(location.common_directory.to_string_lossy().into_owned(), main.clone(), main, None)
}

#[gpui::test]
async fn repository_settings_show_the_state_read_behind_and_apply_a_change_after_save(cx: &mut TestAppContext) {
    let mut host = TestHost::new(cx);
    let Some((_, location, directory)) = host.open_checkout("tended") else { return };
    let read = std::sync::Arc::new(FakeRead(std::sync::Mutex::new(Ok(off()))));
    host.host.speed_up_read = read.clone();
    let entry = entry_for(&location, &directory);
    let open = |host: &TestHost, cx: &mut TestAppContext| {
        let settings_host = host.host.clone();
        let entry = entry.clone();
        let dialog = cx.new(|cx| RepositorySettingsDialog::new(settings_host, entry, None, cx));
        let shown = host.show(&dialog, cx);
        cx.run_until_parked();
        (dialog, shown)
    };

    let (dialog, shown) = open(&host, cx);
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.speed_up_label(), "Speed up Git");
        assert!(dialog.can_change_speed_up(), "{}", dialog.speed_up_hint());
        assert!(!dialog.speed_up());
        assert_eq!(dialog.speed_up_hint(), speed_up_hint(OsInfo::current()));
    });
    dialog.update(cx, |dialog, cx| dialog.set_speed_up(true, cx));
    assert!(!dialog.read_with(cx, |dialog, _| dialog.is_working()));
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    cx.run_until_parked();
    assert_eq!(host.notice(cx).as_deref(), Some("Repository settings saved"));
    assert_eq!(*host.shell.speed_ups.borrow(), [(true, "tended".to_string())]);

    // Shown as on next time; unticking turns them off.
    *read.0.lock().unwrap() = Ok(GitSpeedUpState { file_monitor_on: true, untracked_cache_on: true, ..off() });
    let (dialog, shown) = open(&host, cx);
    assert!(dialog.read_with(cx, |dialog, _| dialog.can_change_speed_up() && dialog.speed_up()));
    dialog.update(cx, |dialog, cx| dialog.set_speed_up(false, cx));
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    cx.run_until_parked();
    assert_eq!(*host.shell.speed_ups.borrow(), [(true, "tended".to_string()), (false, "tended".to_string())]);

    // Unchanged: Save writes nothing.
    let (dialog, shown) = open(&host, cx);
    assert!(dialog.read_with(cx, |dialog, _| dialog.can_change_speed_up()));
    cx.update(|cx| dialog.accept(cx));
    assert!(shown.await);
    cx.run_until_parked();
    assert_eq!(host.shell.speed_ups.borrow().len(), 2);
}

#[gpui::test]
async fn repository_settings_explain_why_part_of_the_speed_up_cannot_run_or_could_not_be_read(cx: &mut TestAppContext) {
    let mut host = TestHost::new(cx);
    let Some((_, location, directory)) = host.open_checkout("remote-drive") else { return };
    let network = GitSpeedUpState {
        file_monitor_supported: false,
        file_monitor_unavailable: Some("Git's file monitor does not run on a network drive.".into()),
        file_monitor_on: false,
        custom_file_monitor: false,
        untracked_cache_on: true,
    };
    let read = std::sync::Arc::new(FakeRead(std::sync::Mutex::new(Ok(network))));
    host.host.speed_up_read = read.clone();
    let entry = entry_for(&location, &directory);

    let settings_host = host.host.clone();
    let first = entry.clone();
    let dialog = cx.new(|cx| RepositorySettingsDialog::new(settings_host, first, None, cx));
    let shown = host.show(&dialog, cx);
    cx.run_until_parked();
    dialog.read_with(cx, |dialog, _| {
        assert!(dialog.can_change_speed_up());
        // The untracked cache alone counts as on where no file monitor can run.
        assert!(dialog.speed_up());
        if OsInfo::current() != OsFamily::Linux {
            assert_eq!(
                dialog.speed_up_hint(),
                "Git's file monitor does not run on a network drive. The untracked-files cache still speeds up Git here."
            );
        }
    });
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);

    *read.0.lock().unwrap() = Err("A bare repository has no working files to speed up.".into());
    let settings_host = host.host.clone();
    let dialog = cx.new(|cx| RepositorySettingsDialog::new(settings_host, entry, None, cx));
    let shown = host.show(&dialog, cx);
    cx.run_until_parked();
    dialog.read_with(cx, |dialog, _| {
        assert_eq!(dialog.speed_up_hint(), "A bare repository has no working files to speed up.");
        assert!(!dialog.can_change_speed_up());
    });
    cx.update(|cx| dialog.cancel(cx));
    assert!(!shown.await);
}
