//! Port of `Platform/GitRequirement.cs`.
//!
//! The app needs the user's Git. What it says when none was found, and where to get Git, per OS: the Welcome view's
//! notice and the error of any action that needs Git.

use super::OsFamily;

/// C#: `GitRequirement`.
pub struct GitRequirement;

impl GitRequirement {
    pub const MINIMUM_VERSION: &'static str = "2.36";

    /// The git-scm.com download page for the OS.
    pub fn download_page(os: OsFamily) -> &'static str {
        match os {
            OsFamily::Windows => "https://git-scm.com/downloads/win",
            OsFamily::MacOs => "https://git-scm.com/downloads/mac",
            OsFamily::Linux => "https://git-scm.com/downloads/linux",
        }
    }

    /// "Git for Windows" on Windows, else "Git".
    pub fn git_name(os: OsFamily) -> &'static str {
        if os == OsFamily::Windows { "Git for Windows" } else { "Git" }
    }

    /// The error of an action that needs Git when none was found.
    pub fn not_found(os: OsFamily) -> String {
        format!(
            "Git was not found. Simple Git Desktop needs {} {} or later: install it from git-scm.com, then try again.",
            Self::git_name(os),
            Self::MINIMUM_VERSION
        )
    }

    /// The Welcome view's notice when no Git was found.
    pub fn notice(os: OsFamily) -> String {
        format!(
            "Simple Git Desktop works through Git, and no Git was found on this computer. Install {} {} or later, then choose Check again.",
            Self::git_name(os),
            Self::MINIMUM_VERSION
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // C#: GitMissingTests (the GitRequirement text).
    #[test]
    fn the_requirement_names_git_per_os() {
        assert_eq!(GitRequirement::download_page(OsFamily::Windows), "https://git-scm.com/downloads/win");
        assert_eq!(GitRequirement::download_page(OsFamily::MacOs), "https://git-scm.com/downloads/mac");
        assert_eq!(GitRequirement::download_page(OsFamily::Linux), "https://git-scm.com/downloads/linux");
        assert!(GitRequirement::not_found(OsFamily::Windows).contains("Git for Windows 2.36 or later"));
        assert!(GitRequirement::not_found(OsFamily::Linux).contains("git-scm.com"));
        assert!(GitRequirement::notice(OsFamily::MacOs).contains("Check again"));
        assert!(!GitRequirement::notice(OsFamily::Linux).contains("Git for Windows"));
    }
}
