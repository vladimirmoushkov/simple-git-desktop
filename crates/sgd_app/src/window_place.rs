//! The main window opens with the size, the place and the maximized state it was closed with. The rules and the
//! settings entry are `sgd_workspace::shell::{restore, remember}`; here are GPUI's screens, the window's bounds while
//! it is open, and the save when it closes or the app ends.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Bounds, Context, DisplayId, Entity, Global, Pixels, Window, WindowBounds, WindowId, point, px, size};
use sgd_workspace::settings::{SettingsStore, WindowPlacement};
use sgd_workspace::shell::{Opening, ScreenArea, WindowState, remember, restore};

/// A window manager has a new window on the screen by then.
const SHOWN_AFTER: Duration = Duration::from_millis(500);

/// What is known before the window is made.
pub(crate) struct Start {
    entry: Option<WindowPlacement>,
    opening: Option<Opening>,
    places: bool,
    /// What to open the window with; `None` opens it as without an entry.
    pub(crate) bounds: Option<WindowBounds>,
    pub(crate) display: Option<DisplayId>,
}

/// GPUI's screens, the primary one first.
fn screens(cx: &App) -> (Vec<DisplayId>, Vec<ScreenArea>) {
    let primary = cx.primary_display().map(|display| display.id());
    let mut displays = cx.displays();
    displays.sort_by_key(|display| Some(display.id()) != primary);
    displays
        .iter()
        .map(|display| {
            let area = display.visible_bounds();
            let area = ScreenArea {
                x: f64::from(f32::from(area.origin.x)),
                y: f64::from(f32::from(area.origin.y)),
                width: f64::from(f32::from(area.size.width)),
                height: f64::from(f32::from(area.size.height)),
            };
            (display.id(), area)
        })
        .unzip()
}

pub(crate) fn start(entry: Option<WindowPlacement>, cx: &App) -> Start {
    // Wayland neither tells a window's place nor takes one.
    let places = cx.compositor_name() != "Wayland";
    let (ids, areas) = screens(cx);
    let opening = restore(entry.as_ref(), &areas, places);
    let bounds = opening.map(|opening| {
        let window = opening.window;
        let mut x = window.x;
        // GPUI 0.3 makes an X11 window 2 pixels to the right of the place it is asked for, so it is asked for 2 pixels
        // to the left. The pixels per logical pixel are those of the entry: GPUI tells none before a window exists.
        if cx.compositor_name() == "X11" {
            let scale = entry.as_ref().and_then(|entry| entry.scale);
            x -= 2.0 / scale.filter(|scale| scale.is_finite() && *scale >= 0.5).unwrap_or(1.0);
        }
        let bounds = Bounds::new(
            point(px(x as f32), px(window.y as f32)),
            size(px(window.width as f32), px(window.height as f32)),
        );
        if window.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) }
    });
    let display = opening.and_then(|opening| ids.get(opening.screen).copied());
    Start { entry, opening, places, bounds, display }
}

fn state(bounds: Bounds<Pixels>, maximized: bool) -> WindowState {
    WindowState {
        x: f64::from(f32::from(bounds.origin.x)),
        y: f64::from(f32::from(bounds.origin.y)),
        width: f64::from(f32::from(bounds.size.width)),
        height: f64::from(f32::from(bounds.size.height)),
        maximized,
    }
}

struct Keeper {
    window: WindowId,
    settings: Entity<SettingsStore>,
    entry: Option<WindowPlacement>,
    opened: Option<WindowState>,
    places: bool,
    /// The last bounds while not maximized or full screen, and whether it is maximized now.
    normal: WindowState,
    /// The ones before them: a system may tell the maximized size before it says that the window is maximized.
    previous: WindowState,
    scale: f64,
}

struct Kept(Rc<RefCell<Keeper>>);

impl Global for Kept {}

