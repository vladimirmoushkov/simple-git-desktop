//! Port of the OS side of `Desktop/Platform/ThemeService.cs`.
//!
//! The logic (preference, effective theme, the change event) is `sgd_workspace::platform::ThemeService`, an entity.
//! This module feeds it the OS light/dark preference the way GPUI offers it: `cx.window_appearance()` before a window
//! exists, and `window.appearance()` with `window.observe_window_appearance` once there is one (Windows registry,
//! macOS appearance, the freedesktop portal on Linux, as Avalonia's `PlatformSettings` read them).
//!
//! Note for the window code: `cx.set_window_appearance(Some(..))` (forcing the native chrome's look on macOS) changes
//! what `window_appearance` reports from then on; to keep following the OS, do not force it, or read the OS value
//! before forcing.

use gpui::{App, AppContext as _, Entity, Subscription, Window, WindowAppearance};
use sgd_workspace::platform::{ThemePreference, ThemeService};

/// Dark and vibrant dark are dark.
pub fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

/// The theme service with the saved choice, before any window exists.
pub fn new_theme_service(preference: ThemePreference, cx: &mut App) -> Entity<ThemeService> {
    let os_is_dark = is_dark(cx.window_appearance());
    cx.new(|_| ThemeService::new(preference, os_is_dark))
}

/// Follows the window's appearance from now on (and reads it now). Keep the subscription as long as the window lives.
pub fn follow_os_appearance(service: &Entity<ThemeService>, window: &mut Window, cx: &mut App) -> Subscription {
    let dark = is_dark(window.appearance());
    service.update(cx, |service, cx| service.set_os_is_dark(dark, cx));
    let service = service.clone();
    window.observe_window_appearance(move |window, cx| {
        let dark = is_dark(window.appearance());
        service.update(cx, |service, cx| service.set_os_is_dark(dark, cx));
    })
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn both_dark_appearances_are_dark() {
        assert!(is_dark(WindowAppearance::Dark));
        assert!(is_dark(WindowAppearance::VibrantDark));
        assert!(!is_dark(WindowAppearance::Light));
        assert!(!is_dark(WindowAppearance::VibrantLight));
    }

    #[gpui::test]
    fn the_service_starts_from_the_os_and_a_window_keeps_it_current(cx: &mut TestAppContext) {
        let service = cx.update(|cx| new_theme_service(ThemePreference::System, cx));
        // The test platform is light.
        assert!(!service.read_with(cx, |service, _| service.is_dark()));
        let window = cx.add_empty_window();
        let subscription = window.update(|window, cx| follow_os_appearance(&service, window, cx));
        assert!(!service.read_with(window, |service, _| service.os_is_dark()));
        drop(subscription);
    }
}
