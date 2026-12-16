//! Time and waiting helpers for the foundation. Port of the parts of `Threading/Threading.cs` that the settings and
//! drafts need, and of the tests' `ManualTime`.
//!
//! The C# file also holds `IUiDispatcher`, `InlineDispatcher`, `ObservableObject` and `LatestRequest`. The first three
//! have no GPUI counterpart (the foreground executor and `cx.notify()` replace them). `LatestRequest` ("latest
//! request wins") becomes a stored `Task` plus a generation number in each view model (docs/RUST.md); `cancelled`
//! waits for an operation's `Cancel` (C#: `Token.Register` posting to the UI thread).

mod cancellation;
mod clock;
mod guarded;
mod signal;

pub use cancellation::{cancelled, unless_cancelled};
pub use clock::{Clock, ManualClock, SystemClock, TimerHandle};
pub use guarded::{InternalError, caught, caught_into, guarded, guarded_read};
pub use signal::Signal;
