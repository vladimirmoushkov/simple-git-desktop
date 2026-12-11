//! Port of `Desktop/Platform/PlatformServicesFactory.cs`: builds the adapters for the running OS. Call on the UI
//! thread after the application is created.
//!
//! The C# also passes the window chrome, which comes with the window (see the seam in `PlatformServices`). The HTTP client is deliberately not here: the app's start hands `HttpFetcher` to
//! `UpdateCheck::enable` itself.

use std::rc::Rc;
use std::sync::Arc;

use gpui::App;
use sgd_workspace::platform::{FileWatcher, GitDiscovery, PlatformServices, ThemePreference};

use super::clipboard::GpuiClipboard;
use super::file_picker::GpuiFilePicker;
use super::file_watcher::PlatformFileWatcher;
use super::shell::PlannedShellLauncher;
use super::system_git_discovery::SystemGitDiscovery;
use super::theme_service::new_theme_service;

/// `theme` is the saved theme choice; `git` is the Git discovery (the system's when `None`: the headless checks pass
/// their own). The clipboard and the pickers need no window with GPUI.
pub fn create(theme: ThemePreference, git: Option<Arc<dyn GitDiscovery>>, cx: &mut App) -> PlatformServices {
    let launcher = Arc::new(PlannedShellLauncher::current());
    PlatformServices {
        git: git.unwrap_or_else(|| Arc::new(SystemGitDiscovery::current())),
        shell: launcher.clone(),
        editor: launcher,
        clipboard: Rc::new(GpuiClipboard),
        files: Rc::new(GpuiFilePicker),
        theme: new_theme_service(theme, cx),
        watcher: cfg!(windows).then(|| Arc::new(PlatformFileWatcher) as Arc<dyn FileWatcher>),
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    struct NoGit;

    impl GitDiscovery for NoGit {
        fn find_git(&self) -> Option<String> {
            None
        }
        fn candidates(&self) -> Vec<String> {
            Vec::new()
        }
    }

    #[gpui::test]
    fn the_services_carry_the_given_git_and_the_saved_theme(cx: &mut TestAppContext) {
        let services = cx.update(|cx| create(ThemePreference::Dark, Some(Arc::new(NoGit)), cx));
        assert_eq!(services.git.find_git(), None);
        assert!(services.theme.read_with(cx, |theme, _| theme.is_dark()));
        assert_eq!(services.theme.read_with(cx, |theme, _| theme.preference()), ThemePreference::Dark);
        assert!(services.shell.can_run_in_terminal());
        cx.update(|cx| services.clipboard.set_text("copied", cx)).unwrap();
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("copied"));
    }
}
