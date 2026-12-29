//! The main window's size, place and maximized state from one start to the next (0.34.3: `MainWindow`'s `RestoreLayout`
//! and `RememberNormalBounds`). The settings entry `Window` keeps the shape of 0.34.3: `X` and `Y` are pixels of the
//! screen, `Width` and `Height` are independent of the scale. `Scale` is one value more, which 0.34.3 passes over: the
//! pixels for one device-independent pixel when the window was closed. GPUI tells no scale before a window exists, so
//! without it `X` and `Y` cannot be turned back into a place.
//!
//! Everything here is in device-independent ("logical") pixels, as GPUI tells windows and screens. The two
//! conversions with the screen's pixels are [`logical_place`] and [`remember`].

use crate::settings::WindowPlacement;
use crate::shell::WindowSizing;

/// The part of a screen that windows may use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenArea {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenArea {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// A window's bounds while it is not maximized, and whether it is maximized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowState {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

/// How the window opens: what it is asked for, and the screen (its index in the list given to [`restore`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opening {
    pub screen: usize,
    pub window: WindowState,
}

/// The point of the title bar that must be on a screen, from the window's corner (0.34.3's).
const TITLE_POINT: (f64, f64) = (40.0, 20.0);
/// No system scales further than this; a value outside is not a scale.
const SCALES: std::ops::RangeInclusive<f64> = 0.5..=16.0;
/// A window that was not moved may be read back this far from where it was asked to be: rounding, and the 2 pixels
/// that GPUI adds on X11.
const SAME_PLACE: f64 = 2.5;
const SAME_SIZE: f64 = 1.0;

fn scale_of(entry: &WindowPlacement) -> Option<f64> {
    entry.scale.filter(|scale| SCALES.contains(scale))
}

/// The entry's place in logical pixels; none for an entry that 0.34.3 wrote (no scale) or that makes no sense.
fn logical_place(entry: &WindowPlacement) -> Option<(f64, f64)> {
    let scale = scale_of(entry)?;
    (entry.x.is_finite() && entry.y.is_finite()).then(|| (entry.x / scale, entry.y / scale))
}

/// How to open the window from the settings entry; `None` opens it as without an entry. `screens` are the screens that
/// are there now, the primary one first. `places` is false where the system neither tells nor takes a window's place
/// (Wayland): only the size and the maximized state count then.
pub fn restore(entry: Option<&WindowPlacement>, screens: &[ScreenArea], places: bool) -> Option<Opening> {
    let entry = entry?;
    let usable = |side: f64| side.is_finite() && side > 0.0;
    if !usable(entry.width) || !usable(entry.height) {
        return None;
    }
    // The size fits the screen, but is never below the minimum.
    let size = |screen: Option<&ScreenArea>| {
        let fit = |wanted: f64, room: Option<f64>, least: f64| wanted.min(room.unwrap_or(wanted)).max(least);
        (
            fit(entry.width, screen.map(|s| s.width), WindowSizing::MINIMUM_WIDTH),
            fit(entry.height, screen.map(|s| s.height), WindowSizing::MINIMUM_HEIGHT),
        )
    };
    let at = |screen: usize, x: f64, y: f64, (width, height): (f64, f64)| Opening {
        screen,
        window: WindowState { x, y, width, height, maximized: entry.maximized },
    };
    if !places {
        return Some(at(0, 0.0, 0.0, size(screens.first())));
    }
    let reached = logical_place(entry).and_then(|(x, y)| {
        let title = screens.iter().position(|s| s.contains(x + TITLE_POINT.0, y + TITLE_POINT.1))?;
        Some((title, x, y))
    });
    let Some((title, x, y)) = reached else {
        let primary = screens.first()?;
        let (width, height) = size(Some(primary));
        let centre = |start: f64, room: f64, side: f64| start + ((room - side) / 2.0).max(0.0);
        return Some(at(
            0,
            centre(primary.x, primary.width, width),
            centre(primary.y, primary.height, height),
            (width, height),
        ));
    };
    // Windows takes a place on the screen that has the window's middle, so that one is named where there is one.
    let (width, height) = size(screens.get(title));
    let middle = screens.iter().position(|s| s.contains(x + width / 2.0, y + height / 2.0));
    let screen = middle.unwrap_or(title);
    let (width, height) = size(screens.get(screen));
    if middle.is_some() && (width, height) == (entry.width, entry.height) {
        return Some(at(screen, x, y, (width, height)));
    }
    // It was made smaller, or most of it was off every screen: inside its screen.
    let area = screens[screen];
    let inside = |wanted: f64, start: f64, room: f64, side: f64| wanted.min(start + room - side).max(start);
    Some(at(screen, inside(x, area.x, area.width, width), inside(y, area.y, area.height, height), (width, height)))
}

