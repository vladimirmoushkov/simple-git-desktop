//! Port of `Desktop/Platform/SystemGitDiscovery.cs`.
//!
//! Git discovery per OS through `ToolDiscovery`: Git for Windows locations on Windows; Homebrew
//! (`/opt/homebrew/bin`, `/usr/local/bin`) and the Xcode command-line tools on macOS without triggering their install
//! prompt; PATH and the distribution paths on Linux. `SIMPLE_GIT_DESKTOP_GIT` (diagnostics) overrides it. The Git
//! saved in Settings takes precedence over both (`SavedGitDiscovery`).

use sgd_workspace::platform::{GitDiscovery, ToolDiscovery};

/// C#: `SystemGitDiscovery`.
pub struct SystemGitDiscovery {
    discovery: ToolDiscovery,
}

impl SystemGitDiscovery {
    pub const OVERRIDE_VARIABLE: &'static str = "SIMPLE_GIT_DESKTOP_GIT";

    pub fn new(discovery: ToolDiscovery) -> Self {
        Self { discovery }
    }

    /// Discovery on this machine (C#: the parameterless constructor).
    pub fn current() -> Self {
        Self::new(ToolDiscovery::current())
    }
}

impl GitDiscovery for SystemGitDiscovery {
    fn find_git(&self) -> Option<String> {
        // The environment and the file check go through the probe, as the rest of discovery does; on this machine
        // that is `std::env` and `File.Exists` as in C#, and tests give a fake machine.
        let probe = self.discovery.probe();
        if let Some(configured) = probe.environment(Self::OVERRIDE_VARIABLE).filter(|path| !path.is_empty())
            && probe.file_exists(&configured)
        {
            return Some(configured);
        }
        self.discovery.git_candidates().into_iter().next()
    }

    fn candidates(&self) -> Vec<String> {
        self.discovery.git_candidates()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sgd_workspace::platform::OsFamily;
    use sgd_workspace::platform::fake_probe::FakeProbe;

    use super::*;

    fn discovery(probe: FakeProbe) -> SystemGitDiscovery {
        SystemGitDiscovery::new(ToolDiscovery::new(Arc::new(probe)))
    }

    #[test]
    fn the_first_candidate_is_the_git_and_the_override_beats_it_when_the_file_exists() {
        let probe = FakeProbe::new(OsFamily::Linux)
            .with_files(["/opt/git/bin/git", "/usr/bin/git", "/custom/git"])
            .with_env("PATH", "/opt/git/bin:/usr/bin");
        let plain = discovery(probe.clone());
        assert_eq!(plain.find_git().as_deref(), Some("/opt/git/bin/git"));
        assert_eq!(plain.candidates(), ["/opt/git/bin/git", "/usr/bin/git"]);

        let overridden = discovery(probe.clone().with_env("SIMPLE_GIT_DESKTOP_GIT", "/custom/git"));
        assert_eq!(overridden.find_git().as_deref(), Some("/custom/git"));
        // The override is only a diagnostic: a path that does not exist, or an empty one, is ignored.
        assert_eq!(
            discovery(probe.clone().with_env("SIMPLE_GIT_DESKTOP_GIT", "/gone/git")).find_git().as_deref(),
            Some("/opt/git/bin/git")
        );
        assert_eq!(
            discovery(probe.with_env("SIMPLE_GIT_DESKTOP_GIT", "")).find_git().as_deref(),
            Some("/opt/git/bin/git")
        );
        assert_eq!(discovery(FakeProbe::new(OsFamily::Linux)).find_git(), None);
    }
}
