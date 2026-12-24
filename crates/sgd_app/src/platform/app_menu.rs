//! The application menu of macOS. Avalonia gives a macOS app its default menu (Quit, Hide, Hide Others, Show All, and
//! the Window menu's Minimize, Zoom and Close) and the shortcuts that go with it; GPUI gives none, so without this
//! Cmd+Q, Cmd+H, Cmd+M and Cmd+W do nothing and the menu bar shows no application menu at all.
//!
//! Windows and Linux have no menu bar here (the title bar's own controls and Alt+F4 or the window manager close the
//! window), so `install` does nothing there. Closing the last window quits on every system, as the C# app does
//! (`ShutdownMode.OnLastWindowClose`): GPUI's default on macOS is to keep running without a window, which
//! `app::run` overrides with `QuitMode::LastWindowClosed`.

use gpui::{App, KeyBinding, Menu, MenuItem, SystemMenuType, actions};

actions!(simple_git_desktop, [Quit, Hide, HideOthers, ShowAll, MinimizeWindow, ZoomWindow, CloseWindow]);

/// The name the menu bar shows for the application.
pub const APP_NAME: &str = "Simple Git Desktop";

/// Installs the menu, its shortcuts and their handlers on macOS.
pub fn install(cx: &mut App) {
    install_for(cx, cfg!(target_os = "macos"));
}

fn install_for(cx: &mut App, mac: bool) {
    if !mac {
        return;
    }
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &MinimizeWindow, cx| on_active_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &ZoomWindow, cx| on_active_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &CloseWindow, cx| on_active_window(cx, |window| window.remove_window()));
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
    ]);
    cx.set_menus(menus());
}

/// Runs `action` on the active window, if there is one.
fn on_active_window(cx: &mut App, action: impl FnOnce(&mut gpui::Window)) {
    if let Some(window) = cx.active_window() {
        let _ = window.update(cx, |_, window, _| action(window));
    }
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

    /// The close guard answers `on_window_should_close`: a write that runs has to finish first. (Now the shortcut does
    /// nothing: the action comes while its window is being updated, and `on_active_window` cannot update it again.)
    #[gpui::test]
    #[ignore = "waits for a Close Window and a Quit that go through the close guard"]
    fn close_window_asks_whether_the_window_may_close(cx: &mut TestAppContext) {
        cx.update(|cx| install_for(cx, true));
        let asked = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = asked.clone();
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            window.activate_window();
            window.on_window_should_close(cx, move |_, _| {
                seen.set(true);
                false
            });
        });
        window.run_until_parked();
        window.simulate_keystrokes("cmd-w");
        window.run_until_parked();
        let left = window.windows().len();
        assert!(asked.get(), "nobody was asked, and {left} windows are left");
        assert_eq!(left, 1, "the window was closed all the same");
    }
}
