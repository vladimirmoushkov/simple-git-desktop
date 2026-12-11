//! Port of `Commands/SettingsCommands.cs`: settings, remotes, authentication and identities. Handlers: `SettingsFeature`
//! (which also handles `repository.settings`).

use anyhow::Result;

use super::{CommandFlags, CommandRegistry, CommandSpec};

pub const OPEN_SETTINGS: &str = "settings.open";
pub const EDIT_IDENTITIES: &str = "settings.identities";
pub const GITHUB_ACCOUNTS: &str = "settings.githubAccounts";
pub const CONFIGURE_REMOTE: &str = "settings.configureRemote";
pub const COPY_DIAGNOSTICS: &str = "settings.copyDiagnostics";

pub fn register(registry: &mut CommandRegistry) -> Result<()> {
    registry.register(
        CommandSpec::new(OPEN_SETTINGS, "Settings")
            .description("Settings")
            .gesture("Primary+OemComma")
            .icon("IconSettings"),
    )?;
    registry.register(
        CommandSpec::new(EDIT_IDENTITIES, "Edit identities…").description("Edit commit identities").icon("IconUser"),
    )?;
    registry
        .register(CommandSpec::new(GITHUB_ACCOUNTS, "GitHub accounts…").description("Sign in to GitHub accounts"))?;
    registry.register(
        CommandSpec::new(CONFIGURE_REMOTE, "Add remote…")
            .description("Add or edit a remote")
            .flags(CommandFlags::NEEDS_WORKSPACE),
    )?;
    registry.register(
        CommandSpec::new(COPY_DIAGNOSTICS, "Copy diagnostics")
            .description(
                "Copy the app, system and Git versions for a bug report. No names, emails, repository paths or remote URLs.",
            )
            .icon("IconCopy"),
    )?;
    Ok(())
}
