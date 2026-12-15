//! Reading comparisons. Port of `Comparison/` (`ComparisonService`: the cached, stamped diff read).

mod comparison_service;
pub mod find;
pub mod timings;

pub use comparison_service::{ComparisonKey, ComparisonService, FileStamp, Loaded, WorktreeStamp};
