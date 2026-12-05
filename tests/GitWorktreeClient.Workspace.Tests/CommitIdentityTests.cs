using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Tests;

public sealed class CommitIdentityTests
{
    private static readonly string Repo = Path.Combine(Path.GetTempPath(), "orchard", ".git");
    private static readonly GitIdentity Work = new("Alex Morgan", "alex@work.example");
    private static readonly GitIdentity Home = new("Alex", "alex@home.example");
    private static readonly GitIdentity Local = new("Repo Person", "repo@example");

    private static AppSettings WithDefault(GitIdentity? identity)
    {
        var settings = new AppSettings();
        CommitIdentities.SetDefault(settings, identity);
        return settings;
    }

    [Fact]
    public void A_repository_profile_wins_over_everything()
    {
        var settings = WithDefault(Work);
        CommitIdentities.SetChoice(settings, Repo, RepositoryIdentityChoice.For(Home));
        var configured = new ConfiguredGitAuthor(Local, "local", "local");
        var resolved = CommitIdentities.Resolve(settings, Repo, configured);
        Assert.Equal(Home, resolved.Identity);
        Assert.Equal("Saved for this repository", resolved.Source);
        Assert.Equal(Home, CommitIdentities.CommitOverride(settings, Repo, configured));
    }

    [Fact]
    public void Automatic_prefers_repository_git_config_then_the_app_default_then_global_git_config()
    {
        var settings = WithDefault(Work);
        // Worktree/repository values win, field by field.
        var mixed = new ConfiguredGitAuthor(new GitIdentity("Repo Person", "global@example"), "global", "local");
        Assert.Equal(new GitIdentity("Repo Person", Work.Email), CommitIdentities.Resolve(settings, Repo, mixed).Identity);

        var local = new ConfiguredGitAuthor(Local, "worktree", "worktree");
        Assert.Equal(Local, CommitIdentities.Resolve(settings, Repo, local).Identity);
        Assert.Equal("Git worktree configuration", CommitIdentities.Resolve(settings, Repo, local).Source);
        Assert.Null(CommitIdentities.CommitOverride(settings, Repo, local));              // Git already gives it

        var global = new ConfiguredGitAuthor(Home, "global", "global");
        Assert.Equal(Work, CommitIdentities.Resolve(settings, Repo, global).Identity);
        Assert.Equal("Inherited app default", CommitIdentities.Resolve(settings, Repo, global).Source);
        Assert.Equal(Work, CommitIdentities.CommitOverride(settings, Repo, global));

        var none = WithDefault(null);
        Assert.Equal(Home, CommitIdentities.Resolve(none, Repo, global).Identity);
        Assert.Equal("Git global configuration", CommitIdentities.Resolve(none, Repo, global).Source);
        Assert.Null(CommitIdentities.Resolve(none, Repo, new ConfiguredGitAuthor(new GitIdentity("", ""), null)).Identity);
    }

    [Fact]
    public void App_default_follows_later_changes_to_the_default()
    {
        // Inconsistency 16: R32 pinned a copy of the default when "App default" was chosen.
        var settings = WithDefault(Work);
        CommitIdentities.SetChoice(settings, Repo, RepositoryIdentityChoice.AppDefault);
        var configured = new ConfiguredGitAuthor(Local, "local", "local");
        Assert.Equal(Work, CommitIdentities.Resolve(settings, Repo, configured).Identity);
        Assert.Empty(settings.AuthorByRepository);

        CommitIdentities.SetDefault(settings, Home);
        Assert.Equal(Home, CommitIdentities.Resolve(settings, Repo, configured).Identity);
        Assert.Equal("App default", CommitIdentities.Resolve(settings, Repo, configured).Source);
        Assert.Equal(RepositoryIdentityChoice.AppDefault, CommitIdentities.ChoiceFor(settings, Repo));

        // With no default it behaves as Automatic.
        CommitIdentities.SetDefault(settings, null);
        Assert.Equal(Local, CommitIdentities.Resolve(settings, Repo, configured).Identity);

        // Round trip through JSON, keys normalised.
        var copy = settings.Clone();
        Assert.Equal(RepositoryIdentityChoice.AppDefault, CommitIdentities.ChoiceFor(copy, Repo + Path.DirectorySeparatorChar));
        CommitIdentities.SetChoice(copy, Repo, RepositoryIdentityChoice.For(Home));
        Assert.Empty(copy.FollowDefaultIdentity);
        Assert.Equal(Home, copy.AuthorByRepository[PathKeys.Normalize(Repo)]);
    }

