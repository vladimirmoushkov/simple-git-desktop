//! Bench driver (lead-owned; one file for every system, see `win32`): trace contract v1 for `simplegit-bench`, mirroring the C# app's
//! `Desktop/Bench/BenchDriver*.cs` (same scenarios, steps, waits, action names and event fields) with real input
//! posted to the window as Win32 messages, as the C# `InputInjector` does. Everything is a no-op unless the runner
//! traces this process (`sgd_trace::enabled()`).
//!
//! Times. GPUI on Windows draws and presents a frame inside one app update, and work deferred while painting runs
//! when that update ends, after `Present` returned. The shell and the diff send their frame events from there, so an
//! event's time is the presented time of the frame that shows it (C#: `FrameProbe`). `frame_painted`, called by the
//! workspace's frame marker (painted last), records the end of the paint as `committedUtc` (C#: the frame's
//! UI-thread commit), and resolves "next presented frame" waits.
//!
//! Scenarios ported: cold-launch (`cold-first-diff`), history (`history-enter-return`), select-file
//! (`file-select`), refresh (`refresh-unchanged`) and large-diff (`history-large-diff`). `select-staged` (`staged-select`,
//! added for the performance checkpoint, tools/nogit/run-perf-checkpoint.ps1) selects the files of the staged list one
//! after the other, the staged half of `file-select`. Others end with an error.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use futures::FutureExt as _;
use futures::channel::oneshot;
use futures::future::{Either, select};
use gpui::{App, AppContext as _, AsyncApp, Bounds, Entity, Pixels, Window, px};
use serde_json::json;

use crate::comparison::{ComparisonEvent, ComparisonPane, PaneProbe};
use crate::kit::UiBounds;
use crate::workspace::{ShellEvent, Tab, Workspace};

const STEP_TIMEOUT: Duration = Duration::from_secs(60);

/// Panic hook and stall monitor; call once at start.
pub fn init(cx: &mut App) {
    sgd_trace::install_panic_hook();
    sgd_trace::start_stall_monitor(cx);
}

// ---------------------------------------------------------------------------------------------------------------
// Frames and signals

#[derive(Clone, Copy, Debug, Default)]
struct Frame {
    /// After `Present` returned.
    utc: f64,
    /// End of the frame's paint.
    committed: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pane {
    Changes,
    History,
}

/// What the app reported, after the frame that shows it (except `Refreshed` without a change: at once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signal {
    Usable,
    Tab(Tab),
    HistoryRows,
    HistoryFiles,
    Selection,
    RefreshShown,
    Refreshed,
    OpenFailed,
    Shown(Pane),
    Complete(Pane),
    Viewport(Pane),
    Failed(Pane),
}

type Waiter = (Box<dyn Fn(Signal) -> bool>, oneshot::Sender<Frame>);

#[derive(Default)]
struct Sampler {
    last: Option<Instant>,
    intervals: Vec<f64>,
}

#[derive(Default)]
struct State {
    last_paint: Cell<f64>,
    frame_waiters: RefCell<Vec<oneshot::Sender<Frame>>>,
    waiters: RefCell<Vec<Waiter>>,
    sampler: RefCell<Option<Sampler>>,
}

thread_local! {
    static STATE: State = State::default();
    static NAMES: RefCell<HashMap<String, &'static str>> = RefCell::new(HashMap::new());
}

/// Called by the workspace's frame marker in every painted frame.
pub fn frame_painted(window: &mut Window, cx: &mut App) {
    if !sgd_trace::enabled() {
        return;
    }
    let committed = sgd_trace::utc_now();
    STATE.with(|state| {
        state.last_paint.set(committed);
        if let Some(sampler) = state.sampler.borrow_mut().as_mut() {
            let now = Instant::now();
            if let Some(last) = sampler.last {
                sampler.intervals.push((now - last).as_secs_f64() * 1000.0);
            }
            sampler.last = Some(now);
            // C#: `RequestAnimationFrame` again from the frame callback.
            window.request_animation_frame();
        }
        let waiters = std::mem::take(&mut *state.frame_waiters.borrow_mut());
        if !waiters.is_empty() {
            cx.defer(move |_| {
                let frame = Frame { utc: sgd_trace::utc_now(), committed };
                for waiter in waiters {
                    let _ = waiter.send(frame);
                }
            });
        }
    });
}

fn record(signal: Signal) {
    STATE.with(|state| {
        let frame = Frame { utc: sgd_trace::utc_now(), committed: state.last_paint.get() };
        let mut waiters = state.waiters.borrow_mut();
        let mut index = 0;
        while index < waiters.len() {
            if (waiters[index].0)(signal) {
                let (_, sender) = waiters.swap_remove(index);
                let _ = sender.send(frame);
            } else {
                index += 1;
            }
        }
    });
}

/// Resolves with the frame of the first matching signal after this call (C#: subscribing before the input).
fn when(matches: impl Fn(Signal) -> bool + 'static) -> oneshot::Receiver<Frame> {
    let (sender, receiver) = oneshot::channel();
    STATE.with(|state| state.waiters.borrow_mut().push((Box::new(matches), sender)));
    receiver
}

fn on(signal: Signal) -> oneshot::Receiver<Frame> {
    when(move |s| s == signal)
}

fn frame_waiter() -> oneshot::Receiver<Frame> {
    let (sender, receiver) = oneshot::channel();
    STATE.with(|state| state.frame_waiters.borrow_mut().push(sender));
    receiver
}

/// The first of two waits.
fn either(
    a: oneshot::Receiver<Frame>,
    b: oneshot::Receiver<Frame>,
) -> impl Future<Output = Result<Frame, oneshot::Canceled>> + Unpin {
    select(a, b).map(|either| either.factor_first().0)
}

