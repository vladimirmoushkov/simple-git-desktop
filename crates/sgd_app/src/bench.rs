//! Bench hooks (lead-owned): trace events at presented frames and the scenario driver. No-ops unless the bench
//! runner traces this process (`sgd_trace::enabled()`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Window};
use serde_json::json;

/// Panic hook and stall monitor; call once at start.
pub fn init(cx: &mut App) {
    sgd_trace::install_panic_hook();
    sgd_trace::start_stall_monitor(cx);
}

/// Runs `f` with the presented time of the frame being drawn now. Call it while rendering or painting: GPUI on
/// Windows draws and presents inside one app update, and deferred work runs when that update ends, i.e. after
/// `Present` returned.
pub fn on_presented(cx: &mut App, f: impl FnOnce(f64, &mut App) + 'static) {
    let committed = sgd_trace::utc_now();
    cx.defer(move |cx| {
        let presented = sgd_trace::utc_now();
        let _ = committed;
        f(presented, cx);
    });
}

/// Startup milestones for the hello window (de-risk): `window` and `usable` at the first presented frame, then the
/// cold-launch scenario's end.
pub fn first_frame(_window: &mut Window, cx: &mut App, done: Rc<Cell<bool>>) {
    if !sgd_trace::enabled() || done.replace(true) {
        return;
    }
    on_presented(cx, |utc, cx| {
        sgd_trace::write_at("window", utc, json!({}));
        sgd_trace::write_at("usable", utc, json!({}));
        sgd_trace::memory("usable");
        sgd_trace::write("bench", json!({ "input": "none", "name": sgd_trace::scenario().unwrap_or("manual") }));
        let executor = cx.background_executor().clone();
        cx.spawn(async move |_| {
            executor.timer(Duration::from_millis(800)).await;
            sgd_trace::memory("end");
            sgd_trace::end(0);
        })
        .detach();
    });
}
