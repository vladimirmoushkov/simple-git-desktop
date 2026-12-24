//! Git LFS without the `git-lfs` program, which starts `git` itself. The design, with what was measured against git-lfs,
//! is `artifacts/nogit/design/lfs.md`.
//!
//! The parts are opened one after the other; what is not open is refused by name. Open now: the pointers themselves
//! ([`pointer`]), what `filter=lfs` means in a repository ([`settings`]) and the guard of a push ([`outgoing`]).

pub(crate) mod hook;
pub(crate) mod only_here;
pub(crate) mod outgoing;
pub(crate) mod pointer;
pub(crate) mod settings;
