//! The accounts that are saved for GitHub. Port of `GitRepository.Credentials.cs`, which asks Git Credential Manager; here
//! the sign-in store is read and written, and nothing is started.

use crate::Git;
use crate::cancel::{Cancel, invalid_argument};
use anyhow::Result;

impl Git {
    /// The names of the accounts that are saved for GitHub (what `git credential-manager github list --no-ui` prints).
    pub fn list_github_accounts(&self, cancel: &Cancel) -> Result<Vec<String>> {
        cancel.check()?;
        self.saved_github_accounts()
    }

    /// Removes the saved sign-in of an account (`git credential-manager github logout --no-ui -- <account>`).
    pub fn forget_github_account(&self, account: &str) -> Result<()> {
        if account.trim().is_empty() {
            return Err(invalid_argument("The value cannot be an empty string or composed entirely of whitespace."));
        }
        // (the person asked for this)
        self.forget_saved_sign_in("https://github.com/", account)
    }
}
