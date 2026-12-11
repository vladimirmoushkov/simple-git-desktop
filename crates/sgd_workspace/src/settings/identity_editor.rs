//! Port of `Settings/IdentityEditor.cs`: the commit identity profiles being edited (R32's identities window): add,
//! edit, remove, plus detected identities offered with an explicit Add. Nothing is written until `apply_to`; the
//! owner decides when (the identities dialog's own Save, or the parent dialog's Save, inconsistency 15).
//!
//! Deviations: the editor is a plain value (C#: an observable object shared by reference between the parent dialog
//! and the identities dialog). The identities dialog owns one; a parent that wants the edits back reads the editor
//! out of the closed dialog. Entries are addressed by their index (C#: by object identity); `selected` is an index.
//! `add` and `replace` return an `InvalidArgument` (C#: `ArgumentException`) for an identity `check` refuses.

use std::collections::HashSet;

use sgd_core::InvalidArgument;

use super::{AppSettings, CommitIdentities, DetectedIdentity, GitIdentity};

/// A profile row: its current value and the saved profile it started from (`None` for one added now).
/// C#: `IdentityEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityEntry {
    original: Option<GitIdentity>,
    identity: GitIdentity,
}

impl IdentityEntry {
    pub fn new(original: Option<GitIdentity>, identity: GitIdentity) -> Self {
        Self { original, identity }
    }

    pub fn original(&self) -> Option<&GitIdentity> {
        self.original.as_ref()
    }

    pub fn identity(&self) -> &GitIdentity {
        &self.identity
    }

    pub fn name(&self) -> &str {
        &self.identity.name
    }

    pub fn email(&self) -> &str {
        &self.identity.email
    }

    pub fn caption(&self) -> String {
        CommitIdentities::caption(&self.identity)
    }
}

/// C#: `IdentityEditor`.
#[derive(Debug, Clone)]
pub struct IdentityEditor {
    originals: HashSet<GitIdentity>,
    entries: Vec<IdentityEntry>,
    suggestions: Vec<DetectedIdentity>,
    selected: Option<usize>,
    dirty: bool,
}

impl IdentityEditor {
    pub fn new(profiles: &[GitIdentity], detected: &[DetectedIdentity]) -> Self {
        let mut entries: Vec<IdentityEntry> = Vec::new();
        for profile in profiles.iter().filter(|profile| profile.is_complete()) {
            if !entries.iter().any(|entry| entry.identity == *profile) {
                entries.push(IdentityEntry::new(Some(profile.clone()), profile.clone()));
            }
        }
        let originals = profiles.iter().filter(|profile| profile.is_complete()).cloned().collect();
        Self::from_parts(entries, originals, detected)
    }

    fn from_parts(entries: Vec<IdentityEntry>, originals: HashSet<GitIdentity>, detected: &[DetectedIdentity]) -> Self {
        let suggestions = detected
            .iter()
            .filter(|item| item.identity.is_complete() && entries.iter().all(|entry| entry.identity != item.identity))
            .cloned()
            .collect();
        let selected = if entries.is_empty() { None } else { Some(0) };
        Self { originals, entries, suggestions, selected, dirty: false }
    }

    pub fn entries(&self) -> &[IdentityEntry] {
        &self.entries
    }

    /// Detected identities that are not profiles yet.
    pub fn suggestions(&self) -> &[DetectedIdentity] {
        &self.suggestions
    }

    pub fn has_suggestions(&self) -> bool {
        !self.suggestions.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn select(&mut self, index: Option<usize>) {
        self.selected = index.filter(|index| *index < self.entries.len());
    }

    pub fn has_selection(&self) -> bool {
        self.selected.is_some()
    }

    /// Something differs from the saved profiles.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn profiles(&self) -> Vec<GitIdentity> {
        self.entries.iter().map(|entry| entry.identity.clone()).collect()
    }

    /// "Enter a name and email." / "This identity already exists." / `None` when the edit is allowed. `editing` is
    /// the entry being edited, which may keep its own value.
    pub fn check(&self, candidate: &GitIdentity, editing: Option<usize>) -> Option<String> {
        if !candidate.is_complete() {
            return Some("Enter a name and email.".to_string());
        }
        if self.entries.iter().enumerate().any(|(index, entry)| Some(index) != editing && entry.identity == *candidate)
        {
            return Some("This identity already exists.".to_string());
        }
        None
    }

    /// Adds a profile and selects it; returns its index.
    pub fn add(&mut self, identity: &GitIdentity) -> Result<usize, InvalidArgument> {
        self.require(identity, None)?;
        let trimmed = trim(identity);
        self.entries.push(IdentityEntry::new(None, trimmed.clone()));
        self.remove_suggestion(&trimmed);
        self.selected = Some(self.entries.len() - 1);
        self.mark_dirty();
        Ok(self.entries.len() - 1)
    }

