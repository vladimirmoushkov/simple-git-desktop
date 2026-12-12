//! The title bar's selectors: rows, filtering and loading. Port of `Selectors/` (`SelectorItem`, `SelectorViewModel`,
//! `RepositorySelectorItems`).

mod repository_selector_items;
mod selector_item;
mod selector_view_model;

pub use repository_selector_items::{BranchItem, RepositoryItem, WorktreeItem};
pub use selector_item::{SelectorFilter, SelectorItem, SelectorRowAction};
pub use selector_view_model::{
    Accept, BeforeOpen, Job, PrepareRead, PrepareStamp, SelectorEvent, SelectorRow, SelectorSource, SelectorViewModel,
};

#[cfg(test)]
mod tests;
