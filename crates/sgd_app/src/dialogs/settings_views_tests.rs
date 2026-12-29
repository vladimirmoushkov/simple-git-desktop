//! The settings dialogs' views over a real shell with throwaway settings and fake platform parts: they open in the
//! frame of their command, take the keyboard, and edit the model the way the C# views do.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use sgd_workspace::commands::{CommandRegistry, settings_commands};
use sgd_workspace::dialogs::{AnyDialog, DialogModel as _, DialogService};
use sgd_workspace::platform::fake_probe::FakeProbe;
use sgd_workspace::platform::{OsFamily, OsInfo, ThemePreference, ToolDiscovery};
use sgd_workspace::settings::{
    IdentitiesDialog, IdentityFormDialog, ReleaseVersion, SettingsDialog, SettingsLocation, SettingsStore,
};
use sgd_workspace::shell::{SettingsOptions, ShellOptions, ShellViewModel};
use sgd_workspace::threading::ManualClock;

use super::host::DialogHost;
use crate::palette::Palette;

struct Fixture {
    shell: Entity<ShellViewModel>,
    host: Entity<DialogHost>,
    cx: &'static mut VisualTestContext,
    folder: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// `profiles`: how many identity profiles the saved settings start with.
fn fixture(cx: &mut TestAppContext, profiles: usize) -> Fixture {
    fixture_with(cx, profiles, "")
}

/// `extra`: more JSON members for the saved settings, each starting with a comma.
fn fixture_with(cx: &mut TestAppContext, profiles: usize, extra: &str) -> Fixture {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let folder = std::env::temp_dir().join(format!(
        "simplegit-dialog-views-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&folder).unwrap();
    let profiles: Vec<String> = (0..profiles)
        .map(|index| format!(r#"{{"Name":"Person {index}","Email":"person{index}@example.com"}}"#))
        .collect();
    std::fs::write(
        folder.join("settings.json"),
        format!(r#"{{"AuthorProfiles":[{}],"CheckForUpdates":false{extra}}}"#, profiles.join(",")),
    )
    .unwrap();
    let mut settings = SettingsStore::new(SettingsLocation::new(folder.join("settings.json")));
    settings.load();
    cx.update(|cx| {
        cx.set_global(Palette::light());
        crate::text_input::bind_keys(cx);
        crate::controls::bind_keys(cx);
        crate::dialogs::bind_keys(cx);
    });
    // (the private configuration first: the engine takes libgit2's search paths once, from the first environment it sees)
    let _ = crate::views::minigit::root();
    let shell = cx.update(|cx| {
        let services = crate::platform::create_platform_services(ThemePreference::System, cx);
        cx.new(|cx| {
            let mut shell = ShellViewModel::new(
                ShellOptions {
                    git: sgd_core::Git::native(Vec::new()),
                    watcher: None,
                    settings,
                    comparisons: None,
                    os: OsInfo::current(),
                    clock: ManualClock::new(),
                },
                cx,
            );
            shell.attach_settings(
                SettingsOptions {
                    platform: services,
                    discovery: Arc::new(ToolDiscovery::new(Arc::new(FakeProbe::new(OsFamily::Windows)))),
                    running: ReleaseVersion::parse("0.34.3"),
                    packaged: false,
                },
                cx,
            );
            shell
        })
    });
    let service = shell.read_with(cx, |shell, _| shell.dialogs().clone());
    let commands = shell.read_with(cx, |shell, _| shell.commands().clone());
    cx.update(|cx| cx.set_global(super::DialogCommands(commands)));
    let (host, visual) = cx.add_window_view(move |window, cx| DialogHost::new(service, window, cx));
    let visual: &'static mut VisualTestContext = Box::leak(Box::new(visual.clone()));
    Fixture { shell, host, cx: visual, folder }
}

fn run(f: &mut Fixture, id: &str) -> bool {
    let commands = f.shell.read_with(f.cx, |shell, _| shell.commands().clone());
    f.cx.update(|window, cx| CommandRegistry::execute(&commands, id, window, cx))
}

fn current<D: sgd_workspace::dialogs::DialogModel>(f: &mut Fixture) -> Option<Entity<D>> {
    let service: Entity<DialogService> = f.shell.read_with(f.cx, |shell, _| shell.dialogs().clone());
    service.read_with(f.cx, |service, _| service.current().and_then(AnyDialog::downcast::<D>))
}

fn is_closed<D: sgd_workspace::dialogs::DialogModel>(f: &mut Fixture, dialog: &Entity<D>) -> bool {
    dialog.read_with(f.cx, |dialog, _| dialog.dialog().is_closed())
}

#[sgd_selfcheck_macros::view_test]
fn settings_is_in_the_window_in_the_frame_of_its_command_and_typing_edits_the_editor_path(cx: &mut TestAppContext) {
    let mut f = fixture(cx, 0);
    assert!(run(&mut f, settings_commands::OPEN_SETTINGS));
    // No frame and no executor turn in between: the host has the dialog and its body.
    f.host.read_with(f.cx, |host, _| {
        assert!(host.shown().is_some());
        assert_eq!(host.bodies.len(), 1);
    });
    f.cx.run_until_parked();
    let dialog = current::<SettingsDialog>(&mut f).expect("the settings dialog is shown");
    // Focus starts in the editor box (there is no Git executable to choose: the Git engine is a text row).
    f.cx.simulate_input(r"C:\Tools\edit.exe");
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.editor_path().to_string()), r"C:\Tools\edit.exe");
    assert!(dialog.read_with(f.cx, |dialog, _| dialog.git_engine_text()).starts_with("Built-in"));
    // Esc cancels; the typed path is not kept.
    f.cx.simulate_keystrokes("escape");
    f.cx.run_until_parked();
    assert!(is_closed(&mut f, &dialog));
}

#[sgd_selfcheck_macros::view_test]
fn the_about_group_carries_the_licence_and_the_theme_follows_the_keyboard(cx: &mut TestAppContext) {
    let mut f = fixture(cx, 0);
    assert!(run(&mut f, settings_commands::OPEN_SETTINGS));
    f.cx.run_until_parked();
    let dialog = current::<SettingsDialog>(&mut f).unwrap();
    let notices = dialog.read_with(f.cx, |dialog, _| dialog.licence_text());
    assert!(notices.starts_with("Copyright \u{a9} 2026 "));
    assert!(notices.contains("GNU General Public License, version 3 or later"));
    assert!(notices.contains("no warranty"));
    // From the editor box: Browse, identity, Edit identities, then the three theme segments.
    for _ in 0..4 {
        f.cx.simulate_keystrokes("tab");
    }
    f.cx.simulate_keystrokes("space");
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.theme()), ThemePreference::System);
    f.cx.simulate_keystrokes("tab space");
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.theme()), ThemePreference::Light);
    f.cx.simulate_keystrokes("tab space");
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.theme()), ThemePreference::Dark);
    // Esc cancels (the model restores the theme service itself; the dialog keeps what was chosen).
    f.cx.simulate_keystrokes("escape");
    f.cx.run_until_parked();
    assert!(is_closed(&mut f, &dialog));
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.theme()), ThemePreference::Dark);
}

