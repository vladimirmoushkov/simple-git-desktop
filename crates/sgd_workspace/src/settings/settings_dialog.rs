//! Port of `Settings/SettingsDialog.cs`: Settings (PARITY §10): the Git engine (built in, read-only), editor, default commit identity,
//! theme, and "Edit identities…". It opens at once with the saved values; tool discovery and the Git identity read
//! fill in from the background (inconsistency 26). The theme applies live and is reverted on Cancel. Identity edits
//! made through "Edit identities…" are kept with this dialog and written only by its Save (inconsistency 15). Save
//! validates the editor path, then stores and shows "Settings saved". The About group names the version and edition, holds "Check for updates" (saved by Save; absent
//! in the Microsoft Store edition) and Copy diagnostics, which copies at once and says so under the button.
//!
//! Deviations: there is no Git executable to choose: the app uses its built-in Git engine and never looks for a Git
//! program, so the old "Git executable" field, its candidates, hint, browse button and `git --version` check are gone.
//! A `GitPath` saved by an earlier version is still read and written back unchanged, and nothing uses it.
//! `edit_identities` takes the dialog's entity (it shows the
//! identities dialog over this one). The "Copy diagnostics" button belongs to the shell's command; this dialog only
//! shows its status line (`DiagnosticsCopied`).

use std::path::Path;

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Subscription, Task};
use sgd_core::Cancel;

use super::settings_host::DiagnosticsCopied;
use super::{
    CommitIdentities, DiagnosticsReport, GitIdentity, IdentityEditor, RepositoryIdentityChoice, SettingsHost,
    UpdateCheck,
};
use crate::dialogs::{Accepting, DialogEvent, DialogModel, DialogState};
use crate::platform::{FileFilter, OsFamily, OsPaths, ThemePreference, ToolDiscovery};

/// An identity in a choice list: Automatic, the app default, a profile, or a detected identity. C#: `IdentityChoice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityChoice {
    pub caption: String,
    pub choice: RepositoryIdentityChoice,
    pub detail: Option<String>,
}

impl IdentityChoice {
    pub fn new(caption: impl Into<String>, choice: RepositoryIdentityChoice, detail: Option<&str>) -> Self {
        Self { caption: caption.into(), choice, detail: detail.map(String::from) }
    }

    /// The profile it stands for (`None` for Automatic and App default).
    pub fn identity(&self) -> Option<&GitIdentity> {
        match &self.choice {
            RepositoryIdentityChoice::Profile(identity) => Some(identity),
            _ => None,
        }
    }

    pub fn has_detail(&self) -> bool {
        self.detail.as_ref().is_some_and(|detail| !detail.is_empty())
    }
}

/// C#: `SettingsDialog`.
/// What a row of "Sign-in and trust" is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustKind {
    /// A server approved for signing in with the Windows account.
    WindowsAccount,
    /// A server whose certificate the person trusted.
    Certificate,
}

/// One server the person approved or trusted, listed in Settings with a way to remove it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRow {
    pub kind: TrustKind,
    pub host: String,
    pub port: u16,
    pub title: String,
    pub detail: String,
}

impl TrustRow {
    pub fn remove_tooltip(&self) -> String {
        match self.kind {
            TrustKind::WindowsAccount => format!("Stop signing in to {} with the Windows account", self.host),
            TrustKind::Certificate => format!("Stop trusting the certificate of {}", self.title),
        }
    }
}

pub struct SettingsDialog {
    state: DialogState,
    host: SettingsHost,
    removed_trust: Vec<(TrustKind, String, u16)>,
    original_theme: ThemePreference,
    initial_default: Option<GitIdentity>,
    identity_edits: Option<IdentityEditor>,
    git_global: Option<GitIdentity>,
    editor_path: String,
    theme: ThemePreference,
    default_identity: IdentityChoice,
    identity_choices: Vec<IdentityChoice>,
    editor_candidates: Vec<String>,
    is_discovering: bool,
    editor_hint: Option<String>,
    editor_error: Option<String>,
    accepted: bool,
    check_for_updates: bool,
    diagnostics_status: Option<String>,
    about_text: String,
    edition_text: String,
    discover: Task<()>,
    browse: Task<()>,
    copied: Option<Subscription>,
}

