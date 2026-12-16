//! `--shots <dir> --area <name>`: renders an area's states to PNG files, in light and dark, at 1270 × 810 and at the
//! minimum window 1040 × 608 (C#: `ShotRunner`, `*Shots.cs`). It also replaces the development hooks
//! `SGD_SHOW_DIALOG`, `SGD_RUN_COMMAND` and `SGD_STATUS_DEMO`: a scene opens a sample dialog, runs a command or puts
//! the status row into a state (`dialogs::samples`, `views::status_bar::demo`) and takes a shot.
//!
//! **How it renders.** GPUI's test platform draws nothing on Windows (it has no renderer there; on macOS and Linux
//! it can, but only through a Metal or Vulkan device that CI does not promise), so the renders use the real platform
//! with windows that are never shown: `WindowOptions { show: false, focus: false }`. The window is drawn by
//! `Window::draw` and read back from the GPU by `Window::render_to_image` (Direct3D 11 on Windows, Metal on macOS;
//! GPUI at this pin has no such read-back for a Linux window, so `--shots` reports that and exits with 2 there). A
//! hidden window never appears on the desktop, in the task bar or in a capture of the screen. The renders have the
//! real fonts and icons, at the machine's display scale (named in the output; the C# renders at 1.0, 1.5 and 2.0).
//!
//! Input is posted to the window's own event path (`Window::dispatch_event`), as the view tests do, never to the
//! system, so nothing here moves the user's pointer or takes their focus. Settings are temporary, Git has a private
//! configuration, and the repositories are disposable fixtures (`fixture`) that are deleted afterwards.