#[sgd_selfcheck_macros::view_test]
fn the_identities_list_moves_with_the_arrows_and_enter_edits_the_selected_profile(cx: &mut TestAppContext) {
    let mut f = fixture(cx, 3);
    assert!(run(&mut f, settings_commands::EDIT_IDENTITIES));
    f.cx.run_until_parked();
    let dialog = current::<IdentitiesDialog>(&mut f).expect("the identities dialog is shown");
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.editor.selected()), Some(0));
    // The list has the focus when the dialog opens.
    f.cx.simulate_keystrokes("down down");
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.editor.selected()), Some(2));
    f.cx.simulate_keystrokes("down");
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.editor.selected()), Some(2));
    f.cx.simulate_keystrokes("up");
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.editor.selected()), Some(1));
    // Enter edits the selected profile: the form opens over the manager, filled with it.
    f.cx.simulate_keystrokes("enter");
    f.cx.run_until_parked();
    let form = current::<IdentityFormDialog>(&mut f).expect("the edit form is shown over the list");
    assert_eq!(form.read_with(f.cx, |form, _| form.dialog().title.to_string()), "Edit identity");
    f.cx.simulate_keystrokes("escape");
    f.cx.run_until_parked();
    assert!(current::<IdentitiesDialog>(&mut f).is_some());
}

