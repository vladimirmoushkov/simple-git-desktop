//! The title bar's logic: the header actions (branches, worktrees, the repository registry, switching with changes,
//! sync), their dialogs, the rules behind them and the sync card's reads. Port of `src/SimpleGit.Workspace/Header/`.

mod branch_inventory;
mod close_guard;
mod header_actions;
mod header_actions_branches;
mod header_actions_large_files;
mod header_actions_registry;
mod header_actions_switch_downloads;
mod header_actions_switch_with_changes;
mod header_actions_sync;
mod header_actions_worktrees;
mod header_cache;
mod header_dialogs;
mod hooks;
mod repository_registry;
mod sync_card_reads;
mod sync_card_rules;
mod sync_rules;

pub use branch_inventory::{BranchDetails, BranchTracking};
pub use close_guard::{CloseAction, CloseGuard};
pub use header_actions::{BLOCKED_BY_WRITE, CHECKOUT_CHANGED, HeaderActions, HeaderDeps, HeaderGates, RowTarget};
pub(crate) use header_actions_branches::{noted, short_notice};
pub use header_actions_large_files::LargeFilesLook;
pub use header_actions_sync::SyncTransport;
pub use header_cache::HeaderCache;
pub use header_dialogs::*;
pub use hooks::{AuthenticationChoice, HeaderHooks, NoHeaderHooks, default_may_prompt};
pub use repository_registry::{RepositoryRegistry, WorktreeRules};
pub use sync_card_reads::SyncCardReads;
pub use sync_card_rules::*;
pub use sync_rules::*;
