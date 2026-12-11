//! Port of `Workflow/CommitIdentity.cs`.
//!
//! The composer's view of the commit identity. The rules and their storage are the settings feature's
//! (`CommitIdentities`: choice per repository, App default that follows the default, R32's inheritance); this adds what
//! the chip and the commit need: whether it is usable, the text, and the override for Core.

use std::collections::HashSet;

use unicode_segmentation::UnicodeSegmentation;

use crate::settings::{
    AppSettings, CommitIdentities, ConfiguredGitAuthor, GitIdentity, RepositoryIdentityChoice, ResolvedIdentity,
};

/// C#: `ComposerIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerIdentity {
    pub identity: Option<GitIdentity>,
    pub source: String,
    /// What to hand to the commit: `None` when Git's own configuration already gives the identity.
    pub override_identity: Option<GitIdentity>,
}

impl ComposerIdentity {
    /// The source text while Git's author is being read.
    pub const READING_SOURCE: &'static str = "Reading the commit identity…";

    /// C#: `ComposerIdentity.Reading`.
    pub fn reading() -> Self {
        Self { identity: None, source: Self::READING_SOURCE.into(), override_identity: None }
    }

    pub fn is_usable(&self) -> bool {
        self.identity.as_ref().is_some_and(GitIdentity::is_complete)
    }

    pub fn display(&self) -> String {
        match &self.identity {
            Some(identity) if self.is_usable() => CommitIdentities::caption(identity),
            _ => "No commit identity".to_string(),
        }
    }

    /// Resolves with the settings feature's rules. `configured` is Git's author for the checkout (empty when it could
    /// not be read).
    pub fn resolve(settings: &AppSettings, common_directory: &str, configured: &ConfiguredGitAuthor) -> Self {
        let ResolvedIdentity { identity, source } =
            CommitIdentities::resolve(settings, common_directory, Some(configured));
        Self {
            identity,
            source,
            override_identity: CommitIdentities::commit_override(settings, common_directory, configured),
        }
    }

    /// What `choice` would give, without storing it (the picker's detail lines).
    pub fn preview(
        settings: &AppSettings,
        common_directory: &str,
        configured: &ConfiguredGitAuthor,
        choice: RepositoryIdentityChoice,
    ) -> Self {
        let mut probe = settings.clone();
        CommitIdentities::set_choice(&mut probe, common_directory, choice);
        Self::resolve(&probe, common_directory, configured)
    }
}

/// C#: `CommitIdentity` (presentation helpers for identities).
pub struct CommitIdentity;

impl CommitIdentity {
    /// Avatar initials from the first and last name parts (grapheme-safe); "·" without a name.
    pub fn initials(name: Option<&str>) -> String {
        let parts: Vec<&str> = name.unwrap_or("").split(' ').map(str::trim).filter(|part| !part.is_empty()).collect();
        let first = |part: &str| part.graphemes(true).next().map(str::to_uppercase).unwrap_or_default();
        match parts.as_slice() {
            [] => "·".to_string(),
            [only] => first(only),
            [head, .., last] => first(head) + &first(last),
        }
    }

