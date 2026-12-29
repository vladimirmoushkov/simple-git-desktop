//! Wave 2 of the no-Git runtime (spec task 5b): the production local writes of `sgd_core::native_write` (initialise,
//! configure, commit, branch create / delete / rename / switch, hooks) against real Git as the oracle.
//!
//! Isolation: every Git this file starts, and the engine under test, get the same private `HOME`, `XDG_CONFIG_HOME`,
//! a `GIT_CONFIG_GLOBAL` file inside it and `GIT_CONFIG_NOSYSTEM=1`; nothing reads the user's configuration. The
//! variables are handed to `Git::native` explicitly (libgit2's search paths are process-wide, and every test uses the
//! same ones, as the engine's contract requires) and to each oracle process through its environment.
//!
//! Evidence lines (`EVIDENCE|topic|...`) go to stdout and to `NATIVE_WRITE_EVIDENCE` when set.

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/git_does.rs"]
mod git_does;
mod support;

mod branches;
mod commit;
mod concurrency;
mod f1f2_twins;
mod g2_attributes;
mod g2_common;
mod g2_f01_submodule;
mod g2_f02_case;
mod g2_f03_staged;
mod g2_f04_lock_order;
mod g2_f05_rename;
mod g2_f06_ita;
mod g2_f07_head_order;
mod g2_f08_head;
mod g2_f09_hooks;
mod g2_f10_config;
mod g2_f11_state;
mod g2_f13_commit;
mod g2_gaps;
mod g2_part2;
mod g2fix10_detach;
mod g2fix11_case;
mod g2fix2_failures;
mod g2fix2_worktree;
mod g2fix3_notes;
mod g2fix3_writer;
mod g2fix4;
mod g2fix5;
mod g2fix6;
mod g2fix7;
mod g2fix8_removal;
mod g2fix9_speed;
mod h1_aliases;
mod h2b_created;
mod held_locks;
mod hooks;
mod init;
mod interrupted_merge;
mod interrupted_rename;
mod l19_setup_include;
mod l1_twins;
mod packed_bytes;
mod r2_findings;
mod seen_state;
mod t5d_commit_pick;
mod t5d_merge;
mod t5d_pick;
mod t5d_rewrite;
mod t5d_state;
mod unfinished_file;

/// The merges, cherry-picks and squashes (`native_sha256_writes` and `native_write_generated` have the other writes).
#[test]
fn with_sha256_names() {
    // (the removal of a worktree is refused there)
    common::these_with_sha256_names(
        &["t5d_", "l1_twins::", "interrupted_merge::", "seen_state::", "g2fix10_detach::"],
        &["removing_a_worktree_names"],
    );
}

/// Those that have something to show only on a disk that holds one of two clashing names.
#[test]
fn where_capitals_do_not_count() {
    common::these_on_both_disks_that_ignore_capitals(&["l1_twins::"]);
}
