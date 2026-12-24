//! The harness for view tests (`#[sgd_selfcheck_macros::view_test]`): the real window (`Workspace` with every area) over a real shell on a
//! disposable checkout, in a `VisualTestContext`. The view agents' equivalents of the C# self-checks use it.
//!
//! - Git: `common` is sgd_workspace's test harness (`crates/sgd_workspace/tests/common`, included by path): its
//!   module initializer gives this test binary a private Git configuration once, and `Sandbox` makes throwaway
//!   repositories. Never set environment variables in a test.
//! - The shell is built as `app::run` builds it (`attach_settings` included), with temporary settings
//!   (`CheckForUpdates` off), no file watcher, a `ManualClock` (`clock`) and no HTTP client: the update check
//!   never runs.
//! - The test window draws whenever something changed (GPUI's test mode draws dirty windows when effects flush), so
//!   the bounds probes (`views::probe`) are those of the latest frame; `click` presses the middle of a probe.
//!
//! ```ignore
//! #[sgd_selfcheck_macros::view_test]
//! fn the_changes_list_shows_the_files(cx: &mut TestAppContext) {
//!     let sandbox = Sandbox::new("changes_list");
//!     let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
//!     let mut view = ViewHarness::open(cx, &checkout);
//!     view.click("tab:history");
//! }
//! ```

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, Window, point};
use sgd_workspace::commands::CommandRegistry;
use sgd_workspace::platform::fake_probe::FakeProbe;
use sgd_workspace::platform::{FilePicker, OsFamily, OsInfo, ThemePreference, ToolDiscovery};
use sgd_workspace::settings::{ReleaseVersion, SettingsLocation, SettingsStore};
use sgd_workspace::shell::{SettingsOptions, ShellOptions, ShellViewModel};
use sgd_workspace::threading::ManualClock;

use crate::palette::Palette;
use crate::views::probe::UiBounds;
use crate::workspace::Workspace;

#[allow(clippy::all, unused_imports, dead_code)]
#[path = "../../../sgd_workspace/tests/common/pump.rs"]
pub(crate) mod shared;

/// What the view tests and the self-checks take from the harness. Only the Git-free parts of sgd_workspace's harness
/// (the pump and the folder cleanup) come from it; the repositories are made and read by `minigit`, which never starts
/// a Git program, so `--selfcheck` and `--shots` run on a machine without one.
pub mod common {
    pub use super::shared::{drain, pump, try_delete};
    pub use crate::views::minigit::{Sandbox, head, root, run, try_run};
}

pub use common::Sandbox;

/// The window over a disposable checkout.
pub struct ViewHarness {
    pub workspace: Entity<Workspace>,
    pub shell: Entity<ShellViewModel>,
    /// The shell's clock: advance it for the shell's timed waits (debounces, retries).
    pub clock: Arc<ManualClock>,
    pub cx: VisualTestContext,
    /// The Git the shell runs on: always the built-in engine (`cli_attempts` says which programs it was asked to start).
    pub git: sgd_core::Git,
    _settings: Sandbox,
}

impl ViewHarness {
    /// Opens `checkout` in a new window (1270 × 810, light) over the built-in Git engine, and waits until it is open,
    /// its reads have settled and the window has drawn them. No Git program is ever started (a check that wants to be
    /// sure looks at `cli_attempts`).
    pub fn open(cx: &mut TestAppContext, checkout: &Path) -> ViewHarness {
        Self::open_native(cx, checkout)
    }

    /// As [`ViewHarness::open`], over the built-in Git engine: no Git program is ever started (the test checks
    /// `cli_attempts_total`).
    pub fn open_native(cx: &mut TestAppContext, checkout: &Path) -> ViewHarness {
        Self::open_with_git(cx, checkout, sgd_core::Git::native(Vec::new()))
    }

    /// As [`ViewHarness::open`], over `git` (the built-in engine, to see what it does without a Git program).
    pub fn open_with_git(cx: &mut TestAppContext, checkout: &Path, git: sgd_core::Git) -> ViewHarness {
        // (the private configuration first: the engine takes libgit2's search paths once, from the first environment it sees)
        let _ = super::minigit::root();
        let mut harness = Self::build(cx, Some(checkout), git, None);
        let opened = harness.wait_until(|workspace, cx| {
            let controller = workspace.shell().read(cx).workspace().read(cx);
            controller.has_session() && !controller.is_opening()
        });
        assert!(opened, "the checkout did not open");
        harness.settle();
        harness
    }

