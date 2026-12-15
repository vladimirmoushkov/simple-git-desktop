//! Wave 1 prototype for the no-Git runtime (spec task 4, "Prototype gate"): can libgit2 perform the local writes
//! (index, refs, commits, checkout) safely next to terminal Git?
//!
//! Every test builds two repositories from one deterministic recipe, applies an operation with Git (the oracle, in
//! its own process) to one and with libgit2 to the other, and compares. Tests print `EVIDENCE|topic|...` lines
//! (`--nocapture`); when `NATIVE_WRITE_EVIDENCE` names a file they are appended to it as well.
//!
//! This file only prototypes: nothing here is product code, and nothing in `src/` was changed. The helpers that a
//! production port would need (the owned index lock, a retry loop, the hook scan) are written in the tests and
//! marked `PROTOTYPE:`; the port copies them into `sgd_core`.
//!
//! Run (through the build slot): `cargo test -p sgd_core --profile dev-opt --locked --test native_write_safety
//! --example write_probe -- --nocapture`.

mod common;
mod native_write;
