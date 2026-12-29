//! The shell: window rules and the root view models. Port of `Shell/` (`ShellViewModel`, `StatusViewModel`, the read
//! side of `TitleBarViewModel`, `ViewState`, `WindowSizing`).

mod composer_view_model;
mod shell_view_model;
mod status_view_model;
mod sync_card_view_model;
mod sync_view_model;
mod title_bar_view_model;
mod view_state;
mod window_place;
mod window_sizing;

pub use composer_view_model::{
    ComposerEvent, ComposerViewModel, EDIT_IDENTITIES_COMMAND, IdentityOption, SUMMARY_LIMIT,
};
pub use shell_view_model::{BARE_HAS_NO_CHANGES, SettingsOptions, ShellOptions, ShellViewModel};
pub use status_view_model::{StatusMode, StatusViewModel};
pub use sync_card_view_model::{
    CLOSE_DELAY, FOCUS_DELAY, HOVER_DELAY, MENU_RETURN, READING_DELAY, SyncCardEvent, SyncCardReader, SyncCardViewModel,
};
pub use sync_view_model::{CONFIGURE_REMOTE, SyncCell, SyncViewModel};
pub use title_bar_view_model::{TitleBarEvent, TitleBarViewModel, TitleSelectors, row_stamp};
pub use view_state::{ViewState, ViewStateKind};
pub use window_place::{Opening, ScreenArea, WindowState, remember, restore};
pub use window_sizing::{WindowFit, WindowSizing};