impl SettingsDialog {
    pub const DIAGNOSTICS_ABOUT: &'static str =
        "For a bug report: versions, system and Git, without names, emails or repository paths.";
    pub const DIAGNOSTICS_COPIED_TEXT: &'static str = "Copied to the clipboard. Paste it into your bug report.";

    pub fn new(host: SettingsHost, cx: &mut Context<Self>) -> Self {
        let settings = host.settings.read(cx).current().clone();
        let mut state = DialogState::new("Settings");
        state.subtitle = Some(
            "Repositories inherit the default identity. Git worktree and repository settings can supply their own values."
                .into(),
        );
        state.primary_text = "Save".into();
        state.width = 560.0;
        let updates = host.updates.read(cx);
        let about_text = format!(
            "Simple Git Desktop {}",
            updates.running().map_or_else(|| "(version unknown)".to_string(), ToString::to_string)
        );
        let packaged = !updates.is_offered();
        let edition_text =
            DiagnosticsReport::edition(host.os(), packaged, DiagnosticsReport::process_name().as_deref());
        let copied = cx.subscribe(&host.diagnostics, |dialog, _, _: &DiagnosticsCopied, cx| {
            dialog.diagnostics_status = Some(Self::DIAGNOSTICS_COPIED_TEXT.to_string());
            cx.notify();
        });
        let mut dialog = Self {
            state,
            original_theme: host.platform.theme.read(cx).preference(),
            removed_trust: Vec::new(),
            initial_default: CommitIdentities::default_identity(&settings),
            identity_edits: None,
            git_global: None,
            editor_path: settings.editor_path.clone().unwrap_or_default(),
            theme: settings.theme,
            default_identity: IdentityChoice::new(
                CommitIdentities::AUTOMATIC_CAPTION,
                RepositoryIdentityChoice::Automatic,
                None,
            ),
            identity_choices: Vec::new(),
            editor_candidates: Vec::new(),
            is_discovering: true,
            editor_hint: Some("Looking for editors…".into()),
            editor_error: None,
            accepted: false,
            check_for_updates: settings.check_for_updates,
            diagnostics_status: None,
            about_text,
            edition_text,
            discover: Task::ready(()),
            browse: Task::ready(()),
            copied: Some(copied),
            host,
        };
        dialog.default_identity =
            dialog.rebuild_identity_choices(CommitIdentities::default_identity(&settings).as_ref(), cx);
        dialog.discover(cx);
        dialog
    }

    // ------------------------------------------------------------------ what the view shows

    /// The servers approved for the Windows account and the certificates trusted, minus what was removed in this
    /// dialog (the removals are applied when Settings is saved).
    pub fn trust_rows(&self, cx: &App) -> Vec<TrustRow> {
        let settings = self.host.settings.read(cx).current();
        let removed = |kind: TrustKind, host: &str, port: u16| {
            self.removed_trust.iter().any(|(k, h, p)| *k == kind && h.eq_ignore_ascii_case(host) && *p == port)
        };
        let mut rows = Vec::new();
        // An approval is for an origin (scheme, host and port); a row of an earlier build that is a bare host name
        // approves nothing and is not listed.
        for origin in settings.windows_sign_in_origins() {
            if !removed(TrustKind::WindowsAccount, &origin, 0) {
                rows.push(TrustRow {
                    kind: TrustKind::WindowsAccount,
                    host: origin.clone(),
                    port: 0,
                    title: origin.clone(),
                    detail: match self.host.os() {
                        OsFamily::Windows => "Signs in with your Windows account".into(),
                        // (an approval made on Windows that came along with the settings; no other system uses it)
                        _ => "Approved for a Windows account (used on Windows only)".into(),
                    },
                });
            }
        }
        for server in &settings.trusted_servers {
            if !removed(TrustKind::Certificate, &server.host, server.port) {
                let title =
                    if server.port == 443 { server.host.clone() } else { format!("{}:{}", server.host, server.port) };
                rows.push(TrustRow {
                    kind: TrustKind::Certificate,
                    host: server.host.clone(),
                    port: server.port,
                    title,
                    detail: format!("Trusted certificate {}", server.fingerprint),
                });
            }
        }
        rows
    }

    /// Removes the row when Settings is saved (Cancel keeps it).
    pub fn remove_trust(&mut self, row: &TrustRow, cx: &mut Context<Self>) {
        self.removed_trust.push((row.kind, row.host.clone(), row.port));
        cx.notify();
    }