#[sgd_selfcheck_macros::view_test]
fn a_profile_is_removed_after_its_confirmation(cx: &mut TestAppContext) {
    let mut f = fixture(cx, 2);
    assert!(run(&mut f, settings_commands::EDIT_IDENTITIES));
    f.cx.run_until_parked();
    let dialog = current::<IdentitiesDialog>(&mut f).unwrap();
    f.cx.simulate_keystrokes("delete");
    f.cx.run_until_parked();
    // The confirmation opens on Cancel (it is destructive): Enter keeps the profile.
    f.cx.simulate_keystrokes("enter");
    f.cx.run_until_parked();
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.editor.entries().len()), 2);
    f.cx.simulate_keystrokes("delete");
    f.cx.run_until_parked();
    f.cx.simulate_keystrokes("tab enter");
    f.cx.run_until_parked();
    assert_eq!(dialog.read_with(f.cx, |dialog, _| dialog.editor.entries().len()), 1);
}

// -------------------------------------------------------------------------------------------------------------------
// What a screen reader gets (C#'s names: `SettingsDialogView.axaml`, `IdentitiesDialogView.axaml`).

#[sgd_selfcheck_macros::view_test]
fn a_screen_reader_hears_the_settings_names_of_the_csharp_app(cx: &mut TestAppContext) {
    use gpui::Role;

    use crate::controls::a11y::testing::A11yTree;

    let mut f = fixture(cx, 0);
    assert!(run(&mut f, settings_commands::OPEN_SETTINGS));
    f.cx.run_until_parked();
    let tree = A11yTree::of(f.cx);
    tree.expect(Role::Dialog, "Settings");
    // The Git engine is a read-only row (no Git program to choose); the editor box has the focus.
    tree.expect(Role::Label, "Git engine");
    let focused = tree.focused().unwrap();
    assert!(focused.is(Role::TextInput) && focused.name() == "Editor", "{}", tree.outline());
    assert!(tree.nodes().iter().all(|node| node.name() != "Git executable"), "{}", tree.outline());
    tree.expect(Role::ComboBox, "Default commit identity");
    tree.expect(Role::RadioGroup, "Theme");
    let system = tree.expect(Role::RadioButton, "System theme");
    assert_eq!(system.toggled.as_deref(), Some("True"));
    assert_eq!(tree.expect(Role::RadioButton, "Dark theme").toggled.as_deref(), Some("False"));
    tree.expect(Role::Heading, "About");
    // A command's button: its label, and its description as the help text (C#: `CommandBinder`).
    let copy = tree.expect(Role::Button, "Copy diagnostics");
    assert!(copy.description.as_deref().is_some_and(|text| text.starts_with("Copy the app")), "{copy:?}");
    assert!(tree.unnamed_controls().is_empty(), "unnamed controls in\n{}", tree.outline());
}

#[sgd_selfcheck_macros::view_test]
fn the_identities_list_announces_the_selected_profile_with_its_place(cx: &mut TestAppContext) {
    use gpui::Role;

    use crate::controls::a11y::testing::A11yTree;

    let mut f = fixture(cx, 3);
    assert!(run(&mut f, settings_commands::EDIT_IDENTITIES));
    f.cx.run_until_parked();
    let tree = A11yTree::of(f.cx);
    let list = tree.expect(Role::ListBox, "Commit identity profiles");
    assert_eq!(list.size, Some(3));
    // Focus is on the list; the selected row is reported as the focused node (GPUI's active descendant).
    let focused = tree.focused().unwrap();
    assert!(focused.is(Role::ListBoxOption), "{}", tree.outline());
    assert_eq!(focused.name(), "Person 0, person0@example.com");
    assert_eq!((focused.position, focused.size, focused.selected), (Some(0), Some(3), Some(true)));
    f.cx.simulate_keystrokes("down");
    let tree = A11yTree::of(f.cx);
    let focused = tree.focused().unwrap();
    assert_eq!(focused.name(), "Person 1, person1@example.com");
    assert_eq!(focused.position, Some(1));
}

