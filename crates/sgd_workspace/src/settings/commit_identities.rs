//! Port of `Settings/CommitIdentities.cs`.
//!
//! Commit identity rules (PARITY §6 "Identity picker and resolution", §10), with inconsistency 16 fixed:
//!
//! 1. A profile saved for the repository wins.
//! 2. "App default" follows the default identity in Settings (stored as membership in
//!    `AppSettings::follow_default_identity`, not as a copy); with no default set it falls back to Automatic.
//! 3. Automatic: values from the worktree, repository or command-line Git configuration win; otherwise the app
//!    default; otherwise the global or system Git configuration.

use std::collections::HashSet;
use std::path::MAIN_SEPARATOR;

use super::app_settings::{AppSettings, GitIdentity, file_name};
use super::path_keys::PathKeys;

/// A repository's commit identity choice: Automatic (Git), App default (follows Settings), or a profile.
/// C#: `RepositoryIdentityChoice` (a `Mode` and an optional profile).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryIdentityChoice {
    Automatic,
    AppDefault,
    Profile(GitIdentity),
}

impl RepositoryIdentityChoice {
    /// C#: `RepositoryIdentityChoice.For(profile)`.
    pub fn profile(identity: GitIdentity) -> Self {
        RepositoryIdentityChoice::Profile(identity)
    }
}

/// The identity a commit will use and where it comes from (for the composer's tooltip). C#: `ResolvedIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedIdentity {
    pub identity: Option<GitIdentity>,
    pub source: String,
}

/// A Git identity found on this machine, offered in the identities manager but never saved without the user.
/// C#: `DetectedIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedIdentity {
    pub identity: GitIdentity,
    pub source: String,
}

impl DetectedIdentity {
    pub fn caption(&self) -> String {
        CommitIdentities::caption(&self.identity)
    }
}

/// The author Git is configured with, and the scopes ("local", "global", ...) the values come from.
/// C#: `ConfiguredGitAuthor`. sgd_core reads it as `ConfiguredAuthor`; this is the same value over the settings'
/// `GitIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredGitAuthor {
    pub identity: GitIdentity,
    pub email_scope: Option<String>,
    pub name_scope: Option<String>,
}

impl ConfiguredGitAuthor {
    pub fn new(identity: GitIdentity, email_scope: Option<&str>, name_scope: Option<&str>) -> Self {
        ConfiguredGitAuthor {
            identity,
            email_scope: email_scope.map(String::from),
            name_scope: name_scope.map(String::from),
        }
    }
}

impl From<sgd_core::ConfiguredAuthor> for ConfiguredGitAuthor {
    fn from(author: sgd_core::ConfiguredAuthor) -> Self {
        ConfiguredGitAuthor {
            identity: author.identity.into(),
            email_scope: author.email_scope,
            name_scope: author.name_scope,
        }
    }
}

/// C#: `CommitIdentities`.
pub struct CommitIdentities;

impl CommitIdentities {
    pub const AUTOMATIC_CAPTION: &'static str = "Automatic (Git)";

    /// "Name <email>".
    pub fn caption(identity: &GitIdentity) -> String {
        format!("{} <{}>", identity.name, identity.email)
    }

    /// The default identity in Settings, when both its name and email are set.
    pub fn default_identity(settings: &AppSettings) -> Option<GitIdentity> {
        let identity = GitIdentity::new(
            settings.default_author_name.clone().unwrap_or_default(),
            settings.default_author_email.clone().unwrap_or_default(),
        );
        identity.is_complete().then_some(identity)
    }

    pub fn set_default(settings: &mut AppSettings, identity: Option<&GitIdentity>) {
        settings.default_author_name = identity.map(|identity| identity.name.clone());
        settings.default_author_email = identity.map(|identity| identity.email.clone());
    }

    pub fn choice_for(settings: &AppSettings, common_directory: &str) -> RepositoryIdentityChoice {
        let key = PathKeys::normalize(common_directory);
        if settings.follow_default_identity.iter().any(|path| PathKeys::equals(path, &key)) {
            return RepositoryIdentityChoice::AppDefault;
        }
        match settings.author_by_repository.get(&key) {
            Some(profile) if profile.is_complete() => RepositoryIdentityChoice::Profile(profile.clone()),
            _ => RepositoryIdentityChoice::Automatic,
        }
    }

