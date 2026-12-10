//! Time and waiting helpers for the foundation. Port of the parts of `Threading/Threading.cs` that the settings and
//! drafts need, and of the tests' `ManualTime`.
//!
//! The C# file also holds `IUiDispatcher`, `InlineDispatcher`, `ObservableObject` and `LatestRequest`. The first three
//! have no GPUI counterpart (the foreground executor and `cx.notify()` replace them). `LatestRequest` ("latest
//! request wins") becomes a stored `Task` plus a generation number in each view model (docs/RUST.md); a shared helper
//! waits for sgd_core's `Cancel` to be merged.

mod clock;
mod signal;

pub use clock::{Clock, ManualClock, SystemClock, TimerHandle};
pub use signal::Signal;