    pub fn replace(&mut self, index: usize, identity: &GitIdentity) -> Result<(), InvalidArgument> {
        self.require(identity, Some(index))?;
        let trimmed = trim(identity);
        self.entries[index].identity = trimmed.clone();
        self.remove_suggestion(&trimmed);
        self.mark_dirty();
        Ok(())
    }

    pub fn remove(&mut self, index: usize) {
        if index >= self.entries.len() {
            return;
        }
        self.entries.remove(index);
        self.selected = if self.entries.is_empty() { None } else { Some(index.min(self.entries.len() - 1)) };
        self.mark_dirty();
    }

    /// Offers a detected identity (when it is neither a profile nor already offered).
    pub fn offer(&mut self, suggestion: DetectedIdentity) {
        let identity = &suggestion.identity;
        if identity.is_complete()
            && self.entries.iter().all(|entry| entry.identity != *identity)
            && self.suggestions.iter().all(|item| item.identity != *identity)
        {
            self.suggestions.insert(0, suggestion);
        }
    }

    pub fn add_suggestion(&mut self, suggestion: &DetectedIdentity) {
        if self.check(&suggestion.identity, None).is_none() {
            let _ = self.add(&suggestion.identity);
        }
        self.remove_suggestion(&suggestion.identity);
    }

    /// What a saved identity became: its edited value, `None` when its profile was removed, or itself when it was
    /// never a profile (R32's `UpdatedIdentity`, extended to identities outside the profile list).
    pub fn updated(&self, identity: Option<&GitIdentity>) -> Option<GitIdentity> {
        let identity = identity?;
        if let Some(entry) = self.entries.iter().find(|entry| entry.original.as_ref() == Some(identity)) {
            return Some(entry.identity.clone());
        }
        if self.originals.contains(identity) { None } else { Some(identity.clone()) }
    }

    /// A copy to edit again (the original mapping is kept, so edits chain back to the saved profiles). `detected`
    /// replaces the offered identities; `None` keeps the ones offered now. The selection starts at the first entry.
    /// C#: `Clone`.
    pub fn cloned(&self, detected: Option<&[DetectedIdentity]>) -> IdentityEditor {
        let entries = self.entries.clone();
        let mut copy = Self::from_parts(entries, self.originals.clone(), detected.unwrap_or(&self.suggestions));
        copy.dirty = self.dirty;
        copy
    }

    /// Replaces the saved profiles and remaps everything that referred to one: the default identity and every
    /// repository identity (a removed profile returns those to Automatic).
    pub fn apply_to(&self, settings: &mut AppSettings) {
        settings.author_profiles = self.profiles();
        if let Some(fallback) = CommitIdentities::default_identity(settings) {
            let updated = self.updated(Some(&fallback));
            CommitIdentities::set_default(settings, updated.as_ref());
        }
        let repositories: Vec<(String, GitIdentity)> = settings
            .author_by_repository
            .iter()
            .map(|(directory, identity)| (directory.to_string(), identity.clone()))
            .collect();
        for (directory, identity) in repositories {
            match self.updated(Some(&identity)) {
                Some(updated) => settings.author_by_repository.insert(&directory, updated),
                None => {
                    settings.author_by_repository.remove(&directory);
                }
            }
        }
    }

    fn require(&self, identity: &GitIdentity, editing: Option<usize>) -> Result<(), InvalidArgument> {
        match self.check(&trim(identity), editing) {
            Some(problem) => Err(InvalidArgument(problem)),
            None => Ok(()),
        }
    }

    fn remove_suggestion(&mut self, identity: &GitIdentity) {
        self.suggestions.retain(|item| item.identity != *identity);
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }
}

