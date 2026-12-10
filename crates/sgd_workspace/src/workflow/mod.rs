//! Workflows and their rules. Port of `Workflow/`: the comparison workflow and the items as GPUI entities and rows,
//! and the pure rules and stores.

mod change_selection;
mod cherry_pick_rules;
mod commit_markdown;
mod comparison_workflow;
mod conflict_kind;
mod draft_store;
mod history_rules;
mod items;

pub use change_selection::{ChangeSection, ChangeSelection};
pub use cherry_pick_rules::{CherryPickPlan, CherryPickRules, MissingCommits};
pub use commit_markdown::{CommitMarkdown, MarkdownBlock, MarkdownBlockKind, MarkdownRun};
pub use comparison_workflow::{ComparisonDocument, ComparisonEvent, ComparisonWorkflow, Timings};
pub use conflict_kind::ConflictKind;
pub use draft_store::{Draft, DraftStore};
pub use history_rules::{Eligibility, HistoryRules, SquashPlan};
pub use items::{CommitItem, FileItem, FileStatusKind};