#[sgd_selfcheck_macros::view_test]
fn field_access_keys_focus_the_labelled_control_in_the_open_dialog(cx: &mut TestAppContext) {
    use crate::controls::a11y::testing::A11yTree;
    use crate::views::test_support::ViewHarness;
    use gpui::Role;

    let mut view = ViewHarness::open_welcome(cx);
    assert!(view.command(settings_commands::OPEN_SETTINGS));
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    let editor = tree.expect(Role::Label, "Editor");
    if cfg!(target_os = "macos") {
        assert_eq!(editor.shortcut, None);
        return;
    }
    assert_eq!(editor.shortcut.as_deref(), Some("Alt+E"));
    for (key, name) in [("alt-e", "Editor"), ("alt-i", "Default commit identity"), ("alt-h", "System theme")] {
        view.press(key);
        let tree = A11yTree::of(&mut view.cx);
        assert_eq!(tree.focused().map(|n| n.name()), Some(name), "{key} in {}", tree.outline());
    }
}

#[sgd_selfcheck_macros::view_test]
fn add_submodule_shows_its_fields_and_labels_focus_them(cx: &mut TestAppContext) {
    use crate::controls::a11y::testing::A11yTree;
    use crate::views::test_support::ViewHarness;
    use gpui::Role;
    use sgd_workspace::workflow::AddSubmoduleDialog;

    let mut view = ViewHarness::open_welcome(cx);
    let service = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let dialog = view.cx.new(|_| AddSubmoduleDialog::new("orchard", "orchard", Default::default()));
    view.cx.update(|_, cx| {
        service.update(cx, |service, cx| service.show(dialog.clone(), cx));
    });
    view.draw();
    let tree = A11yTree::of(&mut view.cx);
    tree.expect(Role::Dialog, "Add submodule");
    for name in ["Repository URL", "Folder", "Branch"] {
        tree.expect(Role::TextInput, name);
    }
    assert_eq!(tree.focused().map(|n| n.name()), Some("Repository URL"));
    view.cx.simulate_input("https://example.com/team/fruit.git");
    if !cfg!(target_os = "macos") {
        view.press("alt-f");
        let tree = A11yTree::of(&mut view.cx);
        assert_eq!(tree.focused().map(|n| n.name()), Some("Folder"));
        view.press("alt-b");
        view.cx.simulate_input("feature/tree");
        assert_eq!(dialog.read_with(&view.cx, |d, _| d.branch_text()), "feature/tree");
    }
    assert_eq!(dialog.read_with(&view.cx, |d, _| d.relative_path().unwrap()), "fruit");
    view.press("escape");
}

#[sgd_selfcheck_macros::view_test]
fn an_empty_github_accounts_dialog_says_so_once(cx: &mut TestAppContext) {
    use crate::controls::a11y::testing::A11yTree;
    use sgd_core::Cancel;
    use sgd_workspace::settings::GitHubAccounts;

    struct Empty;
    impl GitHubAccounts for Empty {
        fn can_save(&self) -> bool {
            true
        }
        fn list(&self, _: &Cancel) -> anyhow::Result<Vec<String>> {
            Ok(Vec::new())
        }
        fn sign_in(&self, _: &str, _: &sgd_workspace::secret::Secret) -> anyhow::Result<()> {
            unreachable!()
        }
        fn forget(&self, _: &str) -> anyhow::Result<()> {
            unreachable!()
        }
    }

    let f = fixture(cx, 0);
    let feature = f.shell.read_with(f.cx, |shell, _| shell.settings_feature().unwrap().clone());
    f.cx.update(|_, cx| drop(feature.show_github_accounts(Some(Arc::new(Empty)), cx)));
    f.cx.run_until_parked();
    let tree = A11yTree::of(f.cx);
    assert_eq!(tree.nodes().iter().filter(|n| n.name() == "No GitHub accounts saved").count(), 1, "{}", tree.outline());
}

