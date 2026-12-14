//! One ordinary window per settings profile and one window per explicit checkout directory.
//! Claim the launch before reading a checkout, so even simultaneous Explorer launches agree.
//! A destination is fixed for the lifetime of a window, independent of the selected branch.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as native;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as native;

pub(crate) struct Instance(native::Instance);

fn normalized(path: &Path) -> PathBuf {
    // Resolve links and aliases for existing directories. Missing paths still belong to the
    // normal open-checkout flow, where the user gets the specific Git error.
    let full = path.canonicalize().or_else(|_| std::path::absolute(path)).unwrap_or_else(|_| path.to_owned());
    #[cfg(windows)]
    let full = PathBuf::from(full.as_os_str().to_string_lossy().to_lowercase());
    full
}

fn key(profile: &Path, checkout: Option<&Path>) -> u64 {
    let mut hash = DefaultHasher::new();
    // The settings file and even its directory may not exist on the first launch.
    // Use the stable absolute profile name both before and after the first save.
    #[cfg(windows)]
    let profile = PathBuf::from(profile.as_os_str().to_string_lossy().replace('/', "\\").to_lowercase());
    profile.hash(&mut hash);
    checkout.map(normalized).hash(&mut hash);
    #[cfg(target_os = "linux")]
    {
        std::env::var_os("DISPLAY").hash(&mut hash);
        std::env::var_os("WAYLAND_DISPLAY").hash(&mut hash);
    }
    hash.finish()
}

impl Instance {
    /// None means the launch was routed to an existing window.
    pub(crate) fn acquire(profile: &Path, checkout: Option<&Path>) -> io::Result<Option<Self>> {
        native::Instance::acquire(key(profile, checkout)).map(|owner| owner.map(Self))
    }

    pub(crate) fn attach(mut self, window: &mut gpui::Window, cx: &mut gpui::App) {
        self.0.attach(window, cx);
        let id = window.window_handle().window_id();
        let mut owner = Some(self);
        // Keep ownership through a deferred close while a Git write finishes.
        cx.on_window_closed(move |_, closed| {
            if closed == id {
                drop(owner.take());
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_explicit_windows_are_independent_and_directory_aliases_match() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let settings = base.join("settings.json");
        let a = base.join("a");
        let b = base.join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let ordinary = key(&settings, None);
        let explicit = key(&settings, Some(&a));
        assert_ne!(ordinary, explicit);
        assert_ne!(explicit, key(&settings, Some(&b)));
        assert_eq!(explicit, key(&settings, Some(&b.join("../a/."))));
        assert_ne!(ordinary, key(&base.join("other.json"), None));
        std::fs::write(&settings, "{}").unwrap();
        assert_eq!(ordinary, key(&settings, None));
        #[cfg(windows)]
        assert_eq!(explicit, key(&settings, Some(&base.join("A"))));
    }
}
