//! Simple Git Desktop on GPUI: the window and its views over `sgd_workspace`'s view models (read-only so far).

pub mod app;
pub mod assets;
pub mod bench;
pub mod cli;
pub mod comparison;
pub mod controls;
pub mod dialogs;
pub mod kit;
pub mod palette;
pub mod platform;
#[cfg(feature = "selfcheck")]
pub mod selfcheck;
pub mod text_input;
pub mod views;
mod window_place;
pub mod workspace;
