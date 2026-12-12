//! A window with only the comparison pane, for capturing the diff without the shell.
//!
//! `diff_demo <checkout> <path> [--commit <id>] [--index] [--untracked] [--old <old path>]`
//! Environment: `SGD_THEME=dark`, `SGD_LAYOUT=unified|split|stacked`. Timings go to `diff_demo.log` in the current
//! folder (the capture tool's `--cwd`).

use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use gpui::{
    App, Bounds, Context, Entity, Font, Pixels, Render, Window, WindowBounds, WindowOptions, div, font, prelude::*, px,
    size,
};
use gpui_platform::application;
use sgd_app::comparison::{self, ComparisonEvent, ComparisonPane, Layout};
use sgd_app::palette::Palette;
use sgd_core::{DiffKind, DiffRequest, Git};
use sgd_workspace::comparison::ComparisonService;
use sgd_workspace::workflow::ComparisonWorkflow;
use theme::{LoadThemes, ThemeSettingsProvider, UiDensity};

struct DemoFonts {
    ui: Font,
    buffer: Font,
}

impl ThemeSettingsProvider for DemoFonts {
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

struct Demo {
    pane: Entity<ComparisonPane>,
}

impl Render for Demo {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().font_family("Segoe UI").text_size(px(13.0)).child(self.pane.clone())
    }
}

fn log(line: &str) {
    eprintln!("{line}");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open("diff_demo.log") {
        let _ = writeln!(file, "{line}");
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let checkout = PathBuf::from(args.next().expect("checkout"));
    let path = args.next().expect("path");
    let mut kind = DiffKind::Worktree;
    let mut commit = None;
    let mut old_path = None;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--commit" => {
                kind = DiffKind::Commit;
                commit = args.next();
            }
            "--index" => kind = DiffKind::Index,
            "--untracked" => kind = DiffKind::Untracked,
            "--old" => old_path = args.next(),
            other => panic!("unknown argument {other}"),
        }
    }
    let dark = std::env::var("SGD_THEME").is_ok_and(|v| v.eq_ignore_ascii_case("dark"));
    let layout = match std::env::var("SGD_LAYOUT").as_deref() {
        Ok("unified") => Layout::Unified,
        Ok("stacked") => Layout::Stacked,
        _ => Layout::Split,
    };

    application().run(move |cx: &mut App| {
        theme::init(LoadThemes::JustBase, cx);
        cx.set_global(if dark { Palette::dark() } else { Palette::light() });
        theme::set_theme_settings_provider(
            Box::new(DemoFonts { ui: font("Segoe UI"), buffer: font("JetBrains Mono") }),
            cx,
        );
        comparison::init(cx);

        let git = Git::find().expect("git");
        let location = git.open(&checkout).expect("open");
        let bounds = Bounds::centered(None, size(px(1270.), px(810.)), cx);
        let started = Instant::now();
        cx.open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            move |_, cx| {
                let workflow =
                    cx.new(|cx| ComparisonWorkflow::new(std::sync::Arc::new(ComparisonService::default()), "", cx));
                let pane = cx.new(|cx| ComparisonPane::new(workflow.clone(), cx));
                cx.subscribe(&pane, move |pane, event: &ComparisonEvent, cx| match event {
                    ComparisonEvent::Shown { request, rows } => {
                        let t = pane.read(cx).last_timings(cx);
                        log(&format!(
                            "shown {} rows={} after {:.1} ms (git+parse {:.1} ms, build {:.1} ms, cached {})",
                            request.path,
                            rows,
                            started.elapsed().as_secs_f64() * 1000.0,
                            t.read_ms,
                            t.build_ms,
                            t.from_cache
                        ))
                    }
                    ComparisonEvent::Complete { request } => log(&format!(
                        "complete {} after {:.1} ms (idle {}, rows {:?})",
                        request.path,
                        started.elapsed().as_secs_f64() * 1000.0,
                        pane.read(cx).is_idle(cx),
                        pane.read(cx).document_rows(cx)
                    )),
                    ComparisonEvent::ViewportChanged => log("viewport changed"),
                    ComparisonEvent::Failed { request, message } => log(&format!("failed {}: {message}", request.path)),
                })
                .detach();
                pane.update(cx, |pane, cx| pane.set_layout(layout, cx));
                let request = DiffRequest {
                    directory: location.command_directory().clone(),
                    path,
                    old_path,
                    kind,
                    commit,
                    parent: None,
                    ignore_whitespace: false,
                    full_context: false,
                };
                workflow.update(cx, |workflow, cx| workflow.show(git, location, request, None, None, cx));
                cx.new(|_| Demo { pane })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