    /// What "Sign-in and trust" says while it lists no server.
    pub fn trust_hint(&self) -> &'static str {
        match self.host.os() {
            OsFamily::Windows => {
                "No server is trusted. Servers you approve for your Windows account, or whose certificate you trust, are listed here."
            }
            OsFamily::MacOs | OsFamily::Linux => {
                "No server is trusted. Servers whose certificate you trust are listed here."
            }
        }
    }

    pub fn editor_candidates(&self) -> &[String] {
        &self.editor_candidates
    }

    pub fn identity_choices(&self) -> &[IdentityChoice] {
        &self.identity_choices
    }

    /// Discovery or the Git identity read is still running (the lists may grow).
    pub fn is_discovering(&self) -> bool {
        self.is_discovering
    }

    /// Empty means the OS default editor.
    pub fn editor_path(&self) -> &str {
        &self.editor_path
    }

    pub fn set_editor_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let path = path.trim();
        if self.editor_path != path {
            self.editor_path = path.to_string();
            self.editor_error = None;
            self.state.error = None;
            self.update_editor_hint();
            cx.notify();
        }
    }

    pub fn editor_hint(&self) -> Option<&str> {
        self.editor_hint.as_deref()
    }

    pub fn editor_error(&self) -> Option<&str> {
        self.editor_error.as_deref()
    }

    /// The Git engine row: the app reads and writes repositories itself; no Git program is looked for or run.
    pub fn git_engine_text(&self) -> String {
        // "built-in (libgit2 1.9.8)" in the diagnostics line; a row's value starts with a capital.
        let text = sgd_core::engine_description();
        let mut letters = text.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or(text)
    }

    /// The line under the Git engine row.
    pub fn git_engine_hint(&self) -> &'static str {
        "Simple Git Desktop works on repositories itself. It does not need a Git installation."
    }

    pub fn editor_placeholder(&self) -> &'static str {
        match self.host.os() {
            OsFamily::Windows => "System default (Notepad)",
            OsFamily::MacOs => "System default text editor",
            OsFamily::Linux => "System default (xdg-open)",
        }
    }

    pub fn default_identity(&self) -> &IdentityChoice {
        &self.default_identity
    }

    /// The default identity chosen in the list.
    pub fn set_default_identity(&mut self, choice: IdentityChoice, cx: &mut Context<Self>) {
        self.default_identity = choice;
        cx.notify();
    }

    /// System, Light or Dark; applied to the window at once.
    pub fn theme(&self) -> ThemePreference {
        self.theme
    }

    pub fn set_theme(&mut self, theme: ThemePreference, cx: &mut Context<Self>) {
        if self.theme == theme {
            return;
        }
        self.theme = theme;
        self.host.platform.theme.update(cx, |service, cx| service.set_preference(theme, cx));
        cx.notify();
    }

    /// "Simple Git Desktop 0.34.0" in the About group.
    pub fn about_text(&self) -> &str {
        &self.about_text
    }

    /// The legal notices in the About group (GPL-3.0 section 5(d), "Appropriate Legal Notices"): the copyright, that the
    /// program is free software under the GPL version 3 or later and has no warranty, and where to read the license and
    /// the notices of the included software. Plain text, like the rest of the group, and word for word the text of the
    /// C# app's About group (`SettingsDialog.CopyrightText`, `LicenseText`, `LicenseWhereText`).
    pub const COPYRIGHT_TEXT: &'static str = "Copyright \u{a9} 2026 Vladimir Moushkov";
    pub const LICENSE_TEXT: &'static str =
        "Free software under the GNU General Public License, version 3 or later. This program comes with no warranty.";
    pub const LICENSE_WHERE_TEXT: &'static str = "The license text and the notices of the included software are in the \
         licenses folder of the installation, and at github.com/vladimirmoushkov/simple-git-desktop.";

    /// The three lines above, one per line, as the view draws them (checked equal by a test).
    pub const LICENCE_TEXT: &'static str = "Copyright \u{a9} 2026 Vladimir Moushkov\n\
         Free software under the GNU General Public License, version 3 or later. This program comes with no warranty.\n\
         The license text and the notices of the included software are in the licenses folder of the installation, \
         and at github.com/vladimirmoushkov/simple-git-desktop.";

    pub fn licence_text(&self) -> &'static str {
        Self::LICENCE_TEXT
    }

    /// The edition beside it: "Windows MSI or zip", "Microsoft Store package", "macOS", "Linux".
    pub fn edition_text(&self) -> &str {
        &self.edition_text
    }

    /// "Check for updates" is shown: not in the Microsoft Store edition, which the Store updates.
    pub fn show_check_for_updates(&self, cx: &App) -> bool {
        self.host.updates.read(cx).is_offered()
    }

    pub fn check_for_updates_label(&self) -> &'static str {
        UpdateCheck::SETTING_LABEL
    }

    pub fn check_for_updates_hint(&self) -> &'static str {
        UpdateCheck::SETTING_HINT
    }

    /// Ask GitHub for a newer release once a day; saved with Save.
    pub fn check_for_updates(&self) -> bool {
        self.check_for_updates
    }

    pub fn set_check_for_updates(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.check_for_updates != on {
            self.check_for_updates = on;
            cx.notify();
        }
    }

    /// The line under Copy diagnostics: what it copies, then that it was copied.
    pub fn diagnostics_hint(&self) -> &str {
        self.diagnostics_status.as_deref().unwrap_or(Self::DIAGNOSTICS_ABOUT)
    }

    /// Identity edits made in this dialog and not saved yet.
    pub fn has_identity_edits(&self) -> bool {
        self.identity_edits.as_ref().is_some_and(IdentityEditor::is_dirty)
    }

    // ------------------------------------------------------------------ actions

    pub fn browse_editor(&mut self, cx: &mut Context<Self>) {
        let os = self.host.os();
        let filters =
            if os == OsFamily::Windows { vec![FileFilter::new("Programs (*.exe)", &["*.exe"])] } else { Vec::new() };
        let start = if !self.editor_path.is_empty() {
            OsPaths::parent(os, &self.editor_path)
        } else if os == OsFamily::MacOs {
            Some("/Applications".to_string())
        } else {
            None
        };
        let pick = self.host.platform.files.pick_file("Choose an editor", start.as_deref(), &filters, cx);
        self.browse = cx.spawn(async move |this, cx| match pick.await {
            Ok(Some(picked)) => {
                let _ = this.update(cx, |dialog, cx| {
                    if !dialog.editor_candidates.contains(&picked) {
                        dialog.editor_candidates.push(picked.clone());
                    }
                    dialog.set_editor_path(&picked, cx);
                });
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!("the file dialog failed: {error:#}");
                let _ = this.update(cx, |dialog, cx| {
                    dialog.state.error = Some(error.to_string());
                    cx.notify();
                });
            }
        });
    }

    /// Opens the identities manager over this dialog; its changes stay with this dialog until Save.
    pub fn edit_identities(this: &Entity<Self>, cx: &mut App) -> Task<()> {
        let (host, editor) = this.read_with(cx, |dialog, cx| {
            let detected = dialog.detected(cx);
            let editor = match &dialog.identity_edits {
                Some(edits) => edits.cloned(Some(&detected)),
                None => IdentityEditor::new(&dialog.host.settings.read(cx).current().author_profiles, &detected),
            };
            (dialog.host.clone(), editor)
        });
        let identities = cx.new(|_| super::IdentitiesDialog::new(host.clone(), editor, true));
        let completion = host.dialogs.update(cx, |dialogs, cx| dialogs.show_over(identities.clone(), cx));
        let this = this.clone();
        cx.spawn(async move |cx| {
            if !completion.await {
                return;
            }
            let editor = identities.read_with(cx, |dialog, _| dialog.editor.clone());
            this.update(cx, |dialog, cx| {
                let selected = dialog.default_identity.identity().cloned();
                let remapped = selected.as_ref().and_then(|selected| {
                    editor
                        .updated(Some(selected))
                        .or_else(|| if dialog.is_profile(selected, cx) { None } else { Some(selected.clone()) })
                });
                dialog.identity_edits = Some(editor);
                dialog.default_identity = dialog.rebuild_identity_choices(remapped.as_ref(), cx);
                cx.notify();
            });
        })
    }

    // ------------------------------------------------------------------ discovery

    fn discover(&mut self, cx: &mut Context<Self>) {
        let tools = self.host.tools(cx);
        let identity = self.host.global_identity(cx);
        self.discover = cx.spawn(async move |this, cx| {
            let catalog = tools.await;
            let open = this
                .update(cx, |dialog, cx| {
                    if dialog.state.is_closed() {
                        return false;
                    }
                    for editor in &catalog.editors {
                        if !dialog.editor_candidates.contains(&editor.path) {
                            dialog.editor_candidates.push(editor.path.clone());
                        }
                    }
                    if !dialog.editor_path.is_empty() && !dialog.editor_candidates.contains(&dialog.editor_path) {
                        dialog.editor_candidates.push(dialog.editor_path.clone());
                    }
                    dialog.update_editor_hint();
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !open {
                return;
            }
            let global = identity.await;
            let _ = this.update(cx, |dialog, cx| {
                if dialog.state.is_closed() {
                    return;
                }
                dialog.git_global = global;
                let selected = dialog.default_identity.identity().cloned();
                dialog.default_identity = dialog.rebuild_identity_choices(selected.as_ref(), cx);
                dialog.is_discovering = false;
                cx.notify();
            });
        });
    }

    fn update_editor_hint(&mut self) {
        let catalog = self.host.tools_catalog();
        if !self.editor_path.is_empty() {
            let known = catalog.as_ref().and_then(|catalog| {
                catalog.editors.iter().find(|editor| editor.path.eq_ignore_ascii_case(&self.editor_path))
            });
            let name = known
                .map(|editor| editor.name.clone())
                .unwrap_or_else(|| ToolDiscovery::editor_name(self.host.os(), &self.editor_path));
            self.editor_hint = Some(format!("Opens files with {name}. Used by Open in editor and Export patch."));
        } else if let Some(catalog) = catalog {
            let count = catalog.editors.len();
            self.editor_hint = Some(if count == 0 {
                "No editor was found; files open in the system default editor.".to_string()
            } else {
                format!(
                    "{count} {} found. Empty uses the system default editor.",
                    if count == 1 { "editor" } else { "editors" }
                )
            });
        }
    }

    // ------------------------------------------------------------------ identities

    fn profiles(&self, cx: &App) -> Vec<GitIdentity> {
        match &self.identity_edits {
            Some(edits) => edits.profiles(),
            None => self.host.settings.read(cx).current().author_profiles.clone(),
        }
    }

    fn is_profile(&self, identity: &GitIdentity, cx: &App) -> bool {
        self.host.settings.read(cx).current().author_profiles.contains(identity)
    }

    fn detected(&self, cx: &App) -> Vec<super::DetectedIdentity> {
        CommitIdentities::detected(self.host.settings.read(cx).current(), self.profiles(cx), self.git_global.as_ref())
    }

    /// Automatic, the profiles, then detected identities (choosing one saves it as a profile on Save). Returns the
    /// choice for `selected` (Automatic when it is none or not listed). Always hands the view the new list and
    /// choice, so the box never stays blank after a rebuild (QA D10).
    fn rebuild_identity_choices(&mut self, selected: Option<&GitIdentity>, cx: &App) -> IdentityChoice {
        let mut choices = vec![IdentityChoice::new(
            CommitIdentities::AUTOMATIC_CAPTION,
            RepositoryIdentityChoice::Automatic,
            Some("Git's own configuration decides"),
        )];
        let mut seen: Vec<GitIdentity> = Vec::new();
        for profile in self.profiles(cx).into_iter().filter(GitIdentity::is_complete) {
            if !seen.contains(&profile) {
                choices.push(IdentityChoice::new(
                    CommitIdentities::caption(&profile),
                    RepositoryIdentityChoice::profile(profile.clone()),
                    None,
                ));
                seen.push(profile);
            }
        }
        for detected in self.detected(cx) {
            choices.push(IdentityChoice::new(
                detected.caption(),
                RepositoryIdentityChoice::profile(detected.identity.clone()),
                Some(&format!("Detected · {}", detected.source)),
            ));
        }
        if let Some(selected) = selected
            && choices.iter().all(|choice| choice.identity() != Some(selected))
        {
            choices.push(IdentityChoice::new(
                CommitIdentities::caption(selected),
                RepositoryIdentityChoice::profile(selected.clone()),
                Some("Current default"),
            ));
        }
        let chosen = choices.iter().find(|choice| choice.identity() == selected).unwrap_or(&choices[0]).clone();
        self.identity_choices = choices;
        chosen
    }
}

/// The reason an executable path is not acceptable, or `None`. C#: `ExecutableProblem`.
fn executable_problem(path: &str, os: OsFamily, what: &str) -> Option<String> {
    if !OsPaths::is_absolute(os, Some(path)) {
        return Some(format!("Enter the full path of the {what} executable."));
    }
    let exists = if os == OsFamily::MacOs && path.trim_end_matches('/').to_lowercase().ends_with(".app") {
        Path::new(path).is_dir()
    } else {
        Path::new(path).is_file()
    };
    if exists { None } else { Some(format!("{path} does not exist.")) }
}

impl EventEmitter<DialogEvent> for SettingsDialog {}

impl DialogModel for SettingsDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, _cx: &App) -> bool {
        !self.state.is_busy() && self.editor_error.is_none()
    }

    fn on_accepting(&mut self, cancel: &Cancel, cx: &mut Context<Self>) -> Accepting {
        let editor = self.editor_path.clone();
        let os = self.host.os();
        self.state.set_busy_text(Some("Checking the editor…".into()));
        let editor_check = editor.clone();
        let problem = cx.background_spawn(crate::threading::caught(async move {
            if editor_check.is_empty() { None } else { executable_problem(&editor_check, os, "editor") }
        }));
        let cancel = cancel.clone();
        Accepting::Wait(cx.spawn(async move |this, cx| {
            // A check that panicked does not say "no problem": the error goes to the dialog and nothing is saved.
            let editor_problem = problem.await?;
            let failed = editor_problem.is_some();
            this.update(cx, |dialog, cx| {
                dialog.editor_error = editor_problem;
                if failed {
                    dialog.state.error = Some("Choose an existing editor executable.".into());
                }
                cx.notify();
            })?;
            if failed {
                return Ok(false);
            }
            cancel.check()?;
            this.update(cx, |dialog, cx| dialog.save(&editor, cx))?;
            Ok(true)
        }))
    }

    fn on_closed(&mut self, accepted: bool, cx: &mut Context<Self>) {
        self.copied = None;
        let _ = accepted;
        if !self.accepted {
            let original = self.original_theme;
            self.host.platform.theme.update(cx, |service, cx| service.set_preference(original, cx));
        }
    }
}