    pub fn set_choice(settings: &mut AppSettings, common_directory: &str, choice: RepositoryIdentityChoice) {
        let key = PathKeys::normalize(common_directory);
        settings.author_by_repository.remove(&key);
        settings.follow_default_identity.retain(|path| !PathKeys::same(Some(path), Some(&key)));
        match choice {
            RepositoryIdentityChoice::AppDefault => settings.follow_default_identity.push(key),
            RepositoryIdentityChoice::Profile(profile) if profile.is_complete() => {
                settings.author_by_repository.insert(&key, profile);
            }
            _ => {}
        }
    }

    /// The identity a commit in this repository uses, given Git's effective configuration (`None` while unknown).
    pub fn resolve(
        settings: &AppSettings,
        common_directory: &str,
        configured: Option<&ConfiguredGitAuthor>,
    ) -> ResolvedIdentity {
        let choice = Self::choice_for(settings, common_directory);
        let fallback = Self::default_identity(settings);
        if let RepositoryIdentityChoice::Profile(profile) = choice {
            return ResolvedIdentity { identity: Some(profile), source: "Saved for this repository".into() };
        }
        if choice == RepositoryIdentityChoice::AppDefault && fallback.is_some() {
            return ResolvedIdentity { identity: fallback, source: "App default".into() };
        }

        let inherited = inherit(configured, fallback.as_ref());
        if !inherited.is_complete() {
            return ResolvedIdentity { identity: None, source: "No identity is configured".into() };
        }
        let source = if fallback.is_some()
            && configured.is_none_or(|configured| {
                !from_repository(configured.email_scope.as_deref(), &configured.identity.email)
            }) {
            "Inherited app default".to_string()
        } else {
            Self::git_source(configured.and_then(|configured| configured.email_scope.as_deref())).to_string()
        };
        ResolvedIdentity { identity: Some(inherited), source }
    }

    /// The identity to pass to the commit: `None` when Git's own configuration already gives the result (R32's
    /// `GetCommitOverrideAsync`).
    pub fn commit_override(
        settings: &AppSettings,
        common_directory: &str,
        configured: &ConfiguredGitAuthor,
    ) -> Option<GitIdentity> {
        let resolved = Self::resolve(settings, common_directory, Some(configured)).identity?;
        (resolved != configured.identity).then_some(resolved)
    }

    pub fn git_source(scope: Option<&str>) -> &'static str {
        match scope {
            Some("worktree") => "Git worktree configuration",
            Some("local") => "Git repository configuration",
            Some("global") => "Git global configuration",
            Some("system") => "Git system configuration",
            _ => "Git configuration",
        }
    }

    /// Identities on this machine that are not saved profiles: the Git global identity, the app default and identities
    /// saved for repositories by older versions. Offered with an explicit "Add" (inconsistency 15: R32 copied them
    /// silently).
    pub fn detected(
        settings: &AppSettings,
        profiles: impl IntoIterator<Item = GitIdentity>,
        git_global: Option<&GitIdentity>,
    ) -> Vec<DetectedIdentity> {
        let mut known: HashSet<GitIdentity> = profiles.into_iter().collect();
        let mut result: Vec<DetectedIdentity> = Vec::new();
        let mut offer = |identity: Option<&GitIdentity>, source: String| {
            if let Some(identity) = identity.filter(|identity| identity.is_complete())
                && known.insert(identity.clone())
            {
                result.push(DetectedIdentity { identity: identity.clone(), source });
            }
        };
        offer(git_global, "Git global configuration".into());
        offer(Self::default_identity(settings).as_ref(), "Current app default".into());
        for (directory, identity) in settings.author_by_repository.iter() {
            let name = settings
                .recent
                .iter()
                .find(|entry| PathKeys::same(Some(&entry.common_directory), Some(directory)))
                .map(|entry| entry.caption())
                .unwrap_or_else(|| repository_name(directory));
            offer(Some(identity), format!("Saved for {name}"));
        }
        result
    }

    /// Forgets a repository's identity choice (it is removed from the list).
    pub fn forget(settings: &mut AppSettings, common_directory: &str) {
        Self::set_choice(settings, common_directory, RepositoryIdentityChoice::Automatic);
    }
}

fn inherit(configured: Option<&ConfiguredGitAuthor>, fallback: Option<&GitIdentity>) -> GitIdentity {
    let Some(fallback) = fallback else {
        return configured.map(|configured| configured.identity.clone()).unwrap_or_default();
    };
    let Some(configured) = configured else { return fallback.clone() };
    GitIdentity::new(
        if from_repository(configured.name_scope.as_deref(), &configured.identity.name) {
            configured.identity.name.clone()
        } else {
            fallback.name.clone()
        },
        if from_repository(configured.email_scope.as_deref(), &configured.identity.email) {
            configured.identity.email.clone()
        } else {
            fallback.email.clone()
        },
    )
}

