//! The application menu of macOS. Avalonia gives a macOS app its default menu (Quit, Hide, Hide Others, Show All, and
//! the Window menu's Minimize, Zoom and Close) and the shortcuts that go with it; GPUI gives none, so without this
//! Cmd+Q, Cmd+H, Cmd+M and Cmd+W do nothing and the menu bar shows no application menu at all.
//!
//! Windows and Linux have no menu bar here (the title bar's own controls and Alt+F4 or the window manager close the
//! window), so `install` does nothing there. Closing the last window quits on every system, as the C# app does
//! (`ShutdownMode.OnLastWindowClose`): GPUI's default on macOS is to keep running without a window, which
//! `app::run` overrides with `QuitMode::LastWindowClosed`.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{AnyWindowHandle, App, Global, KeyBinding, Menu, MenuItem, SystemMenuType, Window, WindowId, actions};

actions!(simple_git_desktop, [Quit, Hide, HideOthers, ShowAll, MinimizeWindow, ZoomWindow, CloseWindow]);

/// The name the menu bar shows for the application.
pub const APP_NAME: &str = "Simple Git Desktop";

type MayClose = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

/// What each window answers when it is asked to close (its close guard).
#[derive(Default)]
struct CloseGuards(HashMap<WindowId, MayClose>);

impl Global for CloseGuards {}

/// Close Window and Quit ask `may_close` before they close `window`, as its own close button does. (GPUI doesn't ask
/// `on_window_should_close` for a window that the app closes itself.)
pub fn guard_window(window: &Window, cx: &mut App, may_close: impl Fn(&mut Window, &mut App) -> bool + 'static) {
    let id = window.window_handle().window_id();
    cx.default_global::<CloseGuards>().0.insert(id, Rc::new(may_close));
}

fn close(window: AnyWindowHandle, cx: &mut App) {
    let may_close = cx.try_global::<CloseGuards>().and_then(|guards| guards.0.get(&window.window_id()).cloned());
    let _ = window.update(cx, |_, window, cx| {
        if may_close.is_none_or(|ask| ask(window, cx)) {
            window.remove_window();
        }
    });
}

/// Every window is asked. The app ends with the last one (`QuitMode::LastWindowClosed`), so a window that has to finish a
/// write first ends it afterwards.
pub(crate) fn quit(cx: &mut App) {
    let windows = cx.windows();
    if windows.is_empty() {
        cx.quit();
    }
    for window in windows {
        close(window, cx);
    }
}

/// Installs the menu, its shortcuts and their handlers on macOS.
pub fn install(cx: &mut App) {
    install_for(cx, cfg!(target_os = "macos"));
}

fn install_for(cx: &mut App, mac: bool) {
    if !mac {
        return;
    }
    // (deferred: an action comes while its window is being updated, and that window cannot be updated again until then)
    cx.on_action(|_: &Quit, cx| cx.defer(quit));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &MinimizeWindow, cx| {
        on_active_window(cx, |window, cx| {
            let _ = window.update(cx, |_, window, _| window.minimize_window());
        })
    });
    cx.on_action(|_: &ZoomWindow, cx| {
        on_active_window(cx, |window, cx| {
            let _ = window.update(cx, |_, window, _| window.zoom_window());
        })
    });
    cx.on_action(|_: &CloseWindow, cx| cx.defer(close_active));
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
    ]);
    cx.set_menus(menus());
}

pub(crate) fn close_active(cx: &mut App) {
    if let Some(window) = cx.active_window() {
        close(window, cx);
    }
}

/// Runs `action` on the active window, if there is one.
fn on_active_window(cx: &mut App, action: impl FnOnce(AnyWindowHandle, &mut App) + 'static) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            action(window, cx);
        }
    });
}

fn menus() -> Vec<Menu> {
    vec![
        Menu::new(APP_NAME).items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(format!("Hide {APP_NAME}"), Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action(format!("Quit {APP_NAME}"), Quit),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", MinimizeWindow),
            MenuItem::action("Zoom", ZoomWindow),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use gpui::{OwnedMenuItem, TestAppContext};

    use super::*;

    fn item_names(cx: &mut TestAppContext) -> Vec<(String, Vec<String>)> {
        cx.update(|cx| {
            cx.get_menus()
                .unwrap_or_default()
                .into_iter()
                .map(|menu| {
                    let names = menu
                        .items
                        .iter()
                        .filter_map(|item| match item {
                            OwnedMenuItem::Action { name, .. } => Some(name.clone()),
                            OwnedMenuItem::SystemMenu(system) => Some(system.name.to_string()),
                            _ => None,
                        })
                        .collect();
                    (menu.name.to_string(), names)
                })
                .collect()
        })
    }

    #[gpui::test]
    fn other_systems_get_no_menu(cx: &mut TestAppContext) {
        cx.update(|cx| install_for(cx, false));
        assert!(item_names(cx).is_empty());
    }

    #[gpui::test]
    fn macos_gets_the_application_and_window_menus(cx: &mut TestAppContext) {
        cx.update(|cx| install_for(cx, true));
        assert_eq!(
            item_names(cx),
            [
                (
                    "Simple Git Desktop".to_string(),
                    ["Services", "Hide Simple Git Desktop", "Hide Others", "Show All", "Quit Simple Git Desktop"]
                        .map(String::from)
                        .to_vec()
                ),
                ("Window".to_string(), ["Minimize", "Zoom", "Close Window"].map(String::from).to_vec()),
            ]
        );
    }

    #[gpui::test]
    fn the_shortcuts_reach_the_actions(cx: &mut TestAppContext) {
        cx.update(|cx| install_for(cx, true));
        let window = cx.add_empty_window();
        for (keys, action) in [
            ("cmd-q", "simple_git_desktop::Quit"),
            ("cmd-h", "simple_git_desktop::Hide"),
            ("alt-cmd-h", "simple_git_desktop::HideOthers"),
            ("cmd-m", "simple_git_desktop::MinimizeWindow"),
            ("cmd-w", "simple_git_desktop::CloseWindow"),
        ] {
            let keystroke = gpui::Keystroke::parse(keys).unwrap();
            let bound = window.update(|_, cx| {
                cx.all_bindings_for_input(std::slice::from_ref(&keystroke))
                    .iter()
                    .any(|binding| binding.action().name() == action)
            });
            assert!(bound, "{keys} is not bound to {action}");
        }
    }

    /// Cmd+W and Cmd+Q ask the window's guard: one that says no stays, one that says yes is closed.
    #[gpui::test]
    fn close_window_and_quit_ask_whether_the_window_may_close(cx: &mut TestAppContext) {
        cx.update(|cx| install_for(cx, true));
        for keys in ["cmd-w", "cmd-q"] {
            let asked = Rc::new(std::cell::Cell::new(0));
            let may = Rc::new(std::cell::Cell::new(false));
            let (seen, answer) = (asked.clone(), may.clone());
            let window = cx.add_empty_window();
            window.update(|window, cx| {
                window.activate_window();
                guard_window(window, cx, move |_, _| {
                    seen.set(seen.get() + 1);
                    answer.get()
                });
            });
            window.run_until_parked();
            window.simulate_keystrokes(keys);
            window.run_until_parked();
            assert_eq!((asked.get(), window.windows().len()), (1, 1), "{keys}");
            may.set(true);
            window.simulate_keystrokes(keys);
            window.run_until_parked();
            assert_eq!((asked.get(), window.windows().len()), (2, 0), "{keys}");
        }
    }
}
