//! Git Credential Manager commands. Port of `GitRepository.Credentials.cs`. They run in the process's current
//! directory, like the C# calls (`Environment.CurrentDirectory`).

use crate::Git;
use crate::cancel::{Cancel, invalid_argument};
use crate::parse::lines;
use crate::process::RunOptions;
use anyhow::Result;
use std::path::PathBuf;

fn current_directory() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir())
}

impl Git {
    /// The Git Credential Manager's version (`git credential-manager --version`).
    pub fn credential_manager_version(&self, cancel: &Cancel) -> Result<String> {
        let options = RunOptions { cancel: Some(cancel.clone()), ..Default::default() };
        let result =
            self.run_with(&current_directory(), &["credential-manager".into(), "--version".into()], &options)?;
        result.ensure_success(&[])?;
        Ok(result.output.trim().to_string())
    }

    /// The GitHub accounts the manager knows (`git credential-manager github list --no-ui`; the built-in engine reads
    /// the saved sign-ins itself).
    pub fn list_github_accounts(&self, cancel: &Cancel) -> Result<Vec<String>> {
        if self.is_native() {
            // Read from the sign-in store directly (nothing is started). Signing in and out need the manager and
            // stay unsupported in this mode.
            cancel.check()?;
            return self.saved_github_accounts();
        }
        let args: Vec<String> = ["credential-manager", "github", "list", "--no-ui"].map(String::from).into();
        let options = RunOptions { cancel: Some(cancel.clone()), ..Default::default() };
        let result = self.run_with(&current_directory(), &args, &options)?;
        result.ensure_success(&[])?;
        Ok(lines(&result.output)
            .into_iter()
            .map(str::trim)
            .filter(|account| !account.is_empty())
            .map(String::from)
            .collect())
    }

    /// Signs in to GitHub in the browser (`git credential-manager github login --browser`).
    pub fn sign_in_to_github(&self, cancel: &Cancel) -> Result<()> {
        let args: Vec<String> = ["credential-manager", "github", "login", "--browser"].map(String::from).into();
        let options = RunOptions { write: true, interactive: true, cancel: Some(cancel.clone()), ..Default::default() };
        self.run_with(&current_directory(), &args, &options)?.ensure_success(&[])
    }

    /// Removes an account from the manager (`git credential-manager github logout --no-ui -- <account>`).
    pub fn forget_github_account(&self, account: &str) -> Result<()> {
        if account.trim().is_empty() {
            return Err(invalid_argument("The value cannot be an empty string or composed entirely of whitespace."));
        }
        if self.is_native() {
            // Removed from the sign-in store itself (nothing is started); the person asked for this.
            return self.forget_saved_sign_in("https://github.com/", account);
        }
        let args: Vec<String> =
            ["credential-manager", "github", "logout", "--no-ui", "--", account].map(String::from).into();
        let options = RunOptions { write: true, ..Default::default() };
        self.run_with(&current_directory(), &args, &options)?.ensure_success(&[])
    }
}
