//! Git LFS without the `git-lfs` program, which starts `git` itself. The design, with what was measured against git-lfs,
//! is `artifacts/nogit/design/lfs.md`.
//!
//! The parts are opened one after the other; what is not open is refused by name. Open now: the pointers themselves
//! ([`pointer`]), what `filter=lfs` means in a repository ([`settings`]), the guard of a push ([`outgoing`]), and what a move
//! of the working folder needs: the local store ([`store`]), the content of a file written ([`smudge`]) and of one that goes
//! ([`leaving`]). A changed file goes into a stash ([`entering`]). A switch also gets what is missing from the server first ([`bring`]).

pub(crate) mod ahead;
pub(crate) mod asking;
pub(crate) mod batch;
pub(crate) mod bring;
pub(crate) mod digest;
pub(crate) mod endpoint;
pub(crate) mod entering;
pub(crate) mod fetch;
pub(crate) mod folder;
pub(crate) mod hook;
pub(crate) mod http;
pub(crate) mod leaving;
pub(crate) mod left_out;
pub(crate) mod locks;
pub(crate) mod net;
pub(crate) mod not_had;
pub(crate) mod only_here;
pub(crate) mod outgoing;
mod owner;
pub(crate) mod part;
pub(crate) mod pointer;
pub(crate) mod rules_ahead;
pub(crate) mod send;
pub(crate) mod settings;
pub(crate) mod smudge;
pub(crate) mod space;
pub(crate) mod ssh_sign_in;
pub(crate) mod store;
pub(crate) mod upload;
pub(crate) mod waiting;

#[cfg(test)]
mod fetch_tests;
#[cfg(test)]
mod net_tests;
#[cfg(test)]
mod secrets_tests;
#[cfg(test)]
mod send_tests;