fn shell_signal(event: &ShellEvent) -> Option<Signal> {
    Some(match event {
        ShellEvent::Usable => Signal::Usable,
        ShellEvent::TabShown(tab) => Signal::Tab(*tab),
        ShellEvent::HistoryRows => Signal::HistoryRows,
        ShellEvent::HistoryFiles => Signal::HistoryFiles,
        ShellEvent::Refreshed { .. } => Signal::Refreshed,
        ShellEvent::OpenFailed(_) => Signal::OpenFailed,
        ShellEvent::SelectionShown => Signal::Selection,
        ShellEvent::RefreshShown => Signal::RefreshShown,
    })
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn intern(name: &str) -> &'static str {
    NAMES.with(|names| {
        *names.borrow_mut().entry(name.to_string()).or_insert_with(|| Box::leak(name.to_string().into_boxed_str()))
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Win32 input (C#: `InputInjector.Win32Injector`): posted to the window, so it works on a private desktop and never
// moves the user's cursor.

#[cfg(windows)]
mod win32 {
    use super::Window;

    #[repr(C)]
    struct Point32 {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PostMessageW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> i32;
        fn ClientToScreen(hwnd: isize, point: *mut Point32) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(
            process: isize,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    /// Posts a message to our own window handle.
    pub fn post_message(hwnd: isize, message: u32, wparam: usize, lparam: isize) {
        // SAFETY: posting a message to our own window handle.
        unsafe { PostMessageW(hwnd, message, wparam, lparam) };
    }

    /// A client point of our own window in screen coordinates.
    pub fn client_to_screen(hwnd: isize, x: i32, y: i32) -> (i32, i32) {
        let mut screen = Point32 { x, y };
        // SAFETY: a valid POINT for our own window.
        unsafe { ClientToScreen(hwnd, &mut screen) };
        (screen.x, screen.y)
    }

    /// The process's start (C#: `Process.StartTime`), Unix milliseconds.
    pub fn process_start_utc() -> f64 {
        let (mut creation, mut exit, mut kernel, mut user) =
            (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        // SAFETY: valid out-pointers to FILETIME-sized structs; the pseudo-handle needs no closing.
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut creation, &mut exit, &mut kernel, &mut user) };
        if ok == 0 {
            return sgd_trace::utc_now();
        }
        let ticks = ((creation.high as u64) << 32) | creation.low as u64;
        (ticks.saturating_sub(116_444_736_000_000_000)) as f64 / 10_000.0
    }

    /// The native window handle (0 when the window is not a Win32 one).
    pub fn window_hwnd(window: &Window) -> isize {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        // GPUI's own `Window::window_handle` (its handle type) shadows the trait method.
        match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        }
    }
}

/// Seconds since the process started, from the text of `/proc/<pid>/stat` and `/proc/uptime`: the stat's field 22
/// is the start in clock ticks since boot (100 per second on every Linux the app runs on).
#[cfg(any(target_os = "linux", test))]
fn age_from_proc(stat: &str, uptime: &str) -> Option<f64> {
    // The command name (field 2) is in parentheses and may hold spaces: count the fields after the last ')'.
    let after_name = stat.get(stat.rfind(')')? + 1..)?;
    let ticks: f64 = after_name.split_whitespace().nth(19)?.parse().ok()?;
    let up: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    let age = up - ticks / 100.0;
    (age >= 0.0).then_some(age)
}

/// Outside Windows there is no input injection: nothing is posted, and a scenario that needs input ends at once with
/// an `error` event (`Driver::scenario`). What works everywhere is `cold-launch`, which needs none: the trace from
/// `launch` to `usable`, the startup diff and `end`, then the app quits (the packaging smoke tests start it so).
#[cfg(not(windows))]
mod win32 {
    use super::Window;

    pub fn post_message(_hwnd: isize, _message: u32, _wparam: usize, _lparam: isize) {}

    pub fn client_to_screen(_hwnd: isize, x: i32, y: i32) -> (i32, i32) {
        (x, y)
    }

    pub fn window_hwnd(_window: &Window) -> isize {
        0
    }

    /// The process's start, Unix milliseconds. Linux: `/proc/self/stat`'s start time against `/proc/uptime` (10 ms
    /// steps). macOS: `proc_pidinfo`'s `proc_bsdinfo` (microseconds). Anything unreadable: now, so `launch` then
    /// shows no start-up time rather than a wrong one.
    pub fn process_start_utc() -> f64 {
        process_start().unwrap_or_else(sgd_trace::utc_now)
    }

    #[cfg(target_os = "linux")]
    fn process_start() -> Option<f64> {
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
        super::age_from_proc(&stat, &uptime).map(|age| sgd_trace::utc_now() - age * 1000.0)
    }

    #[cfg(target_os = "macos")]
    fn process_start() -> Option<f64> {
        // struct proc_bsdinfo (sys/proc_info.h), 136 bytes; only the last two fields are used.
        #[repr(C)]
        #[derive(Default)]
        struct ProcBsdInfo {
            head: [u32; 12],
            comm: [u8; 16],
            name: [u8; 32],
            tail: [u32; 6],
            start_sec: u64,
            start_usec: u64,
        }
        unsafe extern "C" {
            fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut core::ffi::c_void, size: i32) -> i32;
        }
        const PROC_PIDTBSDINFO: i32 = 3;
        let mut info = ProcBsdInfo::default();
        let size = std::mem::size_of::<ProcBsdInfo>() as i32;
        // SAFETY: a buffer of the structure's own size for this process; the call reports how much it filled in.
        let filled = unsafe {
            proc_pidinfo(std::process::id() as i32, PROC_PIDTBSDINFO, 0, (&mut info as *mut ProcBsdInfo).cast(), size)
        };
        (filled == size && info.start_sec > 0).then(|| info.start_sec as f64 * 1000.0 + info.start_usec as f64 / 1000.0)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn process_start() -> Option<f64> {
        None
    }
}

use win32::{client_to_screen, post_message, process_start_utc, window_hwnd};

const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_MOUSEHWHEEL: u32 = 0x020E;
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const MK_LBUTTON: usize = 0x0001;

fn make_lparam(x: i32, y: i32) -> isize {
    ((y << 16) | (x & 0xFFFF)) as isize
}

// ---------------------------------------------------------------------------------------------------------------
// Start

/// Hooks the bench up to the main window: the `window` and `usable` events, the startup diff, and the scenario.
/// Call from the window's root builder, before its first frame.
pub fn start(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    if !sgd_trace::enabled() {
        return;
    }
    let opened = sgd_trace::utc_now();
    let scaling = window.scale_factor();
    let hwnd = window_hwnd(window);

    cx.subscribe(workspace, |_, event: &ShellEvent, _| {
        if let Some(signal) = shell_signal(event) {
            record(signal);
        }
    })
    .detach();
    // The panes exist with the window (one per tab, retained).
    let panes = {
        let workspace = workspace.read(cx);
        [
            (Pane::Changes, workspace.changes_comparison().cloned()),
            (Pane::History, workspace.history_comparison().cloned()),
        ]
    };
    for (kind, pane) in panes {
        let Some(pane) = pane else { continue };
        cx.subscribe(&pane, move |_, event: &ComparisonEvent, _| {
            record(match event {
                ComparisonEvent::Shown { .. } => Signal::Shown(kind),
                ComparisonEvent::Complete { .. } => Signal::Complete(kind),
                ComparisonEvent::ViewportChanged => Signal::Viewport(kind),
                ComparisonEvent::Failed { .. } => Signal::Failed(kind),
            });
        })
        .detach();
    }

    // C#: `TraceProbes.Attach`. The first presented frame of the window, then the usable workspace.
    let first_frame = frame_waiter();
    cx.spawn(async move |_| {
        if let Ok(frame) = first_frame.await {
            sgd_trace::write_at(
                "window",
                frame.utc,
                json!({ "openedUtc": round3(opened), "scaling": scaling, "committedUtc": round3(frame.committed) }),
            );
        }
    })
    .detach();
    let usable_probe = on(Signal::Usable);
    cx.spawn(async move |_| {
        if let Ok(frame) = usable_probe.await {
            sgd_trace::write_at(
                "usable",
                frame.utc,
                json!({ "presentedUtc": round3(frame.utc), "committedUtc": round3(frame.committed) }),
            );
            sgd_trace::set_phase("idle");
            sgd_trace::memory("usable");
        }
    })
    .detach();

    // Subscribed before the checkout opens, so no launch milestone can be missed.
    let launch = Launch {
        usable: on(Signal::Usable),
        first: on(Signal::Shown(Pane::Changes)),
        done: on(Signal::Complete(Pane::Changes)),
    };
    let driver =
        Driver { workspace: workspace.clone(), window: window.window_handle(), hwnd, scale: scaling, next_id: 0 };
    cx.spawn(async move |cx| driver.run(launch, cx).await).detach();
}

struct Launch {
    usable: oneshot::Receiver<Frame>,
    first: oneshot::Receiver<Frame>,
    done: oneshot::Receiver<Frame>,
}

// ---------------------------------------------------------------------------------------------------------------
// The driver

struct Driver {
    workspace: Entity<Workspace>,
    window: gpui::AnyWindowHandle,
    hwnd: isize,
    scale: f32,
    next_id: u32,
}

fn normalize(scenario: &str) -> &str {
    match scenario {
        "cold-launch" => "cold-first-diff",
        "history" => "history-enter-return",
        "tabs" => "tab-switch",
        "select-file" => "file-select",
        "select-staged" => "staged-select",
        "large-diff" if sgd_trace::option("file").is_some() => "large-diff-scroll",
        "large-diff" => "history-large-diff",
        "refresh" => "refresh-unchanged",
        "search" => "history-search",
        other => other,
    }
}

impl Driver {
    async fn run(mut self, launch: Launch, cx: &mut AsyncApp) {
        let scenario = normalize(sgd_trace::scenario().unwrap_or("manual")).to_string();
        let input = if scenario == "cold-first-diff" { "none" } else { "win32-postmessage" };
        sgd_trace::write("bench", json!({ "input": input, "name": scenario, "scaling": self.scale }));
        let result = self.scenario(&scenario, launch, cx).await;
        // The process gate's idle scenario (`--set idleSeconds=N`): stay up so the 1.5 s warm-up and the 2 s tool
        // discovery have run before `end`.
        if let Some(seconds) = sgd_trace::option("idleSeconds").and_then(|v| v.parse::<u64>().ok()).filter(|&s| s > 0) {
            self.settle(cx, seconds * 1000).await;
        }
        let exit = match result {
            Ok(()) => 0,
            Err(error) => {
                sgd_trace::write("error", json!({ "what": "scenario", "exception": format!("{error:#}") }));
                1
            }
        };
        self.settle(cx, 300).await;
        sgd_trace::memory("end");
        sgd_trace::end(exit);
        cx.update(|cx| cx.quit());
    }

    async fn scenario(&mut self, scenario: &str, launch: Launch, cx: &mut AsyncApp) -> Result<()> {
        if !cfg!(windows) && scenario != "cold-first-diff" {
            bail!(
                "Bench scenario '{scenario}' needs input injection, which exists on Windows only; cold-launch runs everywhere."
            );
        }
        self.cold_first_diff(launch, cx).await?;
        // Frame cadence with nothing changing: shows whether this desktop throttles presentation.
        self.sample_start(cx);
        self.settle(cx, 500).await;
        self.sample_stop("idle-raf", None, None);
        match scenario {
            "cold-first-diff" => self.check_window_frame(cx),
            "history-enter-return" => self.history_enter_return(cx).await,
            "file-select" => self.file_select(cx).await,
            "staged-select" => self.staged_select(cx).await,
            "refresh-unchanged" => self.refresh_unchanged(cx).await,
            "history-large-diff" => self.history_large_diff(cx).await,
            other => bail!("Bench scenario '{other}' is not ported to the GPUI build."),
        }
    }

    /// The package smoke tests run this scenario on real platform windows. Inspect the painted controls
    /// after startup, outside the measured interval. On a Mac the transparent titlebar must take no extra height.
    fn check_window_frame(&self, cx: &mut AsyncApp) -> Result<()> {
        if cfg!(windows) {
            return Ok(());
        }
        cx.update_window(self.window, |_, window, cx| {
            let frame = window.bounds().size.height;
            let content = window.viewport_size().height;
            let chrome = crate::views::title_bar::chrome::Chrome::current().configured(window.window_decorations());
            let bounds = UiBounds::of(cx);
            let close = bounds.get("caption:close").is_some();
            let icon = bounds.get("app-icon").is_some();
            let left = bounds.get("chip:repository").ok_or_else(|| anyhow!("Missing repository selector"))?.left();
            sgd_trace::write(
                "chrome",
                json!({
                    "frameHeight": f32::from(frame), "contentHeight": f32::from(content),
                    "selectorLeft": f32::from(left), "appIcon": icon, "customClose": close,
                }),
            );
            if close != chrome.shows_caption_buttons() || icon != chrome.shows_app_icon() {
                bail!("Unexpected title controls for {:?}: close={close}, icon={icon}", chrome.kind);
            }
            if cfg!(target_os = "macos") && ((frame - content).abs() > px(1.) || left < px(78.)) {
                bail!("Mac titlebar geometry: frame={frame:?}, content={content:?}, selector={left:?}");
            }
            Ok(())
        })?
    }

    // ----- helpers -----

    async fn settle(&self, cx: &AsyncApp, ms: u64) {
        cx.background_executor().timer(Duration::from_millis(ms)).await;
    }

    async fn wait(
        &self,
        cx: &AsyncApp,
        wait: impl Future<Output = Result<Frame, oneshot::Canceled>> + Unpin,
        what: &str,
    ) -> Result<Frame> {
        match select(wait, cx.background_executor().timer(STEP_TIMEOUT)).await {
            Either::Left((Ok(frame), _)) => Ok(frame),
            Either::Left((Err(_), _)) => bail!("{what}: the wait was dropped"),
            Either::Right(_) => bail!("timed out after {} s waiting for {what}", STEP_TIMEOUT.as_secs()),
        }
    }

    /// The next presented frame (C#: `FrameProbe.NextPresentedAsync`).
    async fn next_frame(&self, cx: &mut AsyncApp) -> Result<Frame> {
        let waiter = frame_waiter();
        self.workspace.update(cx, |_, cx| cx.notify());
        self.wait(cx, waiter, "the next frame").await
    }

    /// `next_frame`, drawn at once (`draw_main_soon`) instead of at the vsync thread's next tick. The runner's
    /// private desktop is never composed, so GPUI's `DwmFlush` wait returns only about every 100 ms there, and a
    /// frame asked for with a bare notify waited that long. A retained tab switch that reads nothing has no read
    /// result to draw it early, as the app draws every result it applies.
    async fn drawn_now(&self, cx: &mut AsyncApp) -> Result<Frame> {
        let waiter = frame_waiter();
        self.workspace.update(cx, |_, cx| cx.notify());
        sgd_workspace::latency::draw_main_soon();
        self.wait(cx, waiter, "the next frame").await
    }

    /// Writes the `action` event and returns its id and time (C#: `Inject` / `PerfTrace.Action`).
    fn action(&mut self, name: &str, utc: Option<f64>) -> (u32, f64) {
        self.next_id += 1;
        let utc = utc.unwrap_or_else(sgd_trace::utc_now);
        sgd_trace::write_at("action", utc, json!({ "id": self.next_id, "name": name }));
        sgd_trace::set_phase(intern(name));
        (self.next_id, utc)
    }

    fn emit(&self, ev: &str, id: u32, frame: Frame, detail: Option<&str>) {
        let mut fields = json!({ "id": id });
        if let Some(detail) = detail {
            fields[if ev == "mark" { "mark" } else { "name" }] = json!(detail);
        }
        if frame.committed > 0.0 {
            fields["committedUtc"] = json!(round3(frame.committed));
        }
        sgd_trace::write_at(ev, frame.utc, fields);
    }

    fn emit_startup(&self, ev: &str, frame: Frame) {
        let mut fields = json!({ "id": "startup", "name": "startup" });
        if frame.committed > 0.0 {
            fields["committedUtc"] = json!(round3(frame.committed));
        }
        sgd_trace::write_at(ev, frame.utc, fields);
    }

    fn post(&self, message: u32, wparam: usize, lparam: isize) {
        post_message(self.hwnd, message, wparam, lparam);
    }

    fn client(&self, x: f32, y: f32) -> (i32, i32) {
        ((x * self.scale).round() as i32, (y * self.scale).round() as i32)
    }

    /// A left click at a point of the window (logical pixels).
    fn click(&self, x: f32, y: f32) {
        let (cx_, cy) = self.client(x, y);
        let lparam = make_lparam(cx_, cy);
        self.post(WM_MOUSEMOVE, 0, lparam);
        self.post(WM_LBUTTONDOWN, MK_LBUTTON, lparam);
        self.post(WM_LBUTTONUP, 0, lparam);
    }

    /// A click at a fraction of a box (C#: rows at a third of their width, half their height).
    fn click_in(&self, bounds: Bounds<Pixels>, fx: f32, fy: f32) {
        let x = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * fx;
        let y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * fy;
        self.click(x, y);
    }

    fn function_key(&self, number: u32) {
        // VK_F1 = 0x70; scan codes F1-F10 = 0x3B-0x44.
        let vk = (0x70 + number - 1) as usize;
        let scan = ((0x3B + number - 1) << 16) as isize;
        self.post(WM_KEYDOWN, vk, 1 | scan);
        self.post(WM_KEYUP, vk, (0xC000_0001u32 as isize) | scan);
    }

    /// Wheel notches over the centre of a box (negative: down / left).
    fn wheel(&self, bounds: Bounds<Pixels>, notches: f32, horizontal: bool) {
        let x = f32::from(bounds.origin.x) + f32::from(bounds.size.width) / 2.0;
        let y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) / 2.0;
        let (cx_, cy) = self.client(x, y);
        self.post(WM_MOUSEMOVE, 0, make_lparam(cx_, cy));
        let screen = client_to_screen(self.hwnd, cx_, cy);
        let delta = (notches * 120.0).round() as i32;
        let wparam = ((delta & 0xFFFF) as usize) << 16;
        self.post(if horizontal { WM_MOUSEHWHEEL } else { WM_MOUSEWHEEL }, wparam, make_lparam(screen.0, screen.1));
    }

    fn bounds(&self, cx: &AsyncApp, id: &str) -> Option<Bounds<Pixels>> {
        cx.update(|cx| UiBounds::of(cx).get(id))
    }

    fn read<R>(&self, cx: &AsyncApp, f: impl FnOnce(&Workspace, &App) -> R) -> R {
        cx.update(|cx| f(self.workspace.read(cx), cx))
    }

    fn pane_entity(&self, cx: &AsyncApp, pane: Pane) -> Option<Entity<ComparisonPane>> {
        self.read(cx, |workspace, _| match pane {
            Pane::Changes => workspace.changes_comparison().cloned(),
            Pane::History => workspace.history_comparison().cloned(),
        })
    }

    fn probe(&self, cx: &AsyncApp, pane: Pane) -> PaneProbe {
        let entity = self.pane_entity(cx, pane);
        cx.update(|cx| entity.map(|entity| entity.read(cx).probe(cx)).unwrap_or_default())
    }

    fn scroll_pane(&self, cx: &mut AsyncApp, pane: Pane, y: f32, x: Option<f32>) {
        if let Some(entity) = self.pane_entity(cx, pane) {
            entity.update(cx, |pane, cx| pane.scroll_to(y, x, cx));
        }
    }

    /// Until the pane's read is over (C#: `WaitIdleAsync`).
    async fn wait_idle(&self, cx: &AsyncApp, pane: Pane) {
        let started = Instant::now();
        while self.probe(cx, pane).loading && started.elapsed() < STEP_TIMEOUT {
            self.settle(cx, 10).await;
        }
    }

    /// Until no read runs (shell, both panes) for `quiet_ms` (C#: `WaitQuietAsync`).
    async fn wait_quiet(&self, cx: &AsyncApp, quiet_ms: u64) {
        let started = Instant::now();
        let mut quiet_since = Instant::now();
        while started.elapsed() < STEP_TIMEOUT {
            let busy = !self.read(cx, |workspace, cx| workspace.is_idle(cx))
                || self.probe(cx, Pane::Changes).loading
                || self.probe(cx, Pane::History).loading;
            if busy {
                quiet_since = Instant::now();
            } else if quiet_since.elapsed() >= Duration::from_millis(quiet_ms) {
                return;
            }
            self.settle(cx, 15).await;
        }
    }

    fn sample_start(&self, cx: &mut AsyncApp) {
        STATE.with(|state| *state.sampler.borrow_mut() = Some(Sampler::default()));
        self.workspace.update(cx, |_, cx| cx.notify());
    }

    /// Ends the frame sampling and writes its `frame` event (C#: `WriteFrames`).
    fn sample_stop(&self, phase: &str, latencies: Option<&[f64]>, stalls: Option<u64>) {
        let sampler = STATE.with(|state| state.sampler.borrow_mut().take()).unwrap_or_default();
        let mut sorted = sampler.intervals;
        sorted.sort_by(f64::total_cmp);
        let percentile = |values: &[f64], percent: f64| -> f64 {
            if values.is_empty() {
                return 0.0;
            }
            let rank = (percent / 100.0 * values.len() as f64).ceil() as usize;
            values[rank.clamp(1, values.len()) - 1]
        };
        let r2 = |v: f64| (v * 100.0).round() / 100.0;
        let mut fields = json!({
            "phase": phase,
            "count": sorted.len(),
            "median": r2(percentile(&sorted, 50.0)),
            "p95": r2(percentile(&sorted, 95.0)),
            "max": r2(sorted.last().copied().unwrap_or(0.0)),
        });
        if let Some(stalls) = stalls {
            fields["stalls"] = json!(stalls);
        }
        if let Some(latencies) = latencies.filter(|l| !l.is_empty()) {
            let mut latencies = latencies.to_vec();
            latencies.sort_by(f64::total_cmp);
            fields["inputToPresentMedian"] = json!(r2(percentile(&latencies, 50.0)));
            fields["inputToPresentP95"] = json!(r2(percentile(&latencies, 95.0)));
            fields["inputToPresentMax"] = json!(r2(*latencies.last().unwrap()));
        }
        sgd_trace::write("frame", fields);
    }

    // ----- cold-first-diff -----

    /// Launch → window → usable → first rows of the auto-selected Changes diff → its completion.
    async fn cold_first_diff(&mut self, launch: Launch, cx: &mut AsyncApp) -> Result<()> {
        self.action("launch", Some(process_start_utc()));
        let failed = on(Signal::OpenFailed);
        match select(launch.usable, failed).await {
            Either::Left((Ok(_), _)) => {}
            Either::Right(_) => bail!("the checkout could not be opened"),
            Either::Left((Err(_), _)) => bail!("usable: the wait was dropped"),
        }
        let (unstaged, staged) =
            self.read(cx, |workspace, cx| (workspace.unstaged_paths(cx).len(), workspace.staged_paths(cx).len()));
        // The process gate (tools/nogit) checks this count against its fixture: a system configuration that hides a file
        // changes it.
        sgd_trace::write("changes", json!({ "count": unstaged + staged, "unstaged": unstaged, "staged": staged }));
        let has_changes = unstaged + staged > 0;
        if !has_changes {
            sgd_trace::write("note", json!({ "text": "checkout has no changes; no first diff" }));
            return Ok(());
        }
        let first = self.wait(cx, launch.first, "the startup diff's first rows").await?;
        self.emit_startup("first", first);
        let done = self.wait(cx, launch.done, "the startup diff's completion").await?;
        self.emit_startup("done", done);
        self.settle(cx, 500).await;
        Ok(())
    }

    // ----- history-enter-return -----

    /// Enter History → first commit row, first file, first diff; return to Changes; re-enter History.
    async fn history_enter_return(&mut self, cx: &mut AsyncApp) -> Result<()> {
        let tab = self.bounds(cx, "tab:history").ok_or_else(|| anyhow!("the History tab is not drawn"))?;
        let ack = on(Signal::Tab(Tab::History));
        let first_row = on(Signal::HistoryRows);
        let first_file = on(Signal::HistoryFiles);
        let first_diff = on(Signal::Shown(Pane::History));
        let done = on(Signal::Complete(Pane::History));
        let (id, _) = self.action("history.enter", None);
        self.click_in(tab, 0.5, 0.5);
        self.emit("ack", id, self.wait(cx, ack, "History's tab").await?, None);
        self.emit("first", id, self.wait(cx, first_row, "the first commit row").await?, Some("commit-row"));
        self.emit("mark", id, self.wait(cx, first_file, "the first file row").await?, Some("file"));
        self.emit("mark", id, self.wait(cx, first_diff, "the first diff rows").await?, Some("diff"));
        self.emit("done", id, self.wait(cx, done, "the diff's completion").await?, Some("diff-complete"));
        self.settle(cx, 500).await;

        // Return to Changes: the completed comparison is retained, so its rows are in the tab's frame.
        self.switch_and_measure("history.toChanges", Tab::Changes, cx).await?;
        self.settle(cx, 500).await;
        // Re-enter History: completed page, file list and comparison are reused.
        self.switch_and_measure("history.reenter", Tab::History, cx).await
    }

    /// Tab click → ack (tab and pane switched, presented); first/done when the pane's diff is visible.
    async fn switch_and_measure(&mut self, name: &str, tab: Tab, cx: &mut AsyncApp) -> Result<()> {
        let (tab_id, pane) = match tab {
            Tab::Changes => ("tab:changes", Pane::Changes),
            Tab::History => ("tab:history", Pane::History),
        };
        let target = self.bounds(cx, tab_id).ok_or_else(|| anyhow!("{tab_id} is not drawn"))?;
        let ack = on(Signal::Tab(tab));
        let first_rows = on(Signal::Shown(pane));
        let complete = on(Signal::Complete(pane));
        let (id, _) = self.action(name, None);
        self.click_in(target, 0.5, 0.5);
        let acked = self.wait(cx, ack, "the tab").await?;
        self.emit("ack", id, acked, None);
        // A retained comparison is drawn in the same frame as the tab; otherwise wait for its first rows.
        let probe = self.probe(cx, pane);
        // A revalidation of the kept document (Changes re-reads the shown file when it is revealed) still counts as
        // retained: its rows are drawn with the tab.
        let retained = probe.rows.is_some() && !probe.replacing;
        let first = if retained { acked } else { self.wait(cx, first_rows, "the diff's first rows").await? };
        self.emit("first", id, first, Some(if retained { "retained-diff" } else { "diff" }));
        let done = if retained {
            self.wait_idle(cx, pane).await;
            self.drawn_now(cx).await?
        } else {
            self.wait(cx, complete, "the diff's completion").await?
        };
        self.emit("done", id, done, None);
        Ok(())
    }

    // ----- file-select -----

    /// Click other files in Changes, then in a commit's file list; first = first diff rows presented.
    async fn file_select(&mut self, cx: &mut AsyncApp) -> Result<()> {
        let unstaged = self.read(cx, |workspace, cx| workspace.unstaged_paths(cx).len());
        for index in 1..unstaged.min(11) {
            self.select_file("changes.selectFile", "unstaged", index, Pane::Changes, cx).await?;
        }
        if unstaged > 1 {
            self.select_file("changes.selectFile", "unstaged", 0, Pane::Changes, cx).await?;
        }
        self.switch_and_measure("history.enter", Tab::History, cx).await?;
        self.settle(cx, 400).await;
        let files = self.read(cx, |workspace, cx| workspace.commit_file_paths(cx).len());
        for index in 1..files.min(11) {
            self.select_file("history.selectFile", "file", index, Pane::History, cx).await?;
        }
        Ok(())
    }

    /// Clicks the files of the staged list in turn (`--set stagedClicks=N`, default 6; the two files of a short list
    /// alternate, so every click changes the selection): the staged diff's first rows, as `file_select` times the
    /// unstaged ones. The action is `changes.selectStaged`.
    async fn staged_select(&mut self, cx: &mut AsyncApp) -> Result<()> {
        let staged = self.read(cx, |workspace, cx| workspace.staged_paths(cx).len());
        let clicks = sgd_trace::option("stagedClicks").and_then(|v| v.parse::<usize>().ok()).unwrap_or(6);
        if staged == 0 {
            sgd_trace::write("note", json!({ "text": "no staged files: nothing to select" }));
            return Ok(());
        }
        for step in 0..(if staged == 1 { clicks.min(1) } else { clicks }) {
            self.select_file("changes.selectStaged", "staged", step % staged, Pane::Changes, cx).await?;
        }
        Ok(())
    }

    async fn select_file(
        &mut self,
        name: &str,
        list: &str,
        index: usize,
        pane: Pane,
        cx: &mut AsyncApp,
    ) -> Result<f64> {
        self.workspace.update(cx, |workspace, cx| workspace.scroll_into_view(list, index, cx));
        // The scroll applies in the next layout: draw it now, so the row's bounds are those of a drawn frame. On the
        // runner's desktop a frame asked for with a bare notify can take longer than the settle below.
        self.drawn_now(cx).await?;
        self.settle(cx, 150).await;
        let row =
            self.bounds(cx, &format!("{list}:{index}")).ok_or_else(|| anyhow!("row {list}:{index} is not drawn"))?;
        let ack = on(Signal::Selection);
        let first_rows = on(Signal::Shown(pane));
        let complete = on(Signal::Complete(pane));
        let complete_or_first = on(Signal::Complete(pane));
        let (id, start) = self.action(name, None);
        self.click_in(row, 1.0 / 3.0, 0.5);
        self.emit("ack", id, self.wait(cx, ack, "the selection").await?, None);
        let first = self.wait(cx, either(first_rows, complete_or_first), "the diff's first rows").await?;
        self.emit("first", id, first, Some("diff"));
        let finished = self.wait(cx, complete, "the diff's completion").await?;
        self.emit("done", id, finished, None);
        self.settle(cx, 250).await;
        Ok(finished.utc - start)
    }

    // ----- refresh-unchanged -----

    /// F5 with the auto-selected Changes diff scrolled, on a checkout that does not change (C#:
    /// `RefreshUnchangedAsync`): ack = the first presented frame after the refresh started; done = the status was
    /// re-read and applied and the shown comparison revalidated, at that time with `noFrame` when nothing visible
    /// changed (else the next presented frame).
    async fn refresh_unchanged(&mut self, cx: &mut AsyncApp) -> Result<()> {
        let repeat = sgd_trace::option("repeat").and_then(|v| v.parse::<u32>().ok()).filter(|&n| n > 0).unwrap_or(5);
        self.wait_idle(cx, Pane::Changes).await;
        if self.read(cx, |workspace, cx| workspace.selection_key(cx).is_none()) {
            sgd_trace::write("note", json!({ "text": "no file selected: the refresh revalidates no comparison" }));
        }
        // Scroll the diff a third of the way, as R32's scenario does, so a lost viewport would show.
        let extent = self.probe(cx, Pane::Changes).view.extent_y;
        self.scroll_pane(cx, Pane::Changes, (extent / 3.0).max(0.0), None);
        self.settle(cx, 400).await;

        for _ in 0..repeat {
            let lists = self.read(cx, |workspace, cx| workspace.lists_identity(cx));
            let selection = self.read(cx, |workspace, cx| workspace.selection_key(cx));
            let before = self.probe(cx, Pane::Changes);
            let ack = on(Signal::RefreshShown);
            let refreshed = on(Signal::Refreshed);
            let (id, _) = self.action("refresh", None);
            self.function_key(5);
            self.emit("ack", id, self.wait(cx, ack, "the refresh's first frame").await?, None);
            self.wait(cx, refreshed, "the refresh").await?;
            // The shown comparison's revalidation (C#: `Presented`); the pane started it before `Refreshed`.
            let started = Instant::now();
            while self.probe(cx, Pane::Changes).loading && started.elapsed() < STEP_TIMEOUT {
                self.settle(cx, 2).await;
            }
            let state = sgd_trace::utc_now();
            let after = self.probe(cx, Pane::Changes);
            let lists_kept = lists == self.read(cx, |workspace, cx| workspace.lists_identity(cx));
            let selection_kept = selection == self.read(cx, |workspace, cx| workspace.selection_key(cx));
            let document_kept = before.document == after.document;
            let viewport_kept = before.view.offset == after.view.offset;
            let unchanged = lists_kept && selection_kept && document_kept && viewport_kept;
            let mut fields = json!({
                "id": id,
                "listsKept": lists_kept,
                "selectionKept": selection_kept,
                "documentKept": document_kept,
                "viewportKept": viewport_kept,
            });
            let utc = if unchanged {
                fields["noFrame"] = json!(true);
                state
            } else {
                self.next_frame(cx).await?.utc
            };
            sgd_trace::write_at("done", utc, fields);
            self.settle(cx, 500).await;
        }
        Ok(())
    }

    // ----- history-large-diff -----

    async fn enter_history(&mut self, name: &str, cx: &mut AsyncApp) -> Result<()> {
        if self.read(cx, |workspace, cx| workspace.current_tab(cx)) == Tab::History {
            return Ok(());
        }
        let tab = self.bounds(cx, "tab:history").ok_or_else(|| anyhow!("the History tab is not drawn"))?;
        let ack = on(Signal::Tab(Tab::History));
        let first_row = on(Signal::HistoryRows);
        let retained = self.read(cx, |workspace, cx| !workspace.history_commits(cx).is_empty());
        let (id, _) = self.action(name, None);
        self.click_in(tab, 0.5, 0.5);
        let acked = self.wait(cx, ack, "History's tab").await?;
        self.emit("ack", id, acked, None);
        let first = if retained { acked } else { self.wait(cx, first_row, "the first commit row").await? };
        self.emit("first", id, first, Some("commit-row"));
        self.wait_quiet(cx, 300).await;
        let done = self.next_frame(cx).await?;
        self.emit("done", id, done, None);
        self.settle(cx, 300).await;
        Ok(())
    }

    async fn history_large_diff(&mut self, cx: &mut AsyncApp) -> Result<()> {
        let option = |name: &str, fallback: &str| sgd_trace::option(name).unwrap_or_else(|| fallback.to_string());
        let number =
            |name: &str, fallback: u32| sgd_trace::option(name).and_then(|v| v.parse().ok()).unwrap_or(fallback);
        self.wait_quiet(cx, 300).await;
        self.enter_history("history.enter", cx).await?;
        sgd_trace::memory("large-before");

        if self.select_commit("largeDiff", &option("largeSubject", "bench: rewrite 60k-line file"), cx).await? {
            self.write_document(cx);
            sgd_trace::memory("large-loaded");
            self.programmatic_scroll("largeDiff.scroll", number("scrollSteps", 25), true, cx).await?;
            self.next_changes("largeDiff.nextChange", number("pages", 6), cx).await?;
            // Frame intervals while scrolling the whole document (beyond R32's steps).
            self.scroll_phase("wheel", 400, false, -1.0, cx).await?;
            self.thumb_jumps(30, cx).await?;
            sgd_trace::memory("large-after-scroll");
        }
        if self.select_commit("longLines", &option("longSubject", "bench: edit long-line file"), cx).await? {
            self.write_document(cx);
            self.programmatic_scroll("longLines.hscroll", number("hscrollSteps", 12), false, cx).await?;
            self.scroll_pane(cx, Pane::History, 0.0, Some(0.0));
            self.settle(cx, 100).await;
            self.scroll_phase("long-horizontal", 300, true, 1.0, cx).await?;
            sgd_trace::memory("large-after-long");
        }
        self.select_commit("wideCommit", &option("wideSubject", "bench: wide change of"), cx).await?;
        sgd_trace::memory("large-after");
        Ok(())
    }

    fn write_document(&self, cx: &AsyncApp) {
        let entity = self.pane_entity(cx, Pane::History);
        if let Some(info) = cx.update(|cx| entity.and_then(|entity| entity.read(cx).document_info(cx))) {
            sgd_trace::write("document", info);
        }
    }

    /// Clicks the commit row (real input): ack = selection drawn, mark = first file row, first/done = the diff.
    async fn select_commit(&mut self, name: &str, subject: &str, cx: &mut AsyncApp) -> Result<bool> {
        let index = self.read(cx, |workspace, cx| {
            workspace.history_commits(cx).iter().position(|commit| commit.subject.starts_with(subject))
        });
        let Some(index) = index else {
            sgd_trace::write("error", json!({ "what": format!("{name}: no commit '{subject}' on the History page") }));
            return Ok(false);
        };
        self.workspace.update(cx, |workspace, cx| workspace.scroll_into_view("commit", index, cx));
        self.settle(cx, 200).await;
        let Some(row) = self.bounds(cx, &format!("commit:{index}")) else { return Ok(false) };
        let ack = on(Signal::Selection);
        let file = on(Signal::HistoryFiles);
        let first_rows = on(Signal::Shown(Pane::History));
        let first_failed = on(Signal::Failed(Pane::History));
        let complete = on(Signal::Complete(Pane::History));
        let done_failed = on(Signal::Failed(Pane::History));
        let (id, _) = self.action(&format!("{name}.select"), None);
        self.click_in(row, 1.0 / 3.0, 0.5);
        self.emit("ack", id, self.wait(cx, ack, "the commit's selection").await?, None);
        self.emit("mark", id, self.wait(cx, file, "the commit's files").await?, Some("file"));
        let first = self.wait(cx, either(first_rows, first_failed), "the diff's first rows").await?;
        self.emit("first", id, first, Some("diff"));
        let done = self.wait(cx, either(complete, done_failed), "the diff's completion").await?;
        self.emit("done", id, done, None);
        self.wait_quiet(cx, 300).await;
        Ok(true)
    }

    /// R32's scroll steps: the offset is set programmatically in equal steps across the range; ack = drawn.
    async fn programmatic_scroll(&mut self, name: &str, steps: u32, vertical: bool, cx: &mut AsyncApp) -> Result<()> {
        let probe = self.probe(cx, Pane::History).view;
        let range = if vertical { probe.max.1 } else { probe.max.0 };
        if steps == 0 || range <= 1.0 {
            return Ok(());
        }
        for step in 1..=steps {
            let target = range * step as f32 / steps as f32;
            let moved = on(Signal::Viewport(Pane::History));
            let (id, _) = self.action(name, None);
            let y = self.probe(cx, Pane::History).view.offset.1;
            if vertical {
                self.scroll_pane(cx, Pane::History, target, None);
            } else {
                self.scroll_pane(cx, Pane::History, y, Some(target));
            }
            let shown = self.wait(cx, moved, "the scrolled frame").await?;
            self.emit("ack", id, shown, None);
            self.emit("done", id, shown, None);
            self.settle(cx, 30).await;
        }
        self.settle(cx, 150).await;
        Ok(())
    }

    /// Next change through the toolbar button (real click); ack = the moved viewport drawn.
    async fn next_changes(&mut self, name: &str, count: u32, cx: &mut AsyncApp) -> Result<()> {
        for _ in 0..count {
            if !self.probe(cx, Pane::History).view.can_next {
                break;
            }
            let button = self.bounds(cx, "diff:next").ok_or_else(|| anyhow!("the next-change button is not drawn"))?;
            let moved = on(Signal::Viewport(Pane::History));
            let (id, _) = self.action(name, None);
            self.click_in(button, 0.5, 0.5);
            let shown = self.wait(cx, moved, "the next change").await?;
            self.emit("ack", id, shown, None);
            self.emit("first", id, shown, None);
            self.emit("done", id, shown, None);
            self.settle(cx, 150).await;
        }
        Ok(())
    }

    /// Wheel notches, one per frame, with frame sampling (C#: `ScrollPhaseAsync`).
    async fn scroll_phase(
        &mut self,
        phase: &str,
        steps: u32,
        horizontal: bool,
        notches: f32,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let bounds = self.probe(cx, Pane::History).view.bounds.ok_or_else(|| anyhow!("the diff is not drawn"))?;
        let stalls_before = sgd_trace::stall_count();
        self.sample_start(cx);
        let (id, _) = self.action(&format!("scroll.{phase}"), None);
        for _ in 0..steps {
            self.wheel(bounds, notches, horizontal);
            self.next_frame(cx).await?;
        }
        let done = self.next_frame(cx).await?;
        self.emit("done", id, done, None);
        self.sample_stop(phase, None, Some(sgd_trace::stall_count() - stalls_before));
        Ok(())
    }

    /// Clicks on the vertical track at spread positions (C#: `ThumbJumpsAsync`).
    async fn thumb_jumps(&mut self, count: u32, cx: &mut AsyncApp) -> Result<()> {
        let view = self.probe(cx, Pane::History).view;
        let bounds = view.bounds.ok_or_else(|| anyhow!("the diff is not drawn"))?;
        let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        // A fixed sequence, so every run clicks the same places.
        let mut seed: u64 = 4242;
        let mut random = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 11) as f32 / (1u64 << 53) as f32
        };
        self.sample_start(cx);
        let mut jumps = Vec::new();
        for jump in 0..count {
            // Alternate between the lower and upper half of the track so the click never lands on the thumb.
            let half = (height - 40.0) / 2.0;
            let y = 12.0 + if jump % 2 == 0 { half } else { 0.0 } + random() * (half - 24.0);
            let moved = on(Signal::Viewport(Pane::History));
            let (id, start) = self.action("largeDiff.thumbJump", None);
            self.click(left + width - view.track_center_x, top + y);
            let shown = self.wait(cx, moved, "the jumped frame").await?;
            self.emit("ack", id, shown, None);
            self.emit("done", id, shown, None);
            jumps.push(shown.utc - start);
            self.settle(cx, 60).await;
        }
        self.sample_stop("thumb", Some(&jumps), None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::age_from_proc;

    #[test]
    fn the_age_of_a_process_comes_from_its_stat_start_and_the_uptime() {
        // Field 22 is the first value after "... 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0" past the state: here 150000 ticks.
        let stat = "123 (simple git (desktop)) S 1 123 123 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 12 0 150000 1000 2000";
        // 3000.5 s of uptime, started at 1500 s: 1500.5 s ago.
        assert_eq!(age_from_proc(stat, "3000.50 9000.00\n"), Some(1500.5));
        assert_eq!(age_from_proc("garbage", "1.0 2.0"), None);
        assert_eq!(age_from_proc(stat, "10.0 20.0"), None, "a start after the uptime is not an age");
    }
}
