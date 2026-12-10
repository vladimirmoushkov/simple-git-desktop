//! Port of `IThemeSource` and `IThemeService` (`Platform/PlatformAdapters.cs`) and of the logic of
//! `Desktop/Platform/ThemeService.cs`.
//!
//! Applies the user's theme choice; with `ThemePreference::System` it follows the OS light/dark preference live.
//! The C# interfaces become one GPUI entity: it has no OS code, because GPUI reports the OS appearance through the
//! window (`window.observe_window_appearance`, `cx.window_appearance()`). `sgd_app::platform::theme_service` feeds
//! that into `set_os_is_dark`; `ThemeChanged` replaces the C# `Changed` event and is emitted once per effective change
//! (and on every change of the preference, as C#'s `Update(force: true)` does).

use gpui::{Context, EventEmitter};

use super::ThemePreference;

/// Emitted when the effective theme (`is_dark`) changed or the preference was set.
pub struct ThemeChanged;

/// C#: `IThemeService` (and `IThemeSource`: `is_dark`).
pub struct ThemeService {
    preference: ThemePreference,
    os_is_dark: bool,
    is_dark: bool,
}

impl EventEmitter<ThemeChanged> for ThemeService {}

impl ThemeService {
    pub fn new(preference: ThemePreference, os_is_dark: bool) -> Self {
        let mut service = Self { preference, os_is_dark, is_dark: false };
        service.is_dark = service.effective_is_dark();
        service
    }

    pub fn preference(&self) -> ThemePreference {
        self.preference
    }

    /// The theme in effect: the preference, or the OS's when the preference is `System`.
    pub fn is_dark(&self) -> bool {
        self.is_dark
    }

    /// What the OS prefers, as last reported.
    pub fn os_is_dark(&self) -> bool {
        self.os_is_dark
    }

    pub fn set_preference(&mut self, preference: ThemePreference, cx: &mut Context<Self>) {
        if self.preference == preference {
            return;
        }
        self.preference = preference;
        self.is_dark = self.effective_is_dark();
        cx.emit(ThemeChanged);
        cx.notify();
    }

    /// The OS appearance changed (or was read for the first time): only matters while the preference is `System`.
    pub fn set_os_is_dark(&mut self, os_is_dark: bool, cx: &mut Context<Self>) {
        self.os_is_dark = os_is_dark;
        let dark = self.effective_is_dark();
        if dark != self.is_dark {
            self.is_dark = dark;
            cx.emit(ThemeChanged);
            cx.notify();
        }
    }

    fn effective_is_dark(&self) -> bool {
        match self.preference {
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
            ThemePreference::System => self.os_is_dark,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{AppContext as _, Entity, TestAppContext};

    use super::*;

    fn counted(service: &Entity<ThemeService>, cx: &mut TestAppContext) -> Rc<Cell<usize>> {
        let changes = Rc::new(Cell::new(0));
        let counter = changes.clone();
        cx.update(|cx| {
            cx.subscribe(service, move |_, _: &ThemeChanged, _| counter.set(counter.get() + 1)).detach();
        });
        changes
    }

    #[gpui::test]
    fn system_follows_the_os_once_per_effective_change(cx: &mut TestAppContext) {
        let service = cx.new(|_| ThemeService::new(ThemePreference::System, false));
        let changes = counted(&service, cx);
        assert!(!service.read_with(cx, |service, _| service.is_dark()));

        service.update(cx, |service, cx| service.set_os_is_dark(true, cx));
        assert!(service.read_with(cx, |service, _| service.is_dark()));
        service.update(cx, |service, cx| service.set_os_is_dark(true, cx));
        cx.run_until_parked();
        assert_eq!(changes.get(), 1);

        service.update(cx, |service, cx| service.set_os_is_dark(false, cx));
        cx.run_until_parked();
        assert_eq!(changes.get(), 2);
    }

    #[gpui::test]
    fn a_chosen_theme_ignores_the_os_and_a_new_choice_always_announces_itself(cx: &mut TestAppContext) {
        let service = cx.new(|_| ThemeService::new(ThemePreference::Dark, false));
        assert!(service.read_with(cx, |service, _| service.is_dark()));
        let changes = counted(&service, cx);

        service.update(cx, |service, cx| service.set_os_is_dark(true, cx));
        service.update(cx, |service, cx| service.set_os_is_dark(false, cx));
        cx.run_until_parked();
        assert_eq!(changes.get(), 0);

        // Same preference: nothing. Another one: announced even when the effective theme stays (C#: force).
        service.update(cx, |service, cx| service.set_preference(ThemePreference::Dark, cx));
        service.update(cx, |service, cx| service.set_preference(ThemePreference::System, cx));
        cx.run_until_parked();
        assert_eq!(changes.get(), 1);
        assert!(!service.read_with(cx, |service, _| service.is_dark()));

        service.update(cx, |service, cx| service.set_preference(ThemePreference::Light, cx));
        cx.run_until_parked();
        assert_eq!(changes.get(), 2);
        assert!(!service.read_with(cx, |service, _| service.is_dark()));
        assert_eq!(service.read_with(cx, |service, _| service.preference()), ThemePreference::Light);
    }
}
