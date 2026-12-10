//! Application start: assets and fonts, colours, the main window.
//!
//! Environment: `SGD_THEME=light|dark` (default: the system appearance), `SGD_WINDOW=<w>x<h>` (default 1270x810).

use std::path::PathBuf;

use gpui::{App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowAppearance, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;

use crate::assets::{self, Assets};
use crate::palette::Palette;
use crate::workspace::Workspace;

const MIN_SIZE: (f32, f32) = (1040., 608.);

fn palette_for(cx: &App) -> Palette {
    match std::env::var("SGD_THEME").ok().as_deref() {
        Some("dark") => Palette::dark(),
        Some("light") => Palette::light(),
        _ => match cx.window_appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Palette::dark(),
            _ => Palette::light(),
        },
    }
}

fn window_size() -> (f32, f32) {
    std::env::var("SGD_WINDOW")
        .ok()
        .and_then(|value| {
            let (w, h) = value.split_once(['x', 'X'])?;
            Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
        })
        .unwrap_or((1270., 810.))
}

/// Starts the app. `repository` is the checkout to open (the first command-line argument).
pub fn run() {
    let repository = std::env::args_os().nth(1).map(PathBuf::from);
    application().with_assets(Assets).run(move |cx: &mut App| {
        crate::bench::init(cx);
        assets::register_fonts(cx);
        cx.set_global(palette_for(cx));
        crate::text_input::bind_keys(cx);
        crate::selector::bind_keys(cx);
        crate::workspace::bind_keys(cx);

        let (width, height) = window_size();
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Simple Git Desktop".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            window_min_size: Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))),
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            window
                .observe_window_appearance(|window, cx| {
                    cx.set_global(palette_for(cx));
                    window.refresh();
                })
                .detach();
            cx.new(|cx| Workspace::new(repository, window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
