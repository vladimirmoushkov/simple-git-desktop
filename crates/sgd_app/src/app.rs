//! Application start: Zed `ui` set-up and the main window.

use gpui::{App, Bounds, Font, Pixels, WindowBounds, WindowOptions, font, px, size};
use gpui_platform::application;
use theme::{LoadThemes, ThemeSettingsProvider, UiDensity};
use ui::prelude::*;

use crate::palette::Palette;

/// Fonts and sizes for Zed's `ui` components (its typography asks the theme for them).
struct AppFonts {
    ui: Font,
    buffer: Font,
}

impl ThemeSettingsProvider for AppFonts {
    fn ui_font<'a>(&'a self, _cx: &'a App) -> &'a Font {
        &self.ui
    }
    fn buffer_font<'a>(&'a self, _cx: &'a App) -> &'a Font {
        &self.buffer
    }
    fn ui_font_size(&self, _cx: &App) -> Pixels {
        px(13.)
    }
    fn buffer_font_size(&self, _cx: &App) -> Pixels {
        px(12.)
    }
    fn ui_density(&self, _cx: &App) -> UiDensity {
        UiDensity::Default
    }
}

struct Shell {
    traced: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::bench::first_frame(window, cx, self.traced.clone());
        v_flex()
            .size_full()
            .bg(Palette::get(cx).surface_bg)
            .p_4()
            .gap_2()
            .child(Label::new("Simple Git Desktop (GPUI)"))
            .child(Button::new("hello", "Hello from Zed's ui"))
    }
}

pub fn run() {
    application().run(|cx: &mut App| {
        crate::bench::init(cx);
        theme::init(LoadThemes::JustBase, cx);
        cx.set_global(Palette::light());
        theme::set_theme_settings_provider(
            Box::new(AppFonts { ui: font("Segoe UI"), buffer: font("Cascadia Mono") }),
            cx,
        );
        let bounds = Bounds::centered(None, size(px(1270.), px(810.)), cx);
        cx.open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            |_, cx| cx.new(|_| Shell { traced: Default::default() }),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
