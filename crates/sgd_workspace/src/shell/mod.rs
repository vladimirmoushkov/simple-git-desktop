//! The shell: window rules and the root view models. Port of `Shell/` (`ViewState`, `WindowSizing`); the shell view
//! models come with the workspace controller.

mod view_state;
mod window_sizing;

pub use view_state::{ViewState, ViewStateKind};
pub use window_sizing::{WindowFit, WindowSizing};
