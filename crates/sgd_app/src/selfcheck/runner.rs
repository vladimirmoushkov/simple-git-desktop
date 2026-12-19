//! Runs an area's checks in this process: each in a `TestAppContext` of its own, exactly as `#[gpui::test]` sets one
//! up and tears it down, and reports a panic (a failed assertion) as a failed check with its message and place.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui::{TestAppContext, TestDispatcher};

use super::isolation::Isolation;
use super::registry::{Check, checks_of};

/// The message and place of the latest panic, kept by the hook while the check unwinds.
static LAST_PANIC: Mutex<Option<String>> = Mutex::new(None);

/// A check that takes longer than this is marked slow in the output (the machine may be busy).
const SLOW: Duration = Duration::from_secs(20);

/// Runs `area`'s checks (those whose name contains `filter`) and returns the exit code: 0 all passed, 1 a check
/// failed or there was none to run, 2 the environment could not be prepared. `list` only prints the names.
pub fn run_area(area: &str, filter: Option<&str>, list: bool) -> i32 {
    let checks = checks_of(area, filter);
    if list {
        for check in &checks {
            println!("{}", check.display_name());
        }
        return 0;
    }
    println!("=== {area}: {} checks ===", checks.len());
    if checks.is_empty() {
        // A build without its checks must never look like a pass.
        println!(
            "FAIL  no checks are registered for {area}{}",
            filter.map(|f| format!(" with \u{201c}{f}\u{201d}")).unwrap_or_default()
        );
        return 1;
    }
    let isolation = match Isolation::enter() {
        Ok(isolation) => isolation,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    install_panic_hook();
    // A thread of its own with a large stack: the main thread's is small on Windows, and the view tests run on
    // libtest threads of 2 MiB or more under `cargo test`.
    let worker = std::thread::Builder::new()
        .name("selfcheck".into())
        .stack_size(64 << 20)
        .spawn(move || run_all(&checks))
        .expect("start the self-check thread");
    let code = worker.join().unwrap_or(1);
    drop(isolation);
    code
}

fn run_all(checks: &[&'static Check]) -> i32 {
    let started = Instant::now();
    let (mut passed, mut failed) = (0, 0);
    let mut failures = Vec::new();
    for check in checks {
        let begin = Instant::now();
        let asked_before = sgd_core::Git::cli_attempts_total();
        let mut outcome = run_one(check);
        let seconds = begin.elapsed();
        // No check starts a Git program, or asks for one the engine cannot do yet: the checks run on a machine that has
        // none. (`cli_attempts_total` counts every built-in engine of the process, one check at a time here.)
        let asked = sgd_core::Git::cli_attempts_total().saturating_sub(asked_before);
        if asked > 0 {
            let note =
                format!("the built-in engine was asked for a Git program {asked} time(s): see its notices above");
            outcome = match outcome {
                Ok(()) => Err(note),
                Err(message) => Err(format!("{message}\n{note}")),
            };
        }
        let slow = if seconds > SLOW { "  (slow)" } else { "" };
        match outcome {
            Ok(()) => {
                passed += 1;
                println!("PASS  {}  {:.2} s{slow}", check.display_name(), seconds.as_secs_f64());
            }
            Err(message) => {
                failed += 1;
                println!("FAIL  {}  {:.2} s{slow}", check.display_name(), seconds.as_secs_f64());
                for line in message.lines() {
                    println!("      {line}");
                }
                failures.push(check.display_name());
            }
        }
    }
    println!("--- {passed} passed, {failed} failed, {:.1} s", started.elapsed().as_secs_f64());
    for name in &failures {
        println!("FAILED: {name}");
    }
    i32::from(failed > 0)
}

/// One check on a fresh test context: what `#[gpui::test]` generates for `fn(cx: &mut TestAppContext)`.
fn run_one(check: &'static Check) -> Result<(), String> {
    LAST_PANIC.lock().unwrap().take();
    let (name, run) = (check.name, check.run);
    let result = catch_unwind(AssertUnwindSafe(|| {
        gpui::run_test(
            1,
            &[],
            0,
            &mut |dispatcher: TestDispatcher, _seed: u64| {
                let mut cx = TestAppContext::build(dispatcher.clone(), Some(name));
                let _entity_refcounts = cx.app.borrow().ref_counts_drop_handle();
                run(&mut cx);
                cx.run_until_parked();
                cx.update(|cx| {
                    cx.background_executor().forbid_parking();
                    cx.quit();
                });
                cx.run_until_parked();
                drop(cx);
                dispatcher.drain_tasks();
                drop(dispatcher);
            },
            None,
        );
    }));
    match result {
        Ok(()) => Ok(()),
        Err(payload) => {
            let recorded = LAST_PANIC.lock().unwrap().take();
            let text = recorded.unwrap_or_else(|| payload_text(payload.as_ref()));
            // The payload may itself unwind when dropped.
            std::mem::forget(payload);
            Err(text)
        }
    }
}

fn payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| text.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a check panicked".into())
}

/// Collects a panic's message and place instead of printing Rust's own report, so the output has one report per check.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|at| format!("{}:{}", at.file(), at.line())).unwrap_or_default();
        let message = payload_text(info.payload());
        *LAST_PANIC.lock().unwrap() = Some(format!("panicked at {place}\n{message}"));
    }));
}