mod fixture;
mod scenes;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use gpui::InputEvent as _;
use gpui::{
    App, AppContext as _, AsyncApp, Bounds, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, QuitMode, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use gpui_platform::application;
use sgd_workspace::commands::CommandRegistry;
use sgd_workspace::settings::{SettingsLocation, SettingsStore};

use super::AREAS;
use super::isolation::Isolation;
use crate::assets::Assets;
use crate::cli::Headless;
use crate::palette::Palette;
use crate::views::probe::UiBounds;
use crate::workspace::{Tab, Workspace};

use scenes::{Scene, Step};

/// The window sizes of every render: the C# app's, the minimum window and the default one.
const SIZES: [(f32, f32); 2] = [(1270., 810.), (1040., 608.)];
const THEMES: [&str; 2] = ["light", "dark"];

/// The areas `--shots` knows: the self-check areas, and the ones that only render.
pub const SHOT_AREAS: [&str; 10] =
    ["shell", "header", "changes", "history", "cherrypick", "settings", "stash", "submodules", "sync", "speedup"];

/// A render that takes longer than this in total is stopped: something is waiting for a window that never draws.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(20 * 60);

pub fn run(directory: &Path, options: &Headless) -> i32 {
    let area = options.area.as_str();
    let areas: Vec<&str> = if area == "all" {
        SHOT_AREAS.to_vec()
    } else if SHOT_AREAS.contains(&area) {
        vec![area]
    } else {
        eprintln!("Unknown area \u{201c}{area}\u{201d}. Use one of: {} (or all).", SHOT_AREAS.join(", "));
        return 2;
    };
    if options.repository.is_some() || options.large.is_some() {
        eprintln!("--repo and --large are not supported: the renders use their own disposable repositories.");
        return 2;
    }
    if cfg!(not(any(windows, target_os = "macos"))) {
        eprintln!(
            "--shots is not available on this system: GPUI at this pin cannot read a Linux window back as an image. \
             Use the Windows or macOS build, or capture a window with a tool of the desktop."
        );
        return 2;
    }
    let _ = AREAS;
    if let Err(error) = std::fs::create_dir_all(directory) {
        eprintln!("The folder {} cannot be made: {error}", directory.display());
        return 2;
    }
    let isolation = match Isolation::enter() {
        Ok(isolation) => isolation,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    start_watchdog();
    let outcome = Rc::new(RefCell::new(Outcome::default()));
    let jobs: Vec<(&'static str, Vec<Scene>)> =
        areas.iter().map(|area| (scenes::area_name(area), scenes::of_area(area))).collect();
    let directory = directory.to_path_buf();
    let result = outcome.clone();
    application().with_assets(Assets).with_quit_mode(QuitMode::Explicit).run(move |cx: &mut App| {
        crate::app::init_globals(cx);
        let result = result.clone();
        cx.spawn(async move |cx| {
            let drive = drive(&directory, jobs, &result, cx).await;
            if let Err(error) = drive {
                result.borrow_mut().failures.push(format!("{error:#}"));
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    drop(isolation);
    let outcome = outcome.borrow();
    println!("--- {} renders written, {} failed", outcome.written, outcome.failures.len());
    for failure in &outcome.failures {
        println!("FAIL  {failure}");
    }
    i32::from(!outcome.failures.is_empty() || outcome.written == 0)
}

#[derive(Default)]
struct Outcome {
    written: usize,
    failures: Vec<String>,
}

/// A thread that ends the process when the run takes far too long (a window that never draws would hang it).
fn start_watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(TOTAL_TIMEOUT);
        println!("FAIL  --shots did not finish in {} minutes", TOTAL_TIMEOUT.as_secs() / 60);
        std::process::exit(1);
    });
}

async fn drive(
    directory: &Path,
    jobs: Vec<(&'static str, Vec<Scene>)>,
    outcome: &Rc<RefCell<Outcome>>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let started = Instant::now();
    // One fixture per kind, made when an area needs it.
    let mut fixtures: Vec<(scenes::FixtureKind, fixture::Fixture)> = Vec::new();
    for (area, area_scenes) in jobs {
        for scene in area_scenes {
            let checkout = match scene.fixture {
                None => None,
                Some(kind) => {
                    if !fixtures.iter().any(|(k, _)| *k == kind) {
                        fixtures.push((kind, scenes::make_fixture(kind)));
                    }
                    fixtures.iter().find(|(k, _)| *k == kind).map(|(_, fixture)| fixture.checkout.clone())
                }
            };
            for theme in THEMES {
                for (width, height) in SIZES {
                    let name = format!("{area}-{}-{theme}-{width}x{height}", scene.name);
                    match render(&scene, checkout.as_deref(), theme, (width, height), directory, &name, cx).await {
                        Ok(files) => {
                            outcome.borrow_mut().written += files.len();
                            for file in files {
                                println!("wrote {}", file.display());
                            }
                        }
                        Err(error) => {
                            println!("FAIL  {name}: {error:#}");
                            outcome.borrow_mut().failures.push(format!("{name}: {error:#}"));
                        }
                    }
                }
            }
        }
    }
    println!("done in {:.1} s", started.elapsed().as_secs_f64());
    Ok(())
}

/// Opens a window for the scene, runs its steps and returns the files its shots wrote.
async fn render(
    scene: &Scene,
    checkout: Option<&Path>,
    theme: &str,
    (width, height): (f32, f32),
    directory: &Path,
    name: &str,
    cx: &mut AsyncApp,
) -> Result<Vec<PathBuf>> {
    let checkout = checkout.map(Path::to_path_buf);
    let dark = theme == "dark";
    cx.update(|cx| cx.set_global(if dark { Palette::dark() } else { Palette::light() }));
    let mut settings = SettingsStore::new(SettingsLocation::resolve());
    settings.load();
    if scene.name == "trust" {
        // The Settings render of the trust section: approvals and a certificate, written to the disposable settings.
        settings.update(|settings| {
            settings.approve_windows_sign_in("https://tfs.internal.example.com");
            settings.approve_windows_sign_in("http://git.corp.example.com:8080");
            settings.trust_server(
                "git.internal.example.com",
                8443,
                "AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89:AB:CD:EF:01:23:45:67:89",
            );
        });
    }
    let chrome = crate::views::title_bar::chrome::Chrome::current();
    let bounds = Bounds { origin: point(px(0.), px(0.)), size: size(px(width), px(height)) };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(1040.), px(608.))),
        // Never shown, never focused: the render reads the window back from the GPU.
        show: false,
        focus: false,
        ..chrome.options()
    };
    let handle: WindowHandle<Workspace> = cx
        .open_window(options, move |window, cx| {
            // A scene with a fixture checkout renders over the test tooling's command Git (the fixtures' other lanes
            // are not native yet); the scenes without one (Welcome, Settings) use the app's own built-in engine.
            let git = if checkout.is_some() {
                sgd_core::Git::find().unwrap_or_else(|_| sgd_core::Git::native(Vec::new()))
            } else {
                sgd_core::Git::native(Vec::new())
            };
            let (shell, _theme) = crate::app::build_shell_with_git(settings, None, git, cx);
            cx.new(|cx| Workspace::new(shell, checkout, window, cx))
        })
        .await?;
    let result = match fit_window(handle, (width, height), cx).await {
        Ok(()) => run_steps(scene, handle, directory, name, cx).await,
        Err(error) => Err(error),
    };
    // The window goes either way, so a failed scene leaves nothing open.
    in_window(handle, cx, |window, _| window.remove_window()).ok();
    result
}

/// A window that is never shown keeps the platform's default size (Windows applies the requested bounds only when it
/// is shown), so the size is set after it opens and waited for.
async fn fit_window(handle: WindowHandle<Workspace>, (width, height): (f32, f32), cx: &mut AsyncApp) -> Result<()> {
    let wanted = size(px(width), px(height));
    in_window(handle, cx, move |window, _| window.resize(wanted))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (now, scale) = in_window(handle, cx, |window, _| (window.viewport_size(), window.scale_factor()))?;
        if (now.width - wanted.width).abs() < px(1.) && (now.height - wanted.height).abs() < px(1.) {
            SCALE.with(|shown| {
                if !shown.replace(true) {
                    println!("display scale {scale}: the renders are {}x{} pixels", width * scale, height * scale);
                }
            });
            return Ok(());
        }
        if Instant::now() > deadline {
            // A display smaller than the requested size (a CI runner's 1024 × 768 screen) limits the window: render
            // what fits and say so, as the renders still show that drawing works. Any other mismatch is an error.
            if now.width <= wanted.width && now.height <= wanted.height && now.width > px(0.) && now.height > px(0.) {
                println!(
                    "WARN  the display limits the window to {:?}; rendered at that size instead of {width}x{height}",
                    now
                );
                return Ok(());
            }
            bail!("the window is {:?} after being resized to {width}x{height}", now);
        }
        sleep(cx, 25).await;
    }
}

thread_local! {
    static SCALE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

async fn run_steps(
    scene: &Scene,
    handle: WindowHandle<Workspace>,
    directory: &Path,
    name: &str,
    cx: &mut AsyncApp,
) -> Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    if scene.fixture.is_some() {
        wait_until_open(handle, cx).await?;
    }
    settle(handle, cx).await?;
    // The shell is read once: operations on the window below go through `update_window`, which does not lease the
    // root view (drawing and the handlers it runs update the `Workspace`, and GPUI forbids a nested update of it).
    let shell = handle.read_with(cx, |workspace, _| workspace.shell().clone())?;
    for step in &scene.steps {
        match step {
            Step::Command(id) => {
                let commands = shell.read_with(cx, |shell, _| shell.commands().clone());
                let ran = in_window(handle, cx, |window, cx| CommandRegistry::execute(&commands, id, window, cx))?;
                if !ran {
                    bail!("the command {id} did not run");
                }
            }
            Step::Sample(sample) => {
                if !cx.update(|cx| crate::dialogs::samples::show(sample, &shell, cx)) {
                    bail!("no sample dialog named {sample}");
                }
            }
            Step::Status(state) => {
                let applied = cx.update(|cx| {
                    let operations = shell.read(cx).operations().clone();
                    crate::views::status_bar::demo::apply(state, &operations, cx)
                });
                if !applied {
                    bail!("no status state named {state}");
                }
            }
            Step::Message(text) => cx.update(|cx| {
                let composer = shell.read(cx).composer().clone();
                composer.update(cx, |composer, cx| composer.set_message(text, cx));
            }),
            Step::Tab(tab) => {
                let id = match tab {
                    Tab::Changes => sgd_workspace::commands::workspace_commands::SHOW_CHANGES,
                    Tab::History => sgd_workspace::commands::workspace_commands::SHOW_HISTORY,
                };
                let commands = shell.read_with(cx, |shell, _| shell.commands().clone());
                in_window(handle, cx, |window, cx| CommandRegistry::execute(&commands, id, window, cx))?;
            }
            Step::Keys(keys) => {
                for keystroke in keys.split_whitespace() {
                    let keystroke = Keystroke::parse(keystroke).map_err(|error| anyhow!("{keystroke}: {error}"))?;
                    in_window(handle, cx, |window, cx| window.dispatch_keystroke(keystroke, cx))?;
                }
            }
            Step::Press(probe) => {
                let position = probe_center(handle, probe, cx).await?;
                pointer(handle, position, false, cx)?;
                in_window(handle, cx, |window, cx| {
                    let event = MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        modifiers: Modifiers::none(),
                        click_count: 1,
                        first_mouse: false,
                    };
                    window.dispatch_event(event.to_platform_input(), cx);
                })?;
            }
            Step::Click(probe) | Step::Hover(probe) | Step::Expect(probe) => {
                let position = probe_center(handle, probe, cx).await?;
                if !matches!(step, Step::Expect(_)) {
                    pointer(handle, position, matches!(step, Step::Click(_)), cx)?;
                    // A hidden window has no frame pump to update the hovered hitbox.
                    if matches!(step, Step::Hover(_)) {
                        in_window(handle, cx, |window, cx| {
                            window.refresh();
                            window.draw(cx).clear(cx);
                        })?;
                        pointer(handle, position, false, cx)?;
                    }
                }
            }
            Step::Wait(milliseconds) => sleep(cx, *milliseconds).await,
            Step::Shot(shot) => {
                settle(handle, cx).await?;
                let suffix = if shot.is_empty() { String::new() } else { format!("-{shot}") };
                let file = directory.join(format!("{name}{suffix}.png"));
                capture(handle, &file, cx)?;
                written.push(file);
            }
        }
        // What the step started (a dialog opening, a list reading) is drawn before the next step.
        settle(handle, cx).await?;
    }
    Ok(written)
}

/// Runs `f` on the window without leasing its root view.
fn in_window<R>(
    handle: WindowHandle<Workspace>,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut gpui::Window, &mut App) -> R,
) -> Result<R> {
    cx.update_window(handle.into(), |_, window, cx| f(window, cx))
}

