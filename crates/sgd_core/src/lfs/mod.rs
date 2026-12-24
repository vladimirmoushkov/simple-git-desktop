//! Git LFS without the `git-lfs` program, which starts `git` itself. The design, with what was measured against git-lfs,
//! is `artifacts/nogit/design/lfs.md`.
//!
//! The parts are opened one after the other; what is not open is refused by name. Open now: the pointers themselves
//! ([`pointer`]), what `filter=lfs` means in a repository ([`settings`]), the guard of a push ([`outgoing`]), and what a move
//! of the working folder needs: the local store ([`store`]), the content of a file written ([`smudge`]) and of one that goes
//! ([`leaving`]). Being built: the download, so far which server is asked ([`endpoint`]) and in what words ([`batch`]).

// (called by the download, which is not there yet)
#[allow(dead_code)]
pub(crate) mod batch;
#[allow(dead_code)]
pub(crate) mod endpoint;
#[allow(dead_code)]
pub(crate) mod fetch;
pub(crate) mod hook;
#[allow(dead_code)]
pub(crate) mod http;
pub(crate) mod leaving;
#[allow(dead_code)]
pub(crate) mod net;
pub(crate) mod only_here;
pub(crate) mod outgoing;
#[allow(dead_code)]
pub(crate) mod part;
pub(crate) mod pointer;
pub(crate) mod settings;
pub(crate) mod smudge;
pub(crate) mod space;
pub(crate) mod store;

#[cfg(test)]
mod fetch_tests;
#[cfg(all(test, unix))]
mod net_tests;
#[cfg(test)]
mod secrets_tests;
