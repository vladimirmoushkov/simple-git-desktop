//! The shell: window rules and the root view models. Port of `Shell/` (`ShellViewModel`, `StatusViewModel`, the read
//! side of `TitleBarViewModel`, `ViewState`, `WindowSizing`).

mod composer_view_model;
mod shell_view_model;
mod status_view_model;
mod title_bar_view_model;
mod view_state;
mod window_sizing;

pub use composer_view_model::{
    ComposerEvent, ComposerViewModel, EDIT_IDENTITIES_COMMAND, IdentityOption, SUMMARY_LIMIT,
};
pub use shell_view_model::{BARE_HAS_NO_CHANGES, ShellOptions, ShellViewModel};
pub use status_view_model::{StatusMode, StatusViewModel};
pub use title_bar_view_model::TitleBarViewModel;
pub use view_state::{ViewState, ViewStateKind};
pub use window_sizing::{WindowFit, WindowSizing};