async fn probe_center(
    handle: WindowHandle<Workspace>,
    probe: &str,
    cx: &mut AsyncApp,
) -> Result<gpui::Point<gpui::Pixels>> {
    // A window that is never shown draws only when asked: draw until the probe has its place.
    let deadline = Instant::now() + Duration::from_secs(10);
    let position = loop {
        in_window(handle, cx, |window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })?;
        if let Some(bounds) = cx.update(|cx| UiBounds::of(cx).get(probe)) {
            break bounds.center();
        }
        if Instant::now() > deadline {
            bail!("the probe {probe} is not drawn");
        }
        sleep(cx, 50).await;
    };
    Ok(position)
}

// Send events only to this hidden window. GPUI requires a move before a click.
fn pointer(
    handle: WindowHandle<Workspace>,
    position: gpui::Point<gpui::Pixels>,
    click: bool,
    cx: &mut AsyncApp,
) -> Result<()> {
    let events = [
        MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::none() }.to_platform_input(),
        MouseDownEvent {
            button: MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }
        .to_platform_input(),
        MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::none(), click_count: 1 }
            .to_platform_input(),
    ];
    for event in events.into_iter().take(if click { 3 } else { 1 }) {
        in_window(handle, cx, move |window, cx| {
            let event: PlatformInput = event;
            window.dispatch_event(event, cx);
        })?;
    }
    Ok(())
}

