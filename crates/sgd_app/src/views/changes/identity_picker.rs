//! The composer's identity picker: the flyout of the identity chip (who the next commit is by).
//!
//! TODO(port): `Views/ComposerView.axaml` (`IdentityChip`'s flyout) over `ComposerViewModel`'s identity options
//! (`IdentityOption`): the profiles, "Use for this repository", "Edit identities…" (`settings.editIdentities`). Open it
//! from the chip in `composer.rs`, as `title_bar::selector` opens from a chip (a `deferred(anchored(..))` child).
