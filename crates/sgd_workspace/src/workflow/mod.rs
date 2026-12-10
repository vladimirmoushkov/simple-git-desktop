//! Workflows and their rules. Port of `Workflow/`: the workspace controller and the Changes, History, comparison and
//! stash workflows as GPUI entities, their items, and the pure rules and stores.

mod change_selection;
mod changes_workflow;
mod checkout_watch;
mod cherry_pick_rules;
mod commit_markdown;
mod comparison_workflow;
mod conflict_kind;
mod draft_store;
mod history_rules;
mod history_workflow;
mod items;
mod startup_read;
mod stash_workflow;
mod workspace_controller;

pub use change_selection::{ChangeSection, ChangeSelection};
pub use changes_workflow::{AfterWrite, ChangesEvent, ChangesWorkflow, FileList};
pub use checkout_watch::{CheckoutWatch, Root};
pub use cherry_pick_rules::{CherryPickPlan, CherryPickRules, MissingCommits};
pub use commit_markdown::{CommitMarkdown, MarkdownBlock, MarkdownBlockKind, MarkdownRun};
pub use comparison_workflow::{ComparisonDocument, ComparisonEvent, ComparisonWorkflow, Timings};
pub use conflict_kind::ConflictKind;
pub use draft_store::{Draft, DraftStore};
pub use history_rules::{Eligibility, HistoryRules, SquashPlan};
pub use history_workflow::{HistoryEvent, HistoryPage, HistoryPageKey, HistoryWorkflow, PAGE_SIZE, ParentChoice};
pub use items::{CommitItem, FileItem, FileStatusKind};
pub use startup_read::StartupRead;
pub use stash_workflow::StashWorkflow;
pub use workspace_controller::{WorkspaceController, WorkspaceEvent, WorkspaceSession, WorkspaceView, display};