#[sgd_selfcheck_macros::view_test]
fn minimum_window_keeps_about_actions_reachable_and_reports_copying(cx: &mut TestAppContext) {
    use crate::controls::a11y::testing::A11yTree;
    use gpui::{Role, px, size};

    let mut f = fixture(cx, 0);
    f.cx.simulate_resize(size(px(1040.), px(608.)));
    assert!(run(&mut f, settings_commands::OPEN_SETTINGS));
    f.cx.run_until_parked();
    let dialog = current::<SettingsDialog>(&mut f).unwrap();
    // Tab through the controls above About, then activate the command in the test window.
    for _ in 0..7 {
        f.cx.simulate_keystrokes("tab");
    }
    f.cx.run_until_parked();
    let tree = A11yTree::of(f.cx);
    assert_eq!(tree.focused().map(|n| n.name()), Some("Copy diagnostics"), "{}", tree.outline());
    f.cx.simulate_keystrokes("space");
    f.cx.run_until_parked();
    let tree = A11yTree::of(f.cx);
    tree.expect(Role::Label, SettingsDialog::DIAGNOSTICS_COPIED_TEXT);
    f.cx.simulate_keystrokes("tab");
    f.cx.run_until_parked();
    let tree = A11yTree::of(f.cx);
    assert_eq!(tree.focused().map(|n| n.name()), Some("Check for updates"), "{}", tree.outline());
    f.cx.update(|_, cx| {
        let bounds = crate::kit::UiBounds::of(cx);
        let copy = bounds.get("settings:copy-diagnostics").expect("Copy diagnostics is visible");
        let updates = bounds.get("settings:updates").expect("Check for updates is visible");
        assert!(copy.size.height >= px(26.) && updates.size.height >= px(24.));
        assert!(copy.bottom() < updates.top());
    });
    f.cx.simulate_keystrokes("space");
    f.cx.run_until_parked();
    assert!(dialog.read_with(f.cx, |dialog, _| dialog.check_for_updates()));
    f.cx.simulate_keystrokes("escape");
    f.cx.run_until_parked();
    assert!(is_closed(&mut f, &dialog));
}

#[sgd_selfcheck_macros::view_test]
fn the_trust_section_lists_approvals_and_trusted_certificates_and_a_removal_waits_for_save(cx: &mut TestAppContext) {
    use gpui::Role;

    use crate::controls::a11y::testing::A11yTree;

    let trust = r#","WindowsSignInHosts":["https://tfs.internal.example.com","git.corp.example.com"],"TrustedServers":[{"Host":"git.internal.example.com","Port":8443,"Fingerprint":"AB:CD:EF:01"}]"#;
    let mut f = fixture_with(cx, 0, trust);
    assert!(run(&mut f, settings_commands::OPEN_SETTINGS));
    f.cx.run_until_parked();
    let dialog = current::<SettingsDialog>(&mut f).expect("the settings dialog is shown");
    let rows = dialog.read_with(f.cx, |dialog, cx| dialog.trust_rows(cx));
    assert_eq!(rows.len(), 2, "a row that is a bare host name (an earlier build's) approves nothing and is not listed");
    assert_eq!(rows[0].title, "https://tfs.internal.example.com");
    assert_eq!(rows[1].title, "git.internal.example.com:8443");
    let tree = A11yTree::of(f.cx);
    tree.expect(Role::Heading, "Sign-in and trust");
    assert!(tree.unnamed_controls().is_empty(), "unnamed controls in\n{}", tree.outline());
    assert!(
        tree.nodes().iter().any(|node| node.name().contains("git.internal.example.com:8443")),
        "{}",
        tree.outline()
    );
    // A removal is only marked: the row leaves the list, the saved settings keep it until Save.
    let first = rows[0].clone();
    dialog.update(f.cx, |dialog, cx| dialog.remove_trust(&first, cx));
    assert_eq!(dialog.read_with(f.cx, |dialog, cx| dialog.trust_rows(cx).len()), 1);
    let saved = f.shell.read_with(f.cx, |shell, cx| shell.settings().read(cx).current().windows_sign_in_hosts.clone());
    assert_eq!(
        saved,
        vec!["https://tfs.internal.example.com".to_string(), "git.corp.example.com".to_string()],
        "nothing is removed before Save"
    );
}