async fn sleep(cx: &mut AsyncApp, milliseconds: u64) {
    cx.background_executor().timer(Duration::from_millis(milliseconds)).await;
}

async fn wait_until_open(handle: WindowHandle<Workspace>, cx: &mut AsyncApp) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let open = handle.read_with(cx, |workspace, cx| {
            let controller = workspace.shell().read(cx).workspace().read(cx);
            controller.has_session() && !controller.is_opening()
        })?;
        if open {
            return Ok(());
        }
        if Instant::now() > deadline {
            bail!("the checkout did not open in 60 s");
        }
        sleep(cx, 25).await;
    }
}

/// Waits until no read of the shell is in flight, then gives the window two frames' time to draw what arrived.
async fn settle(handle: WindowHandle<Workspace>, cx: &mut AsyncApp) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let idle = handle.read_with(cx, |workspace, cx| {
            workspace.is_idle(cx)
                && [workspace.changes_comparison(), workspace.history_comparison(), workspace.stash_comparison()]
                    .into_iter()
                    .flatten()
                    .all(|pane| pane.read(cx).is_idle(cx))
        })?;
        if idle {
            break;
        }
        if Instant::now() > deadline {
            bail!("the window did not become idle in 60 s");
        }
        sleep(cx, 25).await;
    }
    sleep(cx, 150).await;
    Ok(())
}

/// Draws the window's latest state and writes it as a PNG.
fn capture(handle: WindowHandle<Workspace>, file: &Path, cx: &mut AsyncApp) -> Result<()> {
    let image = in_window(handle, cx, |window, cx| {
        window.refresh();
        let clear = window.draw(cx);
        let image = window.render_to_image();
        clear.clear(cx);
        image
    })??;
    image.save(file).with_context(|| format!("write {}", file.display()))?;
    Ok(())
}
