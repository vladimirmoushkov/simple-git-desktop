//! Application start: assets and fonts, colours, the main window. Port of `Desktop/Program.cs` and `App.axaml.cs`:
//! the start-up read begins before GPUI, the settings load on the main thread meanwhile, and the window hosts the
//! shell (`sgd_workspace::shell::ShellViewModel`).
//!
//! Environment: `SGD_THEME=light|dark` overrides the saved theme, `SGD_WINDOW=<w>x<h>` (default 1270x810; the window
//! of such a run takes nothing from the settings and keeps nothing there, `window_place`).
//! The renders of dialogs and states are `--shots` (`selfcheck::shots`), not environment variables.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Bounds, QuitMode, TaskExt as _, WindowBounds, WindowOptions, px, size};
use gpui_platform::application;
use sgd_workspace::platform::{OsInfo, PackagedApp, ThemeChanged, ThemeService, ToolDiscovery};
use sgd_workspace::settings::{ReleaseVersion, SettingsLocation, SettingsStore};
use sgd_workspace::shell::{SettingsOptions, ShellOptions, ShellViewModel};
use sgd_workspace::workflow::StartupRead;

use crate::assets::{self, Assets};
use crate::dialogs::DialogPlatform;
use crate::palette::Palette;
use crate::platform::{UreqFetcher, create_platform_services};
use crate::workspace::Workspace;

const MIN_SIZE: (f32, f32) = (1040., 608.);

/// The display server the app starts in, on Linux.
///
/// Prefer X11 when both displays are set, matching the previous desktop edition. Native Wayland
/// remains available with SIMPLE_GIT_DESKTOP_WAYLAND=1, or automatically in a Wayland-only session.
#[cfg(target_os = "linux")]
fn graphical_environment() -> gpui::WindowingRequest {
    gpui::WindowingRequest::Windowed(preferred_environment(
        std::env::var("SIMPLE_GIT_DESKTOP_WAYLAND").is_ok_and(|value| value == "1"),
        &gpui::GraphicalEnvironment::detect(),
    ))
}

/// The environment [`preferred_environment`] decides on; split out so the choice is testable.
///
/// The names it drops become `None`, so the request never carries an empty display name (which
/// the platform would read as "no display server" anyway, but only by luck).
#[cfg(target_os = "linux")]
fn preferred_environment(wayland_override: bool, detected: &gpui::GraphicalEnvironment) -> gpui::GraphicalEnvironment {
    let is_set = |value: &Option<std::ffi::OsString>| value.as_ref().is_some_and(|display| !display.is_empty());
    let has_wayland = is_set(&detected.wayland_display);
    let has_x11 = is_set(&detected.x11_display);
    // Wayland when the override asks for it and it exists, or when X11 does not; X11 otherwise.
    let want_wayland = has_wayland && (wayland_override || !has_x11);
    let want_x11 = has_x11 && !want_wayland;
    gpui::GraphicalEnvironment {
        wayland_display: want_wayland.then(|| detected.wayland_display.clone()).flatten(),
        x11_display: want_x11.then(|| detected.x11_display.clone()).flatten(),
        ..detected.clone()
    }
}

fn theme_override() -> Option<bool> {
    match std::env::var("SGD_THEME").ok().as_deref() {
        Some("dark") => Some(true),
        Some("light") => Some(false),
        _ => None,
    }
}

fn palette(dark: bool) -> Palette {
    if dark { Palette::dark() } else { Palette::light() }
}

