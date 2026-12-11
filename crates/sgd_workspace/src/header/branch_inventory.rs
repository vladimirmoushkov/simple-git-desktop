//! Port of `Header/BranchInventory.cs`: upstream details of every local branch and the remote-tracking branch names.
//!
//! Deviation: the read itself is `sgd_core::Git::read_branch_details` (`crates/sgd_core/src/branch_details.rs`), because
//! Core owns libgit2 here; the C# class reads them with a short-lived LibGit2Sharp handle in the workspace layer. This
//! module keeps the C# names for the types the selectors use.

pub use sgd_core::{BranchDetails, BranchTracking};
