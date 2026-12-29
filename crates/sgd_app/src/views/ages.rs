//! The ages in the rows ("5 minutes ago"): counted when a row is drawn, never kept, and drawn again while the window
//! stands open.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui::{App, Context, Global, Task, Window};
use sgd_workspace::threading::Clock;

/// The smallest step an age has is a minute; half of it keeps an age from being a whole minute behind.
const EVERY: Duration = Duration::from_secs(30);

struct AgeClock(Arc<dyn Clock>);

impl Global for AgeClock {}

/// The ages are counted by `clock` from now on (the workspace's own; a test moves it by hand).
pub fn count_by(clock: Arc<dyn Clock>, cx: &mut App) {
    cx.set_global(AgeClock(clock));
}

/// The moment the ages are counted to.
pub fn now(cx: &App) -> DateTime<Utc> {
    cx.try_global::<AgeClock>().map_or_else(Utc::now, |clock| clock.0.now())
}

/// Draws the window again every 30 seconds, until the task is dropped. Nothing is read for it.
pub fn redraw<T: 'static>(window: &Window, cx: &mut Context<T>) -> Task<()> {
    cx.spawn_in(window, async move |_, cx| {
        loop {
            cx.background_executor().timer(EVERY).await;
            if cx.update(|window, _| window.refresh()).is_err() {
                return;
            }
        }
    })
}