    /// Saved profiles that are complete, without duplicates (detected identities are never added: inconsistency 15).
    pub fn profiles(settings: &AppSettings) -> Vec<GitIdentity> {
        let mut seen = HashSet::new();
        settings
            .author_profiles
            .iter()
            .filter(|profile| profile.is_complete())
            .filter(|profile| seen.insert((profile.name.trim().to_string(), profile.email.trim().to_lowercase())))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn robin() -> GitIdentity {
        GitIdentity::new("Robin Example", "robin@example.invalid")
    }

    const REPOSITORY: &str = r"C:\dev\orchard\.git";

    fn git(name: &str, email: &str, scope: &str) -> ConfiguredGitAuthor {
        ConfiguredGitAuthor::new(
            GitIdentity::new(name, email),
            (!email.is_empty()).then_some(scope),
            (!name.is_empty()).then_some(scope),
        )
    }

    fn settings(with_default: bool) -> AppSettings {
        let mut settings = AppSettings::default();
        if with_default {
            settings.default_author_name = Some("Default Person".into());
            settings.default_author_email = Some("default@example.invalid".into());
        }
        settings.author_profiles = vec![robin()];
        settings
    }

    // C#: ComposerIdentityTests.Automatic_uses_the_settings_rules_and_passes_no_override_when_Git_already_gives_it.
    #[test]
    fn automatic_uses_the_settings_rules_and_passes_no_override_when_git_already_gives_it() {
        let local = ComposerIdentity::resolve(
            &settings(true),
            REPOSITORY,
            &git("Local Name", "local@example.invalid", "local"),
        );
        assert_eq!(local.identity.as_ref().unwrap().name, "Local Name");
        assert_eq!(local.source, "Git repository configuration");
        assert_eq!(local.override_identity, None);

        // R32's inheritance: the app default wins over the global identity, so the commit passes it.
        let global =
            ComposerIdentity::resolve(&settings(true), REPOSITORY, &git("Global", "global@example.invalid", "global"));
        assert_eq!(global.identity.as_ref().unwrap().name, "Default Person");
        assert_eq!(global.identity, global.override_identity);

        let no_default =
            ComposerIdentity::resolve(&settings(false), REPOSITORY, &git("Global", "global@example.invalid", "global"));
        assert_eq!(no_default.identity.as_ref().unwrap().name, "Global");
        assert_eq!(no_default.override_identity, None);

        let none = ComposerIdentity::resolve(&settings(false), REPOSITORY, &git("", "", "global"));
        assert!(!none.is_usable());
        assert_eq!(none.display(), "No commit identity");
    }

    // C#: ComposerIdentityTests.A_profile_and_App_default_are_passed_to_the_commit_and_App_default_follows_the_default.
    #[test]
    fn a_profile_and_app_default_are_passed_to_the_commit_and_app_default_follows_the_default() {
        let mut settings = settings(true);
        CommitIdentities::set_choice(&mut settings, REPOSITORY, RepositoryIdentityChoice::profile(robin()));
        let chosen = ComposerIdentity::resolve(&settings, REPOSITORY, &git("Other", "other@example.invalid", "local"));
        assert_eq!(chosen.identity, Some(robin()));
        assert_eq!(chosen.override_identity, Some(robin()));

        CommitIdentities::set_choice(&mut settings, REPOSITORY, RepositoryIdentityChoice::AppDefault);
        assert!(settings.author_by_repository.is_empty());
        settings.default_author_name = Some("Renamed".into());
        let resolved = ComposerIdentity::resolve(&settings, REPOSITORY, &git("Git", "git@example.invalid", "local"));
        assert_eq!(resolved.identity.unwrap().name, "Renamed");
    }

    // C#: ComposerIdentityTests.Previewing_a_choice_does_not_store_it.
    #[test]
    fn previewing_a_choice_does_not_store_it() {
        let settings = settings(true);
        let preview = ComposerIdentity::preview(
            &settings,
            REPOSITORY,
            &git("Local", "local@example.invalid", "local"),
            RepositoryIdentityChoice::profile(robin()),
        );
        assert_eq!(preview.identity, Some(robin()));
        assert_eq!(CommitIdentities::choice_for(&settings, REPOSITORY), RepositoryIdentityChoice::Automatic);
    }

    // C#: ComposerIdentityTests.Profiles_are_the_saved_complete_ones_without_duplicates.
    #[test]
    fn profiles_are_the_saved_complete_ones_without_duplicates() {
        let other = GitIdentity::new("Default Person", "default@example.invalid");
        let settings = AppSettings {
            author_profiles: vec![
                robin(),
                GitIdentity::new("Robin Example", "ROBIN@example.invalid"),
                GitIdentity::new("", "x@example.invalid"),
                other.clone(),
            ],
            ..AppSettings::default()
        };
        assert_eq!(CommitIdentity::profiles(&settings), vec![robin(), other]);
    }

    // C#: ComposerIdentityTests.Initials_use_the_first_and_last_name.
    #[test]
    fn initials_use_the_first_and_last_name() {
        for (name, expected) in [
            (Some("Alex Morgan"), "AM"),
            (Some("Ada"), "A"),
            (Some("  "), "·"),
            (None, "·"),
            (Some("élodie de la tour"), "ÉT"),
        ] {
            assert_eq!(CommitIdentity::initials(name), expected, "{name:?}");
        }
    }
}