fn from_repository(scope: Option<&str>, value: &str) -> bool {
    matches!(scope, Some("local" | "worktree" | "command")) && !value.trim().is_empty()
}

/// "orchard" for `.../orchard/.git` and for a bare `.../orchard.git`.
fn repository_name(common_directory: &str) -> String {
    let trimmed =
        common_directory.strip_suffix(MAIN_SEPARATOR).filter(|rest| !rest.is_empty()).unwrap_or(common_directory);
    let mut name = file_name(trimmed).to_string();
    if name.eq_ignore_ascii_case(".git") {
        let parent = trimmed.len() - name.len();
        let parent = trimmed[..parent].strip_suffix(MAIN_SEPARATOR).unwrap_or(&trimmed[..parent]);
        name = file_name(parent).to_string();
    } else if name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(".git") {
        name.truncate(name.len() - 4);
    }
    if name.is_empty() { common_directory.to_string() } else { name }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::settings::app_settings::RecentRepository;

    fn repo() -> String {
        std::env::temp_dir().join("orchard").join(".git").to_string_lossy().into_owned()
    }

    fn work() -> GitIdentity {
        GitIdentity::new("Alex Morgan", "alex@work.example")
    }

    fn home() -> GitIdentity {
        GitIdentity::new("Alex", "alex@home.example")
    }

    fn local() -> GitIdentity {
        GitIdentity::new("Repo Person", "repo@example")
    }

    fn with_default(identity: Option<&GitIdentity>) -> AppSettings {
        let mut settings = AppSettings::default();
        CommitIdentities::set_default(&mut settings, identity);
        settings
    }

    // C#: CommitIdentityTests.A_repository_profile_wins_over_everything.
    #[test]
    fn a_repository_profile_wins_over_everything() {
        let mut settings = with_default(Some(&work()));
        CommitIdentities::set_choice(&mut settings, &repo(), RepositoryIdentityChoice::profile(home()));
        let configured = ConfiguredGitAuthor::new(local(), Some("local"), Some("local"));
        let resolved = CommitIdentities::resolve(&settings, &repo(), Some(&configured));
        assert_eq!(resolved.identity, Some(home()));
        assert_eq!(resolved.source, "Saved for this repository");
        assert_eq!(CommitIdentities::commit_override(&settings, &repo(), &configured), Some(home()));
    }

    // C#: CommitIdentityTests.Automatic_prefers_repository_git_config_then_the_app_default_then_global_git_config.
    #[test]
    fn automatic_prefers_repository_git_config_then_the_app_default_then_global_git_config() {
        let settings = with_default(Some(&work()));
        // Worktree/repository values win, field by field.
        let mixed =
            ConfiguredGitAuthor::new(GitIdentity::new("Repo Person", "global@example"), Some("global"), Some("local"));
        assert_eq!(
            CommitIdentities::resolve(&settings, &repo(), Some(&mixed)).identity,
            Some(GitIdentity::new("Repo Person", work().email))
        );

        let worktree = ConfiguredGitAuthor::new(local(), Some("worktree"), Some("worktree"));
        let resolved = CommitIdentities::resolve(&settings, &repo(), Some(&worktree));
        assert_eq!(resolved.identity, Some(local()));
        assert_eq!(resolved.source, "Git worktree configuration");
        assert_eq!(CommitIdentities::commit_override(&settings, &repo(), &worktree), None); // Git already gives it

        let global = ConfiguredGitAuthor::new(home(), Some("global"), Some("global"));
        let inherited = CommitIdentities::resolve(&settings, &repo(), Some(&global));
        assert_eq!(inherited.identity, Some(work()));
        assert_eq!(inherited.source, "Inherited app default");
        assert_eq!(CommitIdentities::commit_override(&settings, &repo(), &global), Some(work()));

        let none = with_default(None);
        let git = CommitIdentities::resolve(&none, &repo(), Some(&global));
        assert_eq!(git.identity, Some(home()));
        assert_eq!(git.source, "Git global configuration");
        let nothing = ConfiguredGitAuthor::new(GitIdentity::new("", ""), None, None);
        assert_eq!(CommitIdentities::resolve(&none, &repo(), Some(&nothing)).identity, None);
        assert_eq!(CommitIdentities::resolve(&none, &repo(), Some(&nothing)).source, "No identity is configured");
    }

    // C#: CommitIdentityTests.App_default_follows_later_changes_to_the_default.
    #[test]
    fn app_default_follows_later_changes_to_the_default() {
        // Inconsistency 16: R32 pinned a copy of the default when "App default" was chosen.
        let mut settings = with_default(Some(&work()));
        CommitIdentities::set_choice(&mut settings, &repo(), RepositoryIdentityChoice::AppDefault);
        let configured = ConfiguredGitAuthor::new(local(), Some("local"), Some("local"));
        assert_eq!(CommitIdentities::resolve(&settings, &repo(), Some(&configured)).identity, Some(work()));
        assert!(settings.author_by_repository.is_empty());

        CommitIdentities::set_default(&mut settings, Some(&home()));
        let resolved = CommitIdentities::resolve(&settings, &repo(), Some(&configured));
        assert_eq!(resolved.identity, Some(home()));
        assert_eq!(resolved.source, "App default");
        assert_eq!(CommitIdentities::choice_for(&settings, &repo()), RepositoryIdentityChoice::AppDefault);

        // With no default it behaves as Automatic.
        CommitIdentities::set_default(&mut settings, None);
        assert_eq!(CommitIdentities::resolve(&settings, &repo(), Some(&configured)).identity, Some(local()));

        // Round trip through JSON, keys normalised.
        let mut copy = AppSettings::parse(&settings.serialize()).unwrap();
        assert_eq!(
            CommitIdentities::choice_for(&copy, &format!("{}{}", repo(), MAIN_SEPARATOR)),
            RepositoryIdentityChoice::AppDefault
        );
        CommitIdentities::set_choice(&mut copy, &repo(), RepositoryIdentityChoice::profile(home()));
        assert!(copy.follow_default_identity.is_empty());
        assert_eq!(copy.author_by_repository.get(&PathKeys::normalize(&repo())), Some(&home()));
    }

    // C#: CommitIdentityTests.Detected_identities_are_offered_not_saved (up to the identity editor, which is a dialog).
    #[test]
    fn detected_identities_are_offered_not_saved() {
        let mut settings = with_default(Some(&work()));
        settings.author_profiles.push(work());
        settings.author_by_repository.insert(&PathKeys::normalize(&repo()), local());
        let main = Path::new(&repo()).parent().unwrap().to_string_lossy().into_owned();
        settings.recent.push(RecentRepository::new(repo(), main.clone(), main, Some("orchard")));
        let detected = CommitIdentities::detected(&settings, settings.author_profiles.clone(), Some(&home()));
        assert_eq!(detected.iter().map(|item| item.identity.clone()).collect::<Vec<_>>(), vec![home(), local()]);
        assert_eq!(
            detected.iter().map(|item| item.source.as_str()).collect::<Vec<_>>(),
            vec!["Git global configuration", "Saved for orchard"]
        );
        assert_eq!(detected[0].caption(), "Alex <alex@home.example>");
        assert_eq!(settings.author_profiles, vec![work()]); // nothing copied silently (inconsistency 15)
    }

    #[test]
    fn a_saved_identity_of_an_unlisted_repository_is_named_after_its_folder() {
        let mut settings = AppSettings::default();
        let sep = MAIN_SEPARATOR;
        let normal = format!("{sep}srv{sep}orchard{sep}.git");
        let bare = format!("{sep}srv{sep}orchard.git{sep}");
        settings.author_by_repository.insert(&normal, local());
        settings.author_by_repository.insert(&bare, home());
        let detected = CommitIdentities::detected(&settings, [], None);
        assert_eq!(
            detected.iter().map(|item| item.source.as_str()).collect::<Vec<_>>(),
            vec!["Saved for orchard", "Saved for orchard"]
        );
    }

    #[test]
    fn forgetting_a_repository_removes_its_choice() {
        let mut settings = with_default(Some(&work()));
        CommitIdentities::set_choice(&mut settings, &repo(), RepositoryIdentityChoice::AppDefault);
        CommitIdentities::forget(&mut settings, &repo());
        assert_eq!(CommitIdentities::choice_for(&settings, &repo()), RepositoryIdentityChoice::Automatic);
        // An incomplete profile is not saved.
        CommitIdentities::set_choice(
            &mut settings,
            &repo(),
            RepositoryIdentityChoice::profile(GitIdentity::new("", "x")),
        );
        assert_eq!(CommitIdentities::choice_for(&settings, &repo()), RepositoryIdentityChoice::Automatic);
    }
}
