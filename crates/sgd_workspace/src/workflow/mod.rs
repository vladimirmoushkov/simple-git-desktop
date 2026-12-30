//! Workflows and their rules. Port of `Workflow/`: the workspace controller and the Changes, History, comparison and
//! stash workflows as GPUI entities, their items, and the pure rules and stores.

mod change_selection;
mod changes_actions;
mod changes_workflow;
mod checkout_watch;
mod cherry_pick_actions;
mod cherry_pick_banner;
mod cherry_pick_dialog;
mod cherry_pick_rules;
mod commit_editor_dialog;
mod commit_identity;
mod commit_markdown;
mod compare_workflow;
mod comparison_workflow;
mod conflict_kind;
mod draft_store;
mod find_workflow;
mod history_actions;
mod history_dialogs;
mod history_rules;
mod history_workflow;
mod interrupted_merge;
mod items;
mod line_staging;
mod merge_actions;
mod startup_read;
mod stash_actions;
mod stash_workflow;
mod stopped_switch;
mod submodule_actions;
mod submodule_dialogs;
mod submodule_scan;
mod submodules_workflow;
mod undo_commit_dialog;
mod workspace_controller;

pub(crate) use change_selection::group;
pub use change_selection::{ChangeSection, ChangeSelection};
pub use changes_actions::{ChangesActions, discard_question_sample};
pub use changes_workflow::{AfterWrite, ChangesEvent, ChangesWorkflow, FileList};
pub use checkout_watch::{CheckoutWatch, Root};
pub use cherry_pick_actions::CherryPickActions;
pub use cherry_pick_banner::{CherryPickBanner, CherryPickEvent, CherryPickStep, CherryPickStepKind};
pub use cherry_pick_dialog::{CherryPickDialog, MergeParentChoice, PickedCommit};
pub use cherry_pick_rules::{CherryPickPlan, CherryPickRules, MissingCommits};
pub use commit_editor_dialog::CommitEditorDialog;
pub use commit_identity::{CommitIdentity, ComposerIdentity};
pub use commit_markdown::{CommitMarkdown, MarkdownBlock, MarkdownBlockKind, MarkdownRun};
pub use compare_workflow::{COMPARE_PLACEHOLDER, CompareEvent, CompareSide, CompareView, CompareWorkflow};
pub use comparison_workflow::{ComparisonDocument, ComparisonEvent, ComparisonWorkflow, Timings};
pub use conflict_kind::ConflictKind;
#[cfg(any(test, feature = "test-support"))]
pub use draft_store::test_hooks as draft_test_hooks;
pub use draft_store::{Draft, DraftStore};
pub use find_workflow::{FIND_DELAY, FindCommit, FindEvent, FindQuestion, FindRow, FindWorkflow, FoundFile, FoundView};
pub use history_actions::{HistoryActions, HistoryPlatform, file_history_refusal, show_file_history};
pub use history_dialogs::{SquashDialog, SquashedCommit};
pub use history_rules::{Eligibility, HistoryRules, SquashPlan};
pub use history_workflow::{
    FileHistoryOf, HistoryBranch, HistoryEvent, HistoryPage, HistoryPageKey, HistoryWorkflow, PAGE_SIZE, ParentChoice,
};
pub use interrupted_merge::{InterruptedMergeAction, InterruptedMergeBanner, interrupted_merge_text};
pub use items::{CommitItem, FileItem, FileStatusKind};
pub use line_staging::{
    LineAction, LineStaging, LineStagingEvent, StagedLines, action_for, band_rows, hunk_of, hunk_rows, line_id, pick_of,
};
pub use merge_actions::{AbortMergeDialog, MergeActions, MergeLoss};
pub use startup_read::{Finder, Remembered, StartupRead};
pub use stash_actions::{StashActions, StashDialog};
pub use stash_workflow::{StashEvent, StashItem, StashNavigation, StashPage, StashWorkflow};
pub use stopped_switch::{StoppedSwitchBanner, finish_switch_text, go_back_text, stopped_switch_text};
pub use submodule_actions::SubmoduleActions;
pub use submodule_dialogs::AddSubmoduleDialog;
pub use submodule_scan::{INSIDE_LIMIT, SubmoduleScan, SubmoduleScanEvent};
pub use submodules_workflow::{
    SubmoduleCommitLine, SubmoduleDetail, SubmoduleItem, SubmoduleStateKind, SubmodulesEvent, SubmodulesWorkflow,
};
pub use undo_commit_dialog::UndoCommitDialog;
pub use workspace_controller::{
    WorkspaceController, WorkspaceEvent, WorkspaceSession, WorkspaceView, display, unknown_reason, unknown_state,
};
pub(crate) use workspace_controller::{unread_notice, unread_short};
