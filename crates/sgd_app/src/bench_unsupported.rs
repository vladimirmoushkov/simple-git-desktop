//! The bench driver outside Windows: nothing. `bench.rs` drives scenarios with posted Win32 input for the Windows
//! bench runner (`tools/README.md`); on macOS and Linux the app never starts a scenario, so these entry points only
//! keep the callers the same on every system.

use gpui::{App, Entity, Window};

use crate::workspace::Workspace;

pub fn init(_cx: &mut App) {}

pub fn frame_painted(_window: &mut Window, _cx: &mut App) {}

pub fn start(_workspace: &Entity<Workspace>, _window: &mut Window, _cx: &mut App) {}