impl SettingsDialog {
    /// Stores the settings and says so. C#: the second half of `OnAcceptingAsync`. The saved `GitPath` of an earlier
    /// version is left as it was.
    fn save(&mut self, editor: &str, cx: &mut Context<Self>) {
        let identity = self.default_identity.identity().cloned();
        let edits = self.identity_edits.clone();
        let theme = self.theme;
        let check_for_updates = self.check_for_updates;
        let offered = self.host.updates.read(cx).is_offered();
        let initial = self.initial_default.clone();
        let editor_text = editor.to_string();
        let removed = std::mem::take(&mut self.removed_trust);
        // What was removed stops working in the running app now, not only after a restart.
        self.host.forget_trust(
            &removed
                .iter()
                .filter(|(kind, ..)| *kind == TrustKind::WindowsAccount)
                .map(|(_, origin, _)| origin.clone())
                .collect::<Vec<_>>(),
            &removed
                .iter()
                .filter(|(kind, ..)| *kind == TrustKind::Certificate)
                .map(|(_, host, port)| (host.clone(), *port))
                .collect::<Vec<_>>(),
            cx,
        );
        self.host.settings.update(cx, |store, cx| {
            store.update_in(cx, |settings| {
                for (kind, host, port) in &removed {
                    match kind {
                        TrustKind::WindowsAccount => settings.forget_windows_sign_in(host),
                        TrustKind::Certificate => settings.forget_trusted_server(host, *port),
                    };
                }
                settings.editor_path = if editor_text.is_empty() { None } else { Some(editor_text.clone()) };
                settings.theme = theme;
                if offered {
                    settings.check_for_updates = check_for_updates;
                }
                if let Some(edits) = &edits {
                    edits.apply_to(settings);
                }
                // A detected identity chosen as the default becomes a profile: the user picked it (not a silent copy).
                if let Some(identity) = &identity
                    && Some(identity) != initial.as_ref()
                    && !settings.author_profiles.contains(identity)
                {
                    settings.author_profiles.push(identity.clone());
                }
                CommitIdentities::set_default(settings, identity.as_ref());
            })
        });
        self.accepted = true;
        self.host
            .operations
            .update(cx, |operations, cx| operations.show_notice(Some("Settings saved".into()), Vec::new(), cx));
    }
}