fn trim(identity: &GitIdentity) -> GitIdentity {
    GitIdentity::new(identity.name.trim(), identity.email.trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{PathKeys, RepositoryIdentityChoice};

    fn work() -> GitIdentity {
        GitIdentity::new("Alex Morgan", "alex@work.example")
    }

    fn home() -> GitIdentity {
        GitIdentity::new("Alex", "alex@home.example")
    }

    fn local() -> GitIdentity {
        GitIdentity::new("Repo Person", "repo@example")
    }

    fn repo() -> String {
        std::env::temp_dir().join("orchard").join(".git").to_string_lossy().into_owned()
    }

    fn with_default(identity: Option<&GitIdentity>) -> AppSettings {
        let mut settings = AppSettings::default();
        CommitIdentities::set_default(&mut settings, identity);
        settings
    }

    // C#: CommitIdentityTests.Detected_identities_are_offered_not_saved (the identity editor half).
    #[test]
    fn detected_identities_are_offered_to_the_editor_and_added_only_on_request() {
        let mut settings = with_default(Some(&work()));
        settings.author_profiles.push(work());
        settings.author_by_repository.insert(&PathKeys::normalize(&repo()), local());
        let detected = CommitIdentities::detected(&settings, settings.author_profiles.clone(), Some(&home()));

        let mut editor = IdentityEditor::new(&settings.author_profiles, &detected);
        assert_eq!(editor.suggestions().len(), 2);
        assert!(!editor.is_dirty());
        editor.apply_to(&mut settings);
        assert_eq!(settings.author_profiles, vec![work()]); // nothing copied silently (inconsistency 15)

        let first = editor.suggestions()[0].clone();
        editor.add_suggestion(&first);
        assert!(editor.is_dirty());
        editor.apply_to(&mut settings);
        assert_eq!(settings.author_profiles, vec![work(), home()]);
    }

    // C#: CommitIdentityTests.Editing_and_removing_profiles_remaps_the_default_and_repositories.
    #[test]
    fn editing_and_removing_profiles_remaps_the_default_and_repositories() {
        let other = std::env::temp_dir().join("other").join(".git").to_string_lossy().into_owned();
        let mut settings = with_default(Some(&work()));
        settings.author_profiles.extend([work(), home()]);
        CommitIdentities::set_choice(&mut settings, &repo(), RepositoryIdentityChoice::profile(work()));
        CommitIdentities::set_choice(&mut settings, &other, RepositoryIdentityChoice::profile(home()));

        let mut editor = IdentityEditor::new(&settings.author_profiles, &[]);
        assert_eq!(editor.check(&home(), Some(0)).as_deref(), Some("This identity already exists."));
        assert_eq!(editor.check(&GitIdentity::new(" ", "x"), None).as_deref(), Some("Enter a name and email."));
        assert!(editor.add(&work()).is_err());
        let renamed = GitIdentity::new("Alex Morgan", "alex@new.example");
        editor.replace(0, &renamed).unwrap();
        editor.remove(1);
        assert_eq!(editor.updated(Some(&work())), Some(renamed.clone()));
        assert_eq!(editor.updated(Some(&home())), None);
        assert_eq!(editor.updated(Some(&local())), Some(local())); // never a profile: unchanged

        // Edits chain through a second editing session before anything is saved.
        let mut again = editor.cloned(None);
        let added = again.add(&GitIdentity::new(" Sam ", " sam@example ")).unwrap();
        assert_eq!(again.entries()[added].identity(), &GitIdentity::new("Sam", "sam@example"));
        assert_eq!(again.updated(Some(&work())), Some(renamed.clone()));
        assert!(again.is_dirty());

        again.apply_to(&mut settings);
        assert_eq!(settings.author_profiles, vec![renamed.clone(), GitIdentity::new("Sam", "sam@example")]);
        assert_eq!(CommitIdentities::default_identity(&settings), Some(renamed.clone()));
        assert_eq!(CommitIdentities::choice_for(&settings, &repo()), RepositoryIdentityChoice::profile(renamed));
        assert_eq!(CommitIdentities::choice_for(&settings, &other), RepositoryIdentityChoice::Automatic); // removed
    }

    // C#: CommitIdentityTests.Removing_the_default_profile_clears_the_default.
    #[test]
    fn removing_the_default_profile_clears_the_default() {
        let mut settings = with_default(Some(&work()));
        settings.author_profiles.push(work());
        let mut editor = IdentityEditor::new(&settings.author_profiles, &[]);
        editor.remove(0);
        editor.apply_to(&mut settings);
        assert_eq!(CommitIdentities::default_identity(&settings), None);
        assert!(settings.author_profiles.is_empty());
    }

    #[test]
    fn the_selection_follows_removals_and_additions() {
        let mut editor = IdentityEditor::new(&[work(), home()], &[]);
        assert_eq!(editor.selected(), Some(0));
        let added = editor.add(&local()).unwrap();
        assert_eq!(editor.selected(), Some(added));
        editor.remove(2);
        assert_eq!(editor.selected(), Some(1)); // the last one now
        editor.remove(0);
        editor.remove(0);
        assert_eq!(editor.selected(), None);
        assert!(editor.is_empty());
    }

    #[test]
    fn an_offered_identity_is_kept_once_and_never_beside_a_profile() {
        let mut editor = IdentityEditor::new(&[work()], &[]);
        let detected = |identity: GitIdentity| DetectedIdentity { identity, source: "Git global configuration".into() };
        editor.offer(detected(work()));
        assert!(!editor.has_suggestions());
        editor.offer(detected(home()));
        editor.offer(detected(home()));
        editor.offer(detected(GitIdentity::new("", "x@example.com")));
        assert_eq!(editor.suggestions().len(), 1);
        // Editing a profile into an offered identity takes the offer away.
        editor.replace(0, &home()).unwrap();
        assert!(!editor.has_suggestions());
    }
}