    [Fact]
    public void Detected_identities_are_offered_not_saved()
    {
        var settings = WithDefault(Work);
        settings.AuthorProfiles.Add(Work);
        settings.AuthorByRepository[PathKeys.Normalize(Repo)] = Local;
        settings.Recent.Add(new RecentRepository(Repo, Path.GetDirectoryName(Repo)!, Path.GetDirectoryName(Repo)!, "orchard"));
        var detected = CommitIdentities.Detected(settings, settings.AuthorProfiles, Home);
        Assert.Equal([Home, Local], detected.Select(item => item.Identity));
        Assert.Equal(["Git global configuration", "Saved for orchard"], detected.Select(item => item.Source));

        var editor = new IdentityEditor(settings.AuthorProfiles, detected);
        Assert.Equal(2, editor.Suggestions.Count);
        Assert.False(editor.IsDirty);
        editor.ApplyTo(settings);
        Assert.Equal([Work], settings.AuthorProfiles);                    // nothing copied silently (inconsistency 15)

        editor.AddSuggestion(editor.Suggestions[0]);
        Assert.True(editor.IsDirty);
        editor.ApplyTo(settings);
        Assert.Equal([Work, Home], settings.AuthorProfiles);
    }

    [Fact]
    public void Editing_and_removing_profiles_remaps_the_default_and_repositories()
    {
        var other = Path.Combine(Path.GetTempPath(), "other", ".git");
        var settings = WithDefault(Work);
        settings.AuthorProfiles.AddRange([Work, Home]);
        CommitIdentities.SetChoice(settings, Repo, RepositoryIdentityChoice.For(Work));
        CommitIdentities.SetChoice(settings, other, RepositoryIdentityChoice.For(Home));

        var editor = new IdentityEditor(settings.AuthorProfiles);
        Assert.Equal("This identity already exists.", editor.Check(Home, editor.Entries[0]));
        Assert.Equal("Enter a name and email.", editor.Check(new GitIdentity(" ", "x"), null));
        Assert.Throws<ArgumentException>(() => editor.Add(Work));
        var renamed = new GitIdentity("Alex Morgan", "alex@new.example");
        editor.Replace(editor.Entries[0], renamed);
        editor.Remove(editor.Entries[1]);
        Assert.Equal(renamed, editor.Updated(Work));
        Assert.Null(editor.Updated(Home));
        Assert.Equal(Local, editor.Updated(Local));                    // never a profile: unchanged

        // Edits chain through a second editing session before anything is saved.
        var again = editor.Clone();
        var added = again.Add(new GitIdentity(" Sam ", " sam@example "));
        Assert.Equal(new GitIdentity("Sam", "sam@example"), added.Identity);
        Assert.Equal(renamed, again.Updated(Work));
        Assert.True(again.IsDirty);

        again.ApplyTo(settings);
        Assert.Equal([renamed, new GitIdentity("Sam", "sam@example")], settings.AuthorProfiles);
        Assert.Equal(renamed, CommitIdentities.Default(settings));
        Assert.Equal(RepositoryIdentityChoice.For(renamed), CommitIdentities.ChoiceFor(settings, Repo));
        Assert.Equal(RepositoryIdentityChoice.Automatic, CommitIdentities.ChoiceFor(settings, other)); // removed → Automatic
    }

    [Fact]
    public void Removing_the_default_profile_clears_the_default()
    {
        var settings = WithDefault(Work);
        settings.AuthorProfiles.Add(Work);
        var editor = new IdentityEditor(settings.AuthorProfiles);
        editor.Remove(editor.Entries.Single());
        editor.ApplyTo(settings);
        Assert.Null(CommitIdentities.Default(settings));
        Assert.Empty(settings.AuthorProfiles);
    }
}
