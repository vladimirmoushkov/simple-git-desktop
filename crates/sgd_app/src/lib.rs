//! Simple Git Desktop on GPUI: the window and its views over `sgd_workspace`'s view models (read-only so far).

pub mod app;
pub mod assets;
#[cfg(windows)]
pub mod bench;
// The bench driver posts Win32 input; elsewhere its entry points do nothing.
#[cfg(not(windows))]
#[path = "bench_unsupported.rs"]
pub mod bench;
pub mod comparison;
pub mod controls;
pub mod dialogs;
pub mod items;
pub mod kit;
pub mod palette;
pub mod platform;
pub mod selector;
pub mod sidebar;
pub mod text_input;
pub mod title_bar;
pub mod workspace;