/// Under the built-in engine Repository settings offers "Refresh from file changes" (ticked until turned off) in place
/// of Speed up Git, and, while Git's own file monitor is on in the repository, a line saying so with Turn off. A screen
/// reader hears the box, its hint and the button; after Turn off the line is gone (design note `speedup-native`, 4).
#[sgd_selfcheck_macros::view_test]
fn repository_settings_offer_refresh_from_file_changes_and_turn_off_for_git_s_own_monitor(cx: &mut TestAppContext) {
    use crate::controls::a11y::testing::A11yTree;
    use crate::views::test_support::{Sandbox, ViewHarness, common::run as git};
    use gpui::Role;
    use sgd_workspace::commands::repository_commands;
    use sgd_workspace::settings::RepositorySettingsDialog;

    let sandbox = Sandbox::new("view_refresh_setting");
    let checkout = sandbox.repository("orchard", &[("tree.txt", "pear\n")]);
    git(&checkout, &["config", "core.fsmonitor", "true"]);
    let mut view = ViewHarness::open(cx, &checkout);
    assert!(view.command(repository_commands::REPOSITORY_SETTINGS));
    view.settle();
    let service = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
    let dialog = service
        .read_with(&view.cx, |service, _| service.current().and_then(AnyDialog::downcast::<RepositorySettingsDialog>))
        .expect("Repository settings is open");
    view.draw();
    let tree = A11yTree::of(&mut view.cx);
    let refresh = tree.expect(Role::CheckBox, "Refresh from file changes");
    assert_eq!(refresh.toggled.as_deref(), Some("True"), "{}", tree.outline());
    assert!(tree.nodes().iter().all(|node| node.name() != "Speed up Git"), "{}", tree.outline());
    tree.expect(Role::Label, sgd_workspace::settings::REFRESH_HINT);
    tree.expect(Role::Label, "Git's own file monitor is on for this repository.");
    tree.expect(Role::Button, "Turn off");
    assert!(tree.unnamed_controls().is_empty(), "unnamed controls in\n{}", tree.outline());
    dialog.update(&mut view.cx, |dialog, cx| dialog.turn_off_git_speed_ups(cx));
    view.settle();
    let tree = A11yTree::of(&mut view.cx);
    assert!(tree.nodes().iter().all(|node| node.name() != "Turn off"), "{}", tree.outline());
    assert!(!std::fs::read_to_string(checkout.join(".git").join("config")).unwrap().contains("fsmonitor"));
    assert_eq!(view.git.cli_attempts(), Vec::<String>::new());
    view.press("escape");
}

/// The Clone dialog and the repository settings say the same about the way to sign in: what was found of an SSH agent, an
/// example of a key's path, what becomes of its passphrase, and why a way does not fit the address.
#[sgd_selfcheck_macros::view_test]
fn clone_says_about_the_authentication_what_the_repository_settings_say(cx: &mut TestAppContext) {
    use crate::controls::a11y::testing::A11yTree;
    use crate::views::test_support::{Sandbox, ViewHarness};
    use gpui::Role;
    use sgd_workspace::commands::repository_commands;
    use sgd_workspace::header::CloneDialog;
    use sgd_workspace::settings::{AuthenticationFields, AuthenticationMode, RepositorySettingsDialog};

    const ADDRESS: &str = "https://git.example.com/team/orchard.git";
    const NO_SSH: &str = "Choose an SSH URL for this authentication method.";

    fn fields_of(view: &ViewHarness, is_clone: bool) -> Entity<AuthenticationFields> {
        let service = view.shell.read_with(&view.cx, |shell, _| shell.dialogs().clone());
        let dialog = service.read_with(&view.cx, |service, _| service.current().cloned()).expect("a dialog is open");
        if is_clone {
            let dialog = dialog.downcast::<CloneDialog>().expect("the Clone dialog is open");
            return dialog.read_with(&view.cx, |dialog, _| dialog.authentication_fields().unwrap().clone());
        }
        let dialog = dialog.downcast::<RepositorySettingsDialog>().expect("the repository settings are open");
        dialog.read_with(&view.cx, |dialog, _| dialog.authentication().clone())
    }

    let sandbox = Sandbox::new("view_clone_authentication");
    let checkout = sandbox.repository("orchard", &[("tree.txt", "pear\n")]);
    crate::views::test_support::common::run(&checkout, &["remote", "add", "origin", ADDRESS]);
    let mut view = ViewHarness::open(cx, &checkout);
    for command in [repository_commands::REPOSITORY_SETTINGS, repository_commands::CLONE] {
        let is_clone = command == repository_commands::CLONE;
        assert!(view.command(command));
        view.settle();
        let fields = fields_of(&view, is_clone);
        if is_clone {
            // (the dialog starts in the address)
            view.cx.simulate_input(ADDRESS);
        }
        let has = |view: &mut ViewHarness, role, text: &str| {
            view.settle();
            let tree = A11yTree::of(&mut view.cx);
            tree.nodes().iter().any(|node| node.is(role) && node.name().starts_with(text))
        };
        assert!(!has(&mut view, Role::Label, NO_SSH), "{command}: Automatic fits every address");

        fields.update(&mut view.cx, |fields, cx| fields.set_mode(AuthenticationMode::OPEN_SSH_AGENT, cx));
        view.settle();
        let found = fields.read_with(&view.cx, |fields, _| fields.detection_text().unwrap_or_default().to_string());
        assert!(!found.is_empty(), "{command}: nothing was said of the agent");
        assert!(has(&mut view, Role::Label, &found), "{command}: {found}");
        assert!(has(&mut view, Role::Label, NO_SSH), "{command}: why it cannot be used");

        fields.update(&mut view.cx, |fields, cx| fields.set_mode(AuthenticationMode::OPEN_SSH_KEY, cx));
        assert!(has(&mut view, Role::TextInput, "Private key file"), "{command}");
        assert!(has(&mut view, Role::Button, "Choose the private key file"), "{command}");
        assert!(has(&mut view, Role::Label, "You are asked for the passphrase when the key has one."), "{command}");
        view.press("escape");
        view.settle();
    }
}