    /// The window with nothing to open: the welcome view, over the app's own built-in Git engine.
    pub fn open_welcome(cx: &mut TestAppContext) -> ViewHarness {
        let _ = super::minigit::root();
        let mut harness = Self::build(cx, None, sgd_core::Git::native(Vec::new()), None);
        harness.settle();
        harness
    }

    /// As [`ViewHarness::open_welcome`], with `files` for the system's file dialogs.
    pub fn open_welcome_with_files(cx: &mut TestAppContext, files: Rc<dyn FilePicker>) -> ViewHarness {
        let _ = super::minigit::root();
        let mut harness = Self::build(cx, None, sgd_core::Git::native(Vec::new()), Some(files));
        harness.settle();
        harness
    }

    fn build(
        cx: &mut TestAppContext,
        checkout: Option<&Path>,
        git: sgd_core::Git,
        files: Option<Rc<dyn FilePicker>>,
    ) -> ViewHarness {
        let settings_folder = Sandbox::new("view-settings");
        let settings_path = settings_folder.path(&["settings.json"]);
        std::fs::write(&settings_path, r#"{"CheckForUpdates":false}"#).expect("write the test settings");
        let mut settings = SettingsStore::new(SettingsLocation::new(settings_path));
        settings.load();
        cx.update(|cx| {
            cx.set_global(Palette::light());
            crate::text_input::bind_keys(cx);
            crate::views::title_bar::selector::bind_keys(cx);
            crate::workspace::bind_keys(cx);
            crate::controls::bind_keys(cx);
            crate::dialogs::bind_keys(cx);
        });
        let clock = ManualClock::new();
        let shell_git = git.clone();
        let shell = cx.update(|cx| {
            let mut services = crate::platform::create_platform_services(ThemePreference::System, cx);
            if let Some(files) = files {
                services.files = files;
            }
            cx.set_global(crate::dialogs::DialogPlatform { files: services.files.clone() });
            let clock = clock.clone();
            cx.new(|cx| {
                let mut shell = ShellViewModel::new(
                    ShellOptions { git, watcher: None, settings, comparisons: None, os: OsInfo::current(), clock },
                    cx,
                );
                shell.attach_settings(
                    SettingsOptions {
                        platform: services,
                        discovery: Arc::new(ToolDiscovery::new(Arc::new(FakeProbe::new(OsFamily::Windows)))),
                        running: ReleaseVersion::parse(env!("CARGO_PKG_VERSION")),
                        packaged: false,
                    },
                    cx,
                );
                shell
            })
        });
        let checkout = checkout.map(Path::to_path_buf);
        let window_shell = shell.clone();
        let (workspace, visual) =
            cx.add_window_view(move |window, cx| Workspace::new(window_shell, checkout, window, cx));
        // TestWindow defaults to a server frame. Start Linux tests with the requested frame, then
        // exercise compositor-initiated changes explicitly in the title-bar tests.
        #[cfg(target_os = "linux")]
        if crate::views::title_bar::chrome::Chrome::current().shows_caption_buttons() {
            let handle = visual.update(|window, _| window.window_handle());
            visual.simulate_window_decorations_change(handle, gpui::Decorations::Client { tiling: Default::default() });
        }
        let harness =
            ViewHarness { workspace, shell, clock, cx: visual.clone(), git: shell_git, _settings: settings_folder };
        harness.cx.simulate_resize(gpui::size(gpui::px(1270.), gpui::px(810.)));
        harness
    }

    /// Runs the app's tasks and timers until `done` holds (true) or 30 s of real time pass (false).
    pub fn wait_until(&mut self, mut done: impl FnMut(&Workspace, &App) -> bool) -> bool {
        let workspace = self.workspace.clone();
        common::pump(&mut self.cx, move |cx| workspace.read_with(cx, |workspace, cx| done(workspace, cx)))
    }

    /// Waits until no read of the shell is in flight, then lets the window draw.
    pub fn settle(&mut self) {
        common::drain(&mut self.cx, 30);
        assert!(self.wait_until(|workspace, cx| workspace.is_idle(cx)), "the shell did not become idle");
        common::drain(&mut self.cx, 150);
        self.draw();
    }

    /// Draws the window now (it draws by itself after any change; this forces one more frame).
    pub fn draw(&mut self) {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }

    /// Reads the window's state.
    pub fn read<R>(&mut self, f: impl FnOnce(&Workspace, &App) -> R) -> R {
        self.workspace.read_with(&self.cx, |workspace, cx| f(workspace, cx))
    }

    /// Which of the controls `names` (their probes) the focus ring of a button is around.
    pub fn ringed<'a>(&mut self, names: &[&'a str]) -> Option<&'a str> {
        let ring = self.bounds("button:focus-ring")?;
        names.iter().copied().find(|name| {
            self.bounds(name).is_some_and(|control| {
                ring.contains(&control.center()) && ring.size.width < control.size.width + gpui::px(10.)
            })
        })
    }

    /// Presses Tab until a screen reader hears `name` as the focused control (false after 60 presses).
    pub fn tab_to(&mut self, name: &str) -> bool {
        (0..60).any(|_| {
            self.press("tab");
            self.focused_name().as_deref() == Some(name)
        })
    }

    /// The name of the focused control, as a screen reader hears it.
    pub fn focused_name(&mut self) -> Option<String> {
        let tree = crate::controls::a11y::testing::A11yTree::of(&mut self.cx);
        tree.focused().map(|node| node.name().to_string())
    }

    /// The window bounds of the probe `id` in the latest frame, if it was drawn.
    pub fn bounds(&mut self, id: &str) -> Option<Bounds<Pixels>> {
        self.cx.update(|_, cx| UiBounds::of(cx).get(id))
    }

    /// The ids of the drawn probes that start with `prefix` ("unstaged:"), in row order.
    pub fn probes(&mut self, prefix: &str) -> Vec<String> {
        self.cx.update(|_, cx| UiBounds::of(cx).with_prefix(prefix).into_iter().map(|(id, _)| id.to_string()).collect())
    }

    /// Clicks the middle of the probe `id` (left button, no modifiers) and runs what it started.
    pub fn click(&mut self, id: &str) {
        let bounds = self.bounds(id).unwrap_or_else(|| panic!("the probe {id} is not drawn"));
        self.click_point(bounds.center());
    }

    /// Clicks the window at `x`, `y` (logical pixels).
    pub fn click_at(&mut self, x: f32, y: f32) {
        self.click_point(point(gpui::px(x), gpui::px(y)));
    }

    /// The pointer moves there first, as a real one does: GPUI's `on_click` (every `Button`) fires only for an element
    /// that is hovered when the press arrives.
    fn click_point(&mut self, position: gpui::Point<Pixels>) {
        self.cx.simulate_mouse_move(position, None, Modifiers::none());
        self.cx.simulate_click(position, Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Presses keys as GPUI writes them ("f5", "ctrl-shift-b", "down down"); Primary is "ctrl" here and "cmd" on
    /// macOS, see `primary`.
    pub fn press(&mut self, keystrokes: &str) {
        self.cx.simulate_keystrokes(keystrokes);
        self.cx.run_until_parked();
    }

    /// Cancels the next write once `marker` exists, through its token, whether or not the status row offers Cancel for
    /// it. A thread of its own does it: the test executor runs the write on the test's thread, which then waits in a
    /// hook.
    pub fn cancel_write_when(&mut self, marker: std::path::PathBuf) -> (Rc<Cell<bool>>, gpui::Subscription) {
        let operations = self.shell.read_with(&self.cx, |shell, _| shell.operations().clone());
        let found = Rc::new(Cell::new(false));
        let seen = found.clone();
        let subscription = self.cx.update(|_, cx| {
            cx.observe(&operations, move |operations, cx| {
                let write = operations.read(cx).running().iter().find(|op| op.options().exclusive);
                if let Some(write) = write
                    && !seen.replace(true)
                {
                    let (cancel, marker) = (write.cancel_token().clone(), marker.clone());
                    std::thread::spawn(move || {
                        for _ in 0..1500 {
                            if marker.exists() {
                                cancel.cancel();
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                    });
                }
            })
        });
        (found, subscription)
    }

    /// Runs the command `id` as its button or gesture would; false when it could not execute.
    pub fn command(&mut self, id: &str) -> bool {
        let commands = self.shell.read_with(&self.cx, |shell, _| shell.commands().clone());
        let ran = self.cx.update(|window: &mut Window, cx| CommandRegistry::execute(&commands, id, window, cx));
        self.cx.run_until_parked();
        ran
    }

    /// Advances the shell's clock and runs what became due.
    pub fn advance(&mut self, by: Duration) {
        self.clock.advance(by);
        common::drain(&mut self.cx, by.as_millis() as u64);
    }
}

/// The platform's Primary modifier in GPUI's keystroke syntax ("ctrl", or "cmd" on macOS).
pub fn primary() -> &'static str {
    if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }
}