/// Initialize before the first frame and follow the saved choice, live previews and cancellations.
/// A preference change can leave the effective colors unchanged, e.g. System to Light on a light OS.
fn follow_theme(theme: &gpui::Entity<ThemeService>, forced_dark: Option<bool>, cx: &mut App) {
    if let Some(dark) = forced_dark {
        cx.set_global(palette(dark));
        return;
    }
    cx.set_global(palette(theme.read(cx).is_dark()));
    cx.subscribe(theme, |theme, _: &ThemeChanged, cx| {
        let dark = theme.read(cx).is_dark();
        if dark != Palette::get(cx).is_dark {
            cx.set_global(palette(dark));
            cx.refresh_windows();
        }
    })
    .detach();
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
/// Diagnostics: with `SGD_LOG` set to a folder, GPUI's and the app's log (debug and above) goes to
/// `gpui-<process id>.log` there. Off otherwise.
struct FileLog(std::sync::Mutex<std::fs::File>);
impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Debug
    }
    fn log(&self, r: &log::Record) {
        use std::io::Write;
        if self.enabled(r.metadata()) {
            let utc = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            let _ = writeln!(self.0.lock().unwrap(), "{utc:.1} {} {} {}", r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}

/// What every start sets up before a window opens: the embedded fonts, the colours and the key bindings. The headless
/// renders (`selfcheck::shots`) call it too.
pub fn init_globals(cx: &mut App) {
    assets::register_fonts(cx);
    let dark = theme_override().unwrap_or_else(|| crate::platform::theme_service::is_dark(cx.window_appearance()));
    cx.set_global(palette(dark));
    crate::text_input::bind_keys(cx);
    crate::views::title_bar::selector::bind_keys(cx);
    crate::workspace::bind_keys(cx);
    crate::controls::bind_keys(cx);
    crate::dialogs::bind_keys(cx);
}

/// C#: `App.OnFrameworkInitializationCompleted`. The adapters for this OS (the saved theme choice, the system's Git
/// discovery), then the shell with the watcher and the built-in Git engine.
pub fn build_shell(
    settings: SettingsStore,
    startup: Option<Arc<StartupRead>>,
    git: sgd_core::Git,
    cx: &mut App,
) -> (gpui::Entity<ShellViewModel>, gpui::Entity<ThemeService>) {
    build_shell_with_git(settings, startup, git, cx)
}

/// The shell over `git`: the app's own (`Git::native`), or, for the renders of scenes that need a command Git for their
/// fixtures, a test-tooling one.
pub(crate) fn build_shell_with_git(
    settings: SettingsStore,
    startup: Option<Arc<StartupRead>>,
    git: sgd_core::Git,
    cx: &mut App,
) -> (gpui::Entity<ShellViewModel>, gpui::Entity<ThemeService>) {
    let services = create_platform_services(settings.current().theme, cx);
    let theme = services.theme.clone();
    cx.set_global(DialogPlatform { files: services.files.clone() });
    let shell = cx.new(|cx| {
        let mut shell = ShellViewModel::new(
            ShellOptions {
                git,
                watcher: services.watcher.clone(),
                settings,
                comparisons: None,
                os: OsInfo::current(),
                clock: Arc::new(sgd_workspace::threading::SystemClock),
            },
            cx,
        );
        // The settings feature (its commands and dialogs, the update check, the header's actions) before `start`,
        // which opens the repository.
        shell.attach_settings(
            SettingsOptions {
                platform: services.clone(),
                discovery: Arc::new(ToolDiscovery::current()),
                running: ReleaseVersion::parse(env!("CARGO_PKG_VERSION")),
                packaged: PackagedApp::is_packaged(),
            },
            cx,
        );
        shell.report_failed_saves(cx);
        if let Some(startup) = startup {
            shell.use_startup_read(startup, cx);
        }
        shell
    });
    (shell, theme)
}

pub fn run() {
    if let Some(dir) = std::env::var_os("SGD_LOG")
        && let Ok(file) =
            std::fs::File::create(std::path::Path::new(&dir).join(format!("gpui-{}.log", std::process::id())))
    {
        let _ = log::set_boxed_logger(Box::new(FileLog(std::sync::Mutex::new(file))));
        log::set_max_level(log::LevelFilter::Debug);
    }
    let repository = std::env::args_os().nth(1).map(PathBuf::from);
    let location = SettingsLocation::resolve();
    // Headless commands never enter this function. Bench runs need an independent process
    // and isolated profile for every sample.
    let instance = if sgd_trace::enabled() {
        None
    } else {
        match crate::platform::instance::Instance::acquire(&location.file, repository.as_deref()) {
            Ok(Some(owner)) => Some(owner),
            Ok(None) => return,
            Err(error) => {
                log::warn!("Could not register this launch for window reuse: {error}");
                None
            }
        }
    };
    // The first status read starts before GPUI and the window (C#: `StartupRead`).
    // One built-in engine for the whole app: the startup read, the controller and the session share it.
    let git = sgd_core::Git::native(Vec::new());
    // The person's own ssh program asks its questions through this program (`main` answers it first of all).
    if let Some(program) = question_helper(PackagedApp::is_packaged(), std::env::current_exe().ok()) {
        git.set_ssh_question_helper(&program);
    }
    let startup = repository.as_deref().map(|path| Arc::new(StartupRead::start(path, git.clone())));
    // The settings load meanwhile (C#: on a thread of its own; the store is not `Send` here, and the file is small).
    let mut settings = SettingsStore::new(location);
    settings.load();
    // Without a path the start opens the first remembered checkout that still exists (not in a bench run, which measures
    // what it was told to open).
    let startup = startup.or_else(|| {
        if sgd_trace::enabled() {
            return None;
        }
        StartupRead::first_remembered(&settings.current().recent, git.clone()).map(Arc::new)
    });
    // The servers the person approved for the Windows account in an earlier run (the engine keeps them in memory only).
    sgd_workspace::signin::adapter::restore_windows_accounts(&git, &settings.current().windows_sign_in_origins());
    // The certificates the person trusted (host, port, fingerprint): the same.
    sgd_workspace::signin::adapter::restore_trusted_certificates(&git, &settings.current().trusted_servers);
    // The window opens where it was closed. The bench and a run with a window size of its own do not take part.
    let keeps_place = !sgd_trace::enabled() && std::env::var_os("SGD_WINDOW").is_none();
    let entry = settings.current().window.clone().filter(|_| keeps_place);
    // Closing the last window quits on every system (GPUI keeps a macOS app running by default; Avalonia's
    // `ShutdownMode.OnLastWindowClose` did not).
    let app = application();
    #[cfg(target_os = "linux")]
    let app = app.with_windowing(graphical_environment());
    app.with_assets(Assets).with_quit_mode(QuitMode::LastWindowClosed).run(move |cx: &mut App| {
        crate::bench::init(cx);
        crate::platform::app_menu::install(cx);
        init_globals(cx);

        let (width, height) = window_size();
        let centred = Bounds::centered(None, size(px(width), px(height)), cx);
        let place = crate::window_place::start(entry, cx);
        // The title row over the system's frame: per OS (`views::title_bar::chrome`, C#: `WindowChrome`).
        let chrome = crate::views::title_bar::chrome::Chrome::current();
        let options = WindowOptions {
            window_bounds: Some(place.bounds.unwrap_or(WindowBounds::Windowed(centred))),
            display_id: place.display,
            window_min_size: Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))),
            // Linux: the Wayland application ID and the X11 window class, which the desktop entry's `StartupWMClass`
            // names so the launcher groups the window under the app's icon (the entry is `simple-git-desktop.desktop`).
            app_id: Some("simple-git-desktop".into()),
            ..chrome.options()
        };
        cx.open_window(options, move |window, cx| {
            // C#: `App.OnFrameworkInitializationCompleted`. The adapters for this OS (the saved theme choice, the
            // built-in Git engine), then the shell with the watcher it carries.
            if let Some(owner) = instance {
                owner.attach(window, cx);
            }
            let (shell, theme) = build_shell(settings, startup, git, cx);
            // The OS appearance feeds the theme service (which the settings' choice may override), and the palette
            // follows the service: a change redraws every window.
            crate::platform::theme_service::follow_os_appearance(&theme, window, cx).detach();
            follow_theme(&theme, theme_override(), cx);
            // The update check is the app's only network access besides Git: only this start hands it the HTTP
            // client (never the bench, the tests or the renders).
            if !sgd_trace::enabled()
                && let Some(updates) = shell.read(cx).updates().cloned()
            {
                updates.update(cx, |updates, cx| updates.enable(Arc::new(UreqFetcher), cx));
            }
            let store = shell.read(cx).settings().clone();
            let workspace = cx.new(|cx| Workspace::new(shell, repository, window, cx));
            if keeps_place {
                crate::window_place::keep(&workspace, place, store, window, cx);
            }
            sgd_workspace::latency::set_main_window(window);
            crate::bench::start(&workspace, window, cx);
            if let Some(log) = std::env::var_os("SGD_EVENT_LOG") {
                log_events(&workspace, std::path::PathBuf::from(log), cx);
            }
            workspace
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// `SGD_EVENT_LOG=<file>`: appends every `ShellEvent` with its time since the window opened and the bounds the bench
/// would click, to check the timing hooks without the bench.
fn log_events(workspace: &gpui::Entity<Workspace>, path: std::path::PathBuf, cx: &mut App) {
    use std::io::Write;
    let start = std::time::Instant::now();
    cx.subscribe(workspace, move |workspace, event: &crate::workspace::ShellEvent, cx| {
        let bounds = crate::kit::UiBounds::of(cx);
        let rect = |id: &str| bounds.get(id).map(|b| format!("{b:?}")).unwrap_or_else(|| "-".into());
        let (tab, idle) = {
            let workspace = workspace.read(cx);
            (workspace.current_tab(cx), workspace.is_idle(cx))
        };
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(
                file,
                "{:>7.1} ms {event:?} tab={tab:?} idle={idle} tab:history={} unstaged:0={} commit:0={} file:0={}",
                start.elapsed().as_secs_f64() * 1000.0,
                rect("tab:history"),
                rect("unstaged:0"),
                rect("commit:0"),
                rect("file:0"),
            );
        }
    })
    .detach();
}

#[cfg(test)]
mod theme_tests {
    use super::{Palette, ThemeService, follow_theme};
    use gpui::{AppContext as _, TestAppContext};
    use sgd_workspace::platform::ThemePreference;

    #[gpui::test]
    fn the_palette_applies_a_saved_theme_and_tracks_preview_cancel_and_os_changes(cx: &mut TestAppContext) {
        let theme = cx.new(|_| ThemeService::new(ThemePreference::Dark, false));
        cx.update(|cx| follow_theme(&theme, None, cx));
        assert!(cx.update(|cx| Palette::get(cx).is_dark));

        theme.update(cx, |theme, cx| theme.set_preference(ThemePreference::System, cx));
        cx.run_until_parked();
        assert!(!cx.update(|cx| Palette::get(cx).is_dark));

        theme.update(cx, |theme, cx| theme.set_preference(ThemePreference::Dark, cx));
        cx.run_until_parked();
        assert!(cx.update(|cx| Palette::get(cx).is_dark));

        theme.update(cx, |theme, cx| theme.set_preference(ThemePreference::System, cx));
        cx.run_until_parked();
        assert!(!cx.update(|cx| Palette::get(cx).is_dark));

        theme.update(cx, |theme, cx| theme.set_os_is_dark(true, cx));
        cx.run_until_parked();
        assert!(cx.update(|cx| Palette::get(cx).is_dark));
    }

    #[gpui::test]
    fn a_forced_palette_stays_in_effect_during_preference_changes(cx: &mut TestAppContext) {
        let theme = cx.new(|_| ThemeService::new(ThemePreference::Dark, false));
        cx.update(|cx| follow_theme(&theme, Some(false), cx));
        assert!(!cx.update(|cx| Palette::get(cx).is_dark));
        theme.update(cx, |theme, cx| theme.set_preference(ThemePreference::Light, cx));
        theme.update(cx, |theme, cx| theme.set_preference(ThemePreference::Dark, cx));
        cx.run_until_parked();
        assert!(!cx.update(|cx| Palette::get(cx).is_dark));
    }
}

/// The program an ssh program may ask its questions through. The Store edition names none, so ssh is kept from asking there:
/// nobody has tried yet whether ssh may start a program inside the package.
fn question_helper(is_packaged: bool, this_program: Option<PathBuf>) -> Option<PathBuf> {
    this_program.filter(|_| !is_packaged)
}

#[cfg(test)]
mod question_helper_tests {
    use super::{PathBuf, question_helper};

    #[test]
    fn the_store_edition_names_no_helper_for_the_questions_of_ssh() {
        let program = PathBuf::from("app");
        assert_eq!(question_helper(false, Some(program.clone())), Some(program.clone()));
        assert_eq!(question_helper(true, Some(program)), None);
        assert_eq!(question_helper(false, None), None);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::preferred_environment;

    fn env(wayland: Option<&str>, x11: Option<&str>) -> gpui::GraphicalEnvironment {
        gpui::GraphicalEnvironment {
            wayland_display: wayland.map(std::ffi::OsString::from),
            x11_display: x11.map(std::ffi::OsString::from),
            ..Default::default()
        }
    }

    fn named(environment: &gpui::GraphicalEnvironment) -> (&str, &str) {
        (
            environment.wayland_display.as_deref().and_then(|d| d.to_str()).unwrap_or("-"),
            environment.x11_display.as_deref().and_then(|d| d.to_str()).unwrap_or("-"),
        )
    }

    #[test]
    fn x11_wins_when_both_exist() {
        let chosen = preferred_environment(false, &env(Some("wayland-0"), Some(":0")));
        assert_eq!(named(&chosen), ("-", ":0"));
    }

    #[test]
    fn wayland_when_no_x11() {
        let chosen = preferred_environment(false, &env(Some("wayland-0"), None));
        assert_eq!(named(&chosen), ("wayland-0", "-"));
    }

    #[test]
    fn override_forces_wayland_when_it_exists() {
        let chosen = preferred_environment(true, &env(Some("wayland-0"), Some(":0")));
        assert_eq!(named(&chosen), ("wayland-0", "-"));
    }

    #[test]
    fn override_without_wayland_stays_on_x11() {
        let chosen = preferred_environment(true, &env(None, Some(":0")));
        assert_eq!(named(&chosen), ("-", ":0"));
    }

    #[test]
    fn empty_display_names_count_as_absent() {
        let chosen = preferred_environment(false, &env(Some(""), Some("")));
        assert_eq!(named(&chosen), ("-", "-"));
    }
}
