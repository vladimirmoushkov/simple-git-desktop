//! Bench trace contract v1 (`tools/README.md`, "Trace contract v1"): compact JSON lines appended to the file named by
//! `SIMPLE_GIT_DESKTOP_BENCH_TRACE` (the runner wrote `launch` first), plus the stall monitor and memory samples.
//! Everything is a no-op unless that variable is set.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::App;
use serde_json::{Map, Value, json};

struct Trace {
    file: Mutex<File>,
    scenario: String,
    options: Map<String, Value>,
}

static TRACE: OnceLock<Option<Trace>> = OnceLock::new();
static STALLS: AtomicU64 = AtomicU64::new(0);
static WORST_STALL_US: AtomicU64 = AtomicU64::new(0);
static PHASE: Mutex<&'static str> = Mutex::new("startup");

fn trace() -> Option<&'static Trace> {
    TRACE
        .get_or_init(|| {
            let path = std::env::var("SIMPLE_GIT_DESKTOP_BENCH_TRACE").ok().filter(|p| !p.is_empty())?;
            let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
            let scenario = std::env::var("SIMPLE_GIT_DESKTOP_BENCH_SCENARIO").unwrap_or_else(|_| "manual".into());
            let options = std::env::var("SIMPLE_GIT_DESKTOP_BENCH_OPTIONS")
                .ok()
                .and_then(|json| serde_json::from_str::<Map<String, Value>>(&json).ok())
                .unwrap_or_default();
            Some(Trace { file: Mutex::new(file), scenario, options })
        })
        .as_ref()
}

/// Whether a bench run is tracing this process.
pub fn enabled() -> bool {
    trace().is_some()
}

/// The runner's scenario name (`cold-launch`, `history`, …), when tracing.
pub fn scenario() -> Option<&'static str> {
    trace().map(|t| t.scenario.as_str())
}

/// A `--set key=value` scenario option.
pub fn option(key: &str) -> Option<String> {
    trace()?.options.get(key)?.as_str().map(str::to_owned)
}

/// Unix milliseconds from the precise system clock (`GetSystemTimePreciseAsFileTime` on Windows), the runner's base.
pub fn utc_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

/// Writes one event stamped now. `fields` must be a JSON object (or `Value::Null`).
pub fn write(ev: &str, fields: Value) {
    write_at(ev, utc_now(), fields);
}

/// Writes one event with an explicit `utc`.
pub fn write_at(ev: &str, utc: f64, fields: Value) {
    let Some(trace) = trace() else { return };
    let mut line = Map::new();
    line.insert("utc".into(), json!((utc * 1000.0).round() / 1000.0));
    line.insert("ev".into(), json!(ev));
    line.insert("scenario".into(), json!(trace.scenario));
    if let Value::Object(extra) = fields {
        line.extend(extra);
    }
    let mut text = Value::Object(line).to_string();
    text.push('\n');
    if let Ok(mut file) = trace.file.lock() {
        let _ = file.write_all(text.as_bytes());
    }
}

/// The phase stalls are attributed to (`startup`, then the action's name).
pub fn set_phase(phase: &'static str) {
    if let Ok(mut current) = PHASE.lock() {
        *current = phase;
    }
}

fn phase() -> &'static str {
    PHASE.lock().map(|p| *p).unwrap_or("?")
}

/// `mem` event: working set and private bytes of this process (`managedMb` is 0: there is no managed heap).
pub fn memory(phase: &str) {
    if !enabled() {
        return;
    }
    let (working, private) = process_memory();
    write(
        "mem",
        json!({ "phase": phase, "workingSetMb": round1(working), "privateMb": round1(private), "managedMb": 0.0 }),
    );
}

/// Stalls so far (a scroll phase records its own count).
pub fn stall_count() -> u64 {
    STALLS.load(Ordering::Relaxed)
}

/// `end` event; the runner stops the process after it.
pub fn end(exit: i32) {
    let stalls = STALLS.load(Ordering::Relaxed);
    let worst = WORST_STALL_US.load(Ordering::Relaxed) as f64 / 1000.0;
    write("end", json!({ "exit": exit, "stallCount": stalls, "stalls": stalls, "worstStallMs": round1(worst) }));
}

/// Writes `error` + `end` when the app panics during a bench run.
pub fn install_panic_hook() {
    if !enabled() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write("error", json!({ "what": "panic", "exception": info.to_string() }));
        end(1);
        previous(info);
    }));
}

/// UI-thread stall monitor: a foreground task sleeps 10 ms at a time; when it wakes more than 50 ms late, the UI
/// thread was busy, and a `stall` event records how long and when.
pub fn start_stall_monitor(cx: &mut App) {
    if !enabled() {
        return;
    }
    let executor = cx.background_executor().clone();
    cx.spawn(async move |_| {
        const TICK: Duration = Duration::from_millis(10);
        loop {
            let started = Instant::now();
            let started_utc = utc_now();
            executor.timer(TICK).await;
            let late = started.elapsed().saturating_sub(TICK);
            if late > Duration::from_millis(50) {
                STALLS.fetch_add(1, Ordering::Relaxed);
                WORST_STALL_US.fetch_max(late.as_micros() as u64, Ordering::Relaxed);
                write(
                    "stall",
                    json!({ "ms": round1(late.as_secs_f64() * 1000.0), "at": round3(started_utc + 10.0), "phase": phase() }),
                );
            }
        }
    })
    .detach();
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

#[cfg(windows)]
fn process_memory() -> (f64, f64) {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, cb: u32) -> i32;
    }
    let mut counters = Counters { cb: std::mem::size_of::<Counters>() as u32, ..Default::default() };
    // -1 is GetCurrentProcess()'s pseudo handle.
    let ok = unsafe { K32GetProcessMemoryInfo(-1, &mut counters, counters.cb) } != 0;
    if !ok {
        return (0.0, 0.0);
    }
    const MB: f64 = 1024.0 * 1024.0;
    (counters.working_set_size as f64 / MB, counters.private_usage as f64 / MB)
}

/// Linux: resident set size and its anonymous part (what the process itself allocated) from `/proc/self/status`.
#[cfg(target_os = "linux")]
fn process_memory() -> (f64, f64) {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else { return (0.0, 0.0) };
    (status_megabytes(&status, "VmRSS"), status_megabytes(&status, "RssAnon"))
}

/// The value of a `Name:   12345 kB` line of `/proc/self/status` in megabytes (0 when absent).
#[cfg(any(target_os = "linux", test))]
fn status_megabytes(status: &str, name: &str) -> f64 {
    status
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':')?.trim().strip_suffix("kB"))
        .and_then(|kilobytes| kilobytes.trim().parse::<f64>().ok())
        .map_or(0.0, |kilobytes| kilobytes / 1024.0)
}

/// Other systems: not measured.
#[cfg(not(any(windows, target_os = "linux")))]
fn process_memory() -> (f64, f64) {
    (0.0, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_line_is_read_in_megabytes() {
        let status = "Name:\tsimple-git-desktop\nVmRSS:\t  204800 kB\nRssAnon:\t  102400 kB\nRssAnonX:\t 5 kB\n";
        assert_eq!(status_megabytes(status, "VmRSS"), 200.0);
        assert_eq!(status_megabytes(status, "RssAnon"), 100.0);
        assert_eq!(status_megabytes(status, "VmSwap"), 0.0);
    }
}