/// Remove of a trust row is a tab stop: Space removes the row.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_the_remove_button_of_a_trust_row(cx: &mut TestAppContext) {
    use crate::controls::a11y::testing::A11yTree;

    let trust = r#","WindowsSignInHosts":["https://tfs.internal.example.com"]"#;
    let mut f = fixture_with(cx, 0, trust);
    assert!(run(&mut f, settings_commands::OPEN_SETTINGS));
    f.cx.run_until_parked();
    let dialog = current::<SettingsDialog>(&mut f).expect("the settings dialog is shown");
    let remove = dialog.read_with(f.cx, |dialog, cx| dialog.trust_rows(cx))[0].remove_tooltip();
    let reached = (0..40).any(|_| {
        f.cx.simulate_keystrokes("tab");
        f.cx.run_until_parked();
        A11yTree::of(f.cx).focused().is_some_and(|node| node.name() == remove.as_str())
    });
    assert!(reached, "Tab did not reach {remove:?}");
    f.cx.simulate_keystrokes("space");
    f.cx.run_until_parked();
    assert!(dialog.read_with(f.cx, |dialog, cx| dialog.trust_rows(cx)).is_empty(), "Space removes the row");
}

/// The Copy button of a message and the two segments of the commit editor are tab stops.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_copy_in_a_message_and_both_segments_of_the_commit_editor(cx: &mut TestAppContext) {
    use crate::views::test_support::{Sandbox, ViewHarness};

    let sandbox = Sandbox::new("view_dialog_tab");
    let checkout = sandbox.repository("orchard", &[("a.txt", "one\n")]);
    let mut view = ViewHarness::open(cx, &checkout);
    let shell = view.shell.clone();
    assert!(view.cx.update(|_, cx| crate::dialogs::samples::show("error", &shell, cx)));
    view.cx.run_until_parked();
    assert!(view.tab_to("Copy the message and its details"));
    view.press("enter");
    assert!(view.cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|text| !text.is_empty()));
    view.press("escape");
    view.cx.run_until_parked();

    assert!(view.cx.update(|_, cx| crate::dialogs::samples::show("commit-editor", &shell, cx)));
    view.cx.run_until_parked();
    assert!(view.tab_to("Preview"), "Tab did not reach the Preview segment");
    view.press("space");
    view.cx.run_until_parked();
    assert!(view.tab_to("Write"), "Tab did not reach the Write segment");
    view.press("enter");
    view.cx.run_until_parked();
    assert_eq!(view.focused_name().as_deref(), Some("Commit message"), "Write gives the text the keyboard");
}