/// The entry to save for a window closed as `now` at `scale`. `opened` is what [`restore`] asked for from `entry`: a
/// place or a size that nobody changed keeps the values of the entry, so that rounding never moves a window, and a
/// window brought to another screen for one start goes back when its own screen does.
pub fn remember(
    entry: Option<&WindowPlacement>,
    opened: Option<&WindowState>,
    now: &WindowState,
    scale: f64,
    places: bool,
) -> WindowPlacement {
    let mut saved = WindowPlacement {
        x: (now.x * scale).round(),
        y: (now.y * scale).round(),
        width: now.width.round(),
        height: now.height.round(),
        maximized: now.maximized,
        scale: Some(scale),
    };
    if !places {
        (saved.x, saved.y, saved.scale) = entry.map_or((0.0, 0.0, None), |e| (e.x, e.y, e.scale));
    }
    let (Some(entry), Some(opened)) = (entry, opened) else { return saved };
    let near = |a: f64, b: f64, by: f64| (a - b).abs() <= by;
    if places && near(now.x, opened.x, SAME_PLACE) && near(now.y, opened.y, SAME_PLACE) {
        // An entry without a place of its own gets the one the window was given.
        (saved.x, saved.y, saved.scale) = match logical_place(entry) {
            Some(_) => (entry.x, entry.y, entry.scale),
            None => ((opened.x * scale).round(), (opened.y * scale).round(), Some(scale)),
        };
    }
    if near(now.width, opened.width, SAME_SIZE) && near(now.height, opened.height, SAME_SIZE) {
        (saved.width, saved.height) = (entry.width, entry.height);
    }
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIMARY: ScreenArea = ScreenArea { x: 0.0, y: 0.0, width: 1920.0, height: 1040.0 };
    const LEFT: ScreenArea = ScreenArea { x: -1600.0, y: 0.0, width: 1600.0, height: 900.0 };
    const TINY: ScreenArea = ScreenArea { x: 0.0, y: 0.0, width: 800.0, height: 500.0 };

    fn entry(x: f64, y: f64, width: f64, height: f64, scale: Option<f64>) -> WindowPlacement {
        WindowPlacement { x, y, width, height, maximized: false, scale }
    }

    fn state(x: f64, y: f64, width: f64, height: f64) -> WindowState {
        WindowState { x, y, width, height, maximized: false }
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn a_window_opens_where_it_can_be_reached() {
        let one = Some(1.0);
        let both: &[ScreenArea] = &[PRIMARY, LEFT];
        let alone: &[ScreenArea] = &[PRIMARY];
        let tiny: &[ScreenArea] = &[TINY];
        // The centre of the primary screen for 1200 x 700.
        let centred = (0, state(360.0, 170.0, 1200.0, 700.0));
        let rows: &[(&str, WindowPlacement, &[ScreenArea], Option<(usize, WindowState)>)] = &[
            ("kept", entry(100.0, 80.0, 1200.0, 700.0, one), alone, Some((0, state(100.0, 80.0, 1200.0, 700.0)))),
            (
                "left screen",
                entry(-1500.0, 30.0, 1200.0, 700.0, one),
                both,
                Some((1, state(-1500.0, 30.0, 1200.0, 700.0))),
            ),
            ("that screen is gone", entry(-1500.0, 30.0, 1200.0, 700.0, one), alone, Some(centred)),
            ("title above every screen", entry(100.0, -60.0, 1200.0, 700.0, one), alone, Some(centred)),
            ("far away", entry(5000.0, 5000.0, 1200.0, 700.0, one), both, Some(centred)),
            (
                "a little over the edge stays",
                entry(900.0, 500.0, 1200.0, 700.0, one),
                alone,
                Some((0, state(900.0, 500.0, 1200.0, 700.0))),
            ),
            (
                "mostly off every screen comes in",
                entry(1800.0, 900.0, 1200.0, 700.0, one),
                alone,
                Some((0, state(720.0, 340.0, 1200.0, 700.0))),
            ),
            (
                "the middle is on the other screen",
                entry(-200.0, 30.0, 1200.0, 700.0, one),
                both,
                Some((0, state(-200.0, 30.0, 1200.0, 700.0))),
            ),
            (
                "larger than the screen",
                entry(10.0, 10.0, 3000.0, 2000.0, one),
                alone,
                Some((0, state(0.0, 0.0, 1920.0, 1040.0))),
            ),
            (
                "huge numbers",
                entry(1e300, -1e300, 1e300, 1e300, one),
                alone,
                Some((0, state(0.0, 0.0, 1920.0, 1040.0))),
            ),
            ("tiny screen", entry(0.0, 0.0, 1200.0, 700.0, one), tiny, Some((0, state(0.0, 0.0, 1040.0, 608.0)))),
            (
                "below the minimum",
                entry(100.0, 80.0, 300.0, 200.0, one),
                alone,
                Some((0, state(100.0, 80.0, 1040.0, 608.0))),
            ),
            ("zero", entry(0.0, 0.0, 0.0, 0.0, one), alone, None),
            ("negative", entry(0.0, 0.0, -1200.0, 700.0, one), alone, None),
            ("not a number", entry(0.0, 0.0, f64::NAN, 700.0, one), alone, None),
            ("endless", entry(0.0, 0.0, 1200.0, f64::INFINITY, one), alone, None),
            ("place not a number", entry(f64::NAN, 0.0, 1200.0, 700.0, one), alone, Some(centred)),
            (
                "saved at 100 %",
                entry(100.0, 80.0, 1200.0, 700.0, Some(1.0)),
                alone,
                Some((0, state(100.0, 80.0, 1200.0, 700.0))),
            ),
            (
                "saved at 150 %",
                entry(150.0, 120.0, 1200.0, 700.0, Some(1.5)),
                alone,
                Some((0, state(100.0, 80.0, 1200.0, 700.0))),
            ),
            (
                "saved at 200 %",
                entry(200.0, 160.0, 1200.0, 700.0, Some(2.0)),
                alone,
                Some((0, state(100.0, 80.0, 1200.0, 700.0))),
            ),
            // The screens are as GPUI tells them at today's 100 %, the entry is from 150 %.
            (
                "saved at 150 %, opened at 100 %",
                entry(2700.0, 120.0, 1200.0, 700.0, Some(1.5)),
                alone,
                Some((0, state(720.0, 80.0, 1200.0, 700.0))),
            ),
            ("written by 0.34.3", entry(100.0, 80.0, 1200.0, 700.0, None), alone, Some(centred)),
            ("scale zero", entry(100.0, 80.0, 1200.0, 700.0, Some(0.0)), alone, Some(centred)),
            ("scale negative", entry(100.0, 80.0, 1200.0, 700.0, Some(-1.0)), alone, Some(centred)),
            ("scale not a number", entry(100.0, 80.0, 1200.0, 700.0, Some(f64::NAN)), alone, Some(centred)),
            ("scale endless", entry(100.0, 80.0, 1200.0, 700.0, Some(f64::INFINITY)), alone, Some(centred)),
            ("scale 1e9", entry(100.0, 80.0, 1200.0, 700.0, Some(1e9)), alone, Some(centred)),
            ("no screen told", entry(100.0, 80.0, 1200.0, 700.0, one), &[], None),
        ];
        for (name, entry, screens, expected) in rows {
            let opening = restore(Some(entry), screens, true).map(|o| (o.screen, o.window));
            assert_eq!(opening, *expected, "{name}");
        }
        assert_eq!(restore(None, alone, true), None);
    }

    #[test]
    fn maximized_keeps_the_size_to_go_back_to_and_wayland_takes_only_size_and_state() {
        let maximized = WindowPlacement { maximized: true, ..entry(100.0, 80.0, 1200.0, 700.0, Some(1.0)) };
        let opening = restore(Some(&maximized), &[PRIMARY], true).unwrap();
        assert_eq!(opening.window, WindowState { maximized: true, ..state(100.0, 80.0, 1200.0, 700.0) });
        for screens in [&[PRIMARY][..], &[]] {
            let window = restore(Some(&maximized), screens, false).unwrap().window;
            assert_eq!((window.width, window.height, window.maximized), (1200.0, 700.0, true));
        }
        // What is saved there keeps the place of the entry.
        let opened = restore(Some(&maximized), &[], false).unwrap().window;
        let saved = remember(Some(&maximized), Some(&opened), &state(0.0, 0.0, 1100.0, 650.0), 2.0, false);
        assert_eq!(saved, entry(100.0, 80.0, 1100.0, 650.0, Some(1.0)));
        let first = remember(None, None, &state(0.0, 0.0, 1100.0, 650.0), 2.0, false);
        assert_eq!(first, entry(0.0, 0.0, 1100.0, 650.0, None));
    }

    #[test]
    fn the_entry_holds_pixels_for_the_place_and_logical_sizes() {
        for (scale, x, y) in [(1.0, 100.0, 80.0), (1.5, 150.0, 120.0), (2.0, 200.0, 160.0)] {
            let saved = remember(None, None, &state(100.0, 80.0, 1200.0, 700.0), scale, true);
            assert_eq!(saved, entry(x, y, 1200.0, 700.0, Some(scale)), "{scale}");
            assert_eq!(logical_place(&saved), Some((100.0, 80.0)), "{scale}");
        }
    }

    #[test]
    fn a_window_that_nobody_moved_keeps_its_entry_over_ten_starts() {
        // Read back with the rounding of 150 %, and as X11 may tell it: 2 pixels beside what was asked.
        for (scale, off) in [(1.0, 0.0), (1.0, -2.0), (1.0, 2.0), (1.5, 0.3), (2.0, -1.0)] {
            let first = entry(151.0, 121.0, 1201.0, 701.0, Some(scale));
            let mut saved = first.clone();
            for _ in 0..10 {
                let opened = restore(Some(&saved), &[PRIMARY], true).unwrap().window;
                let now = WindowState { x: opened.x + off, width: opened.width + 0.3, ..opened };
                saved = remember(Some(&saved), Some(&opened), &now, scale, true);
            }
            assert_eq!(saved, first, "{scale} {off}");
        }
    }

    #[test]
    fn what_a_person_changes_is_saved_and_a_borrowed_screen_is_not() {
        // The window's screen is gone: it opens on the primary one.
        let kept = entry(-1500.0, 30.0, 1200.0, 700.0, Some(1.0));
        let opened = restore(Some(&kept), &[PRIMARY], true).unwrap().window;
        assert_eq!(remember(Some(&kept), Some(&opened), &opened, 1.0, true), kept);
        let moved = WindowState { x: 50.0, y: 40.0, ..opened };
        assert_eq!(
            remember(Some(&kept), Some(&opened), &moved, 1.0, true),
            entry(50.0, 40.0, 1200.0, 700.0, Some(1.0))
        );
        let resized = WindowState { width: 1300.0, ..opened };
        assert_eq!(
            remember(Some(&kept), Some(&opened), &resized, 1.0, true),
            entry(-1500.0, 30.0, 1300.0, 700.0, Some(1.0))
        );
        // An entry of 0.34.3 gets a place and a scale at the first close, moved or not; X11 may read it back beside.
        let old = entry(100.0, 80.0, 1200.0, 700.0, None);
        let opened = restore(Some(&old), &[PRIMARY], true).unwrap().window;
        let read_back = WindowState { x: opened.x - 2.0, ..opened };
        let saved = remember(Some(&old), Some(&opened), &read_back, 1.5, true);
        assert_eq!(saved, entry(540.0, 255.0, 1200.0, 700.0, Some(1.5)));
    }
}
