using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>Seams the integration added between areas.</summary>
public sealed class IntegrationWiringTests
{
    [Fact]
    public void Removing_a_repository_drops_the_drafts_of_all_its_checkouts_only()
    {
        var common = Path.Combine(Path.GetTempPath(), "orchard", ".git");
        var other = Path.Combine(Path.GetTempPath(), "atlas", ".git");
        var drafts = new DraftStore(null);
        drafts.Set(common, "main checkout");
        drafts.Set(Path.Combine(common, "worktrees", "orchard-hotfix"), "linked worktree");
        drafts.Set(other, "another repository");
        drafts.Set(common + "-copy", "a sibling whose path starts the same");

        Assert.Equal(2, drafts.RemoveRepository(common + Path.DirectorySeparatorChar));
        Assert.Equal("", drafts.Get(common));
        Assert.Equal("", drafts.Get(Path.Combine(common, "worktrees", "orchard-hotfix")));
        Assert.Equal("another repository", drafts.Get(other));
        Assert.Equal("a sibling whose path starts the same", drafts.Get(common + "-copy"));
    }

    [Fact]
    public void Forgetting_a_repository_clears_its_identity_choice_and_saved_authentication()
    {
        using var test = new TestShell(settings =>
        {
            settings.Recent.Add(new RecentRepository(@"C:\dev\orchard\.git", @"C:\dev\orchard", @"C:\dev\orchard"));
            CommitIdentities.SetChoice(settings, @"C:\dev\orchard\.git", RepositoryIdentityChoice.AppDefault);
            RemoteAuthenticationStore.Set(settings, @"C:\dev\orchard\.git", "origin",
                new Core.GitAuthentication(Core.GitAuthenticationKind.HttpsGcm));
        });
        test.Feature.ForgetRepository(@"C:\dev\orchard\.git");
        Assert.Equal(RepositoryIdentityChoice.Automatic, CommitIdentities.ChoiceFor(test.Store.Current, @"C:\dev\orchard\.git"));
        Assert.Empty(test.Feature.AuthenticationFor(@"C:\dev\orchard\.git"));
        Assert.Single(test.Store.Current.Recent);       // the registry entry is the header's to remove
    }
}
