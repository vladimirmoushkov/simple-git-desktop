//! Staging, unstaging and staging lines without a Git program (`sgd_core::native_write::staging`) against real Git as
//! the oracle: the same action in two copies of a disposable repository, one by the commands a person types and one by the
//! built-in engine, then the index (entries, flags, stat data, resolve-undo, tree), the objects, the status and the
//! working files are compared. Isolation as in `native_local_writes`: a private `HOME`, a private global
//! configuration and `GIT_CONFIG_NOSYSTEM=1` for the engine and for every oracle process.
//!
//! Evidence lines (`EVIDENCE|topic|...`) go to stdout and to `NATIVE_WRITE_EVIDENCE` when set.
//! The generated comparison reads `STAGING_SEED` (a number; printed at the start) and `STAGING_ROUNDS`.

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/git_does.rs"]
mod git_does;
#[path = "../native_write/rawindex.rs"]
#[allow(dead_code)]
mod rawindex;
#[path = "../native_local_writes/support.rs"]
mod support;

mod attributes_gone;
mod compare;
mod g2fix;
mod lines;
mod linked;
mod racy;
mod random;
mod scenarios;
mod sparse;
mod timing;