/// Keeps `window`'s place for the next start: from now on, and saved when it closes or the app ends.
pub(crate) fn keep<V: 'static>(
    view: &Entity<V>,
    start: Start,
    settings: Entity<SettingsStore>,
    window: &mut Window,
    cx: &mut App,
) {
    let opened = start.opening.map(|opening| opening.window);
    let normal = opened.unwrap_or_else(|| state(window.bounds(), false));
    let keeper = Rc::new(RefCell::new(Keeper {
        window: window.window_handle().window_id(),
        settings,
        entry: start.entry,
        opened,
        places: start.places,
        normal,
        previous: normal,
        scale: f64::from(window.scale_factor()),
    }));
    cx.set_global(Kept(keeper.clone()));
    view.update(cx, |_, cx: &mut Context<V>| {
        cx.observe_window_bounds(window, |_, window, cx| note(window, cx)).detach();
        if normal.maximized {
            // X11 drops the request made while the window is not yet on the screen, so it is made once more.
            cx.spawn_in(window, async move |_, cx| {
                cx.background_executor().timer(SHOWN_AFTER).await;
                cx.update(|window, _| {
                    if !window.is_maximized() {
                        window.zoom_window();
                    }
                })
                .ok();
            })
            .detach();
        }
    });
    let id = window.window_handle().window_id();
    let closed = keeper.clone();
    cx.on_window_closed(move |cx, window| {
        if window == id {
            save(&closed, cx);
        }
    })
    .detach();
    cx.on_app_quit(move |cx| {
        save(&keeper, cx);
        async {}
    })
    .detach();
}

/// Takes what the window is now: after it moved or changed its size, and before it closes.
pub(crate) fn note(window: &mut Window, cx: &mut App) {
    let Some(keeper) = cx.try_global::<Kept>().map(|kept| kept.0.clone()) else { return };
    let mut keeper = keeper.borrow_mut();
    if keeper.window != window.window_handle().window_id() || window.is_fullscreen() {
        return;
    }
    keeper.scale = f64::from(window.scale_factor());
    let told = window.window_bounds();
    let live = window.bounds();
    if window.is_maximized() {
        // Windows and Wayland tell the bounds to go back to; X11 and macOS tell the maximized ones.
        match told {
            WindowBounds::Maximized(back) if back.size != live.size => keeper.normal = state(back, true),
            _ => {
                let size = state(live, true);
                if (keeper.normal.width, keeper.normal.height) == (size.width, size.height) {
                    keeper.normal = keeper.previous;
                }
                keeper.normal.maximized = true;
            }
        }
    } else {
        keeper.previous = keeper.normal;
        keeper.normal = state(told.get_bounds(), false);
    }
}

fn save(keeper: &Rc<RefCell<Keeper>>, cx: &mut App) {
    let (settings, placement) = {
        let keeper = keeper.borrow();
        let placement =
            remember(keeper.entry.as_ref(), keeper.opened.as_ref(), &keeper.normal, keeper.scale, keeper.places);
        (keeper.settings.clone(), placement)
    };
    settings.update(cx, |store, _| store.save_window(placement));
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, IntoElement, Render, TestAppContext, div};
    use sgd_workspace::settings::SettingsLocation;

    use super::*;

    struct Empty;

    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn the_size_a_window_is_closed_with_is_the_size_it_opens_with(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let location = SettingsLocation::new(folder.path().join("settings.json"));
        let settings = cx.new(|_| {
            let mut store = SettingsStore::new(location.clone());
            store.load();
            store
        });
        let begin = cx.update(|cx| start(None, cx));
        assert!(begin.bounds.is_none(), "without an entry the window opens as before");
        let (view, cx) = cx.add_window_view(|_, _| Empty);
        let store = settings.clone();
        cx.update(|window, cx| keep(&view, begin, store, window, cx));
        cx.simulate_resize(size(px(1234.), px(700.)));
        // Another window of the app saved meanwhile.
        let mut other = SettingsStore::new(location.clone());
        other.load();
        other.update(|s| s.sidebar_width = Some(333.0));
        other.flush();
        let handle = cx.update(|window, _| window.window_handle());
        let cx: &mut TestAppContext = cx;
        cx.update_window(handle, |_, window, cx| {
            note(window, cx);
            window.remove_window();
        })
        .ok();
        cx.run_until_parked();

        let mut read = SettingsStore::new(location);
        let read = read.load().clone();
        let entry = read.window.expect("the entry is saved");
        assert_eq!((entry.width, entry.height, entry.maximized), (1234.0, 700.0, false));
        assert_eq!(read.sidebar_width, Some(333.0), "what the other window saved stays");
        let again = cx.update(|cx| start(Some(entry), cx));
        let bounds = again.bounds.expect("the entry is used").get_bounds();
        assert_eq!(bounds.size, size(px(1234.), px(700.)));
    }
}
