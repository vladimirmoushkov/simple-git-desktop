using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Tests;

public sealed class ChangeSelectionTests
{
    private static FileItem U(string path, char code = 'M') => FileItem.FromChange(new Change(path, null, '.', code, false, false), staged: false);
    private static FileItem S(string path, char code = 'M') => FileItem.FromChange(new Change(path, null, code, '.', false, false), staged: true);
    private static FileItem Untracked(string path) => FileItem.FromChange(new Change(path, null, '?', '?', true, false), staged: false);

    [Fact]
    public void Restore_keeps_the_paths_in_the_owning_section_then_follows_them_to_the_other()
    {
        FileItem[] unstaged = [U("a"), U("b"), U("c")];
        var previous = new ChangeSelection(ChangeSection.Unstaged, [unstaged[0], unstaged[2]], unstaged[2]);
        FileItem[] reread = [U("a"), U("b"), U("c")];
        var restored = ChangeSelection.Restore(previous, reread, []);
        Assert.Equal(ChangeSection.Unstaged, restored.Section);
        Assert.Equal(["a", "c"], restored.Items.Select(item => item.Path));
        Assert.Same(reread[2], restored.Primary);

        // Staged elsewhere: R32 looks the same paths up in the other list.
        FileItem[] staged = [S("a"), S("c")];
        var followed = ChangeSelection.Restore(previous, [U("b")], staged);
        Assert.Equal(ChangeSection.Staged, followed.Section);
        Assert.Equal(["a", "c"], followed.Items.Select(item => item.Path));
        Assert.Equal("c", followed.Primary!.Path);

        Assert.True(ChangeSelection.Restore(previous, [U("z")], []).IsEmpty);
    }

    [Fact]
    public void After_staging_the_selection_moves_to_the_file_that_took_its_place()
    {
        FileItem[] before = [U("a"), U("b"), U("c"), U("d")];
        var after = ChangeSelection.AfterMove(ChangeSection.Unstaged, before, new HashSet<string> { "b" }, "b",
            [U("a"), U("c"), U("d")], [S("b")]);
        Assert.Equal("c", after.Primary!.Path);
        Assert.Equal(ChangeSection.Unstaged, after.Section);

        // The last file: the one before it.
        var last = ChangeSelection.AfterMove(ChangeSection.Unstaged, before, new HashSet<string> { "d" }, "d",
            [U("a"), U("b"), U("c")], [S("d")]);
        Assert.Equal("c", last.Primary!.Path);

        // Several files: the first file after the first moved one that is still there.
        var several = ChangeSelection.AfterMove(ChangeSection.Unstaged, before, new HashSet<string> { "b", "c" }, "c",
            [U("a"), U("d")], [S("b"), S("c")]);
        Assert.Equal("d", several.Primary!.Path);
    }

    [Fact]
    public void After_staging_everything_the_selection_follows_the_files_to_Staged()
    {
        FileItem[] before = [U("a"), U("b")];
        var after = ChangeSelection.AfterMove(ChangeSection.Unstaged, before, new HashSet<string> { "a", "b" }, "b",
            [], [S("a"), S("b")]);
        Assert.Equal(ChangeSection.Staged, after.Section);
        Assert.Equal(2, after.Count);
        Assert.Equal("b", after.Primary!.Path);
    }

    [Fact]
    public void A_partially_staged_file_stays_and_is_not_reselected()
    {
        // Unstaging a file that also has worktree edits: it leaves Staged, the next staged file is selected.
        FileItem[] before = [S("a"), S("b")];
        var after = ChangeSelection.AfterMove(ChangeSection.Staged, before, new HashSet<string> { "a" }, "a",
            [U("a")], [S("b")]);
        Assert.Equal(ChangeSection.Staged, after.Section);
        Assert.Equal("b", after.Primary!.Path);
    }

    [Fact]
    public void Section_commands_select_all_clear_and_invert()
    {
        FileItem[] list = [U("a"), U("b"), U("c")];
        var one = new ChangeSelection(ChangeSection.Unstaged, [list[1]], list[1]);
        Assert.True(ChangeSelection.CanSelectAll(ChangeSection.Unstaged, list, one));
        var all = ChangeSelection.All(ChangeSection.Unstaged, list, one);
        Assert.Equal(3, all.Count);
        Assert.Same(list[1], all.Primary);
        Assert.False(ChangeSelection.CanSelectAll(ChangeSection.Unstaged, list, all));
        var inverted = ChangeSelection.Invert(ChangeSection.Unstaged, list, one);
        Assert.Equal(["a", "c"], inverted.Items.Select(item => item.Path));
        Assert.True(ChangeSelection.CanClear(ChangeSection.Unstaged, one));
        Assert.False(ChangeSelection.CanClear(ChangeSection.Staged, one));
        // A selection in the other section counts as nothing selected here.
        Assert.Equal(3, ChangeSelection.Invert(ChangeSection.Unstaged, list, ChangeSelection.Single(S("x"))).Count);
    }

    [Fact]
    public void Selections_compare_by_files_section_and_primary()
    {
        var a = U("a");
        var b = U("b");
        Assert.Equal(new ChangeSelection(ChangeSection.Unstaged, [a, b], b), new ChangeSelection(ChangeSection.Unstaged, [b, a], b));
        Assert.NotEqual(new ChangeSelection(ChangeSection.Unstaged, [a, b], a), new ChangeSelection(ChangeSection.Unstaged, [a, b], b));
        Assert.Same(b, new ChangeSelection(ChangeSection.Unstaged, [a, b], null).Primary);
        Assert.Same(a, new ChangeSelection(ChangeSection.Unstaged, [a], b).Primary);
    }

    [Theory]
    [InlineData("Stage", 0, "Stage selected files")]
    [InlineData("Stage", 1, "Stage 1 file")]
    [InlineData("Unstage", 3, "Unstage 3 files")]
    [InlineData("Stage", 12, "Stage 12 files")]
    public void Menu_labels_count_exactly(string verb, int count, string expected) =>
        Assert.Equal(expected, ChangeSelection.CountLabel(verb, count));

    [Fact]
    public void Staging_passes_unique_changes_and_never_unstages_conflicts()
    {
        var conflict = FileItem.FromChange(new Change("c.txt", null, 'U', 'U', false, true), staged: false);
        var modified = U("m.txt");
        var untracked = Untracked("new file.txt");
        var stage = ChangesActions.ChangesFor(ChangeSection.Unstaged, [modified, untracked, conflict, modified, S("s.txt")]);
        Assert.Equal(["m.txt", "new file.txt", "c.txt"], stage.Select(change => change.Path));

        var stagedConflict = FileItem.FromChange(new Change("c.txt", null, 'U', 'U', false, true), staged: true);
        var unstage = ChangesActions.ChangesFor(ChangeSection.Staged, [S("s.txt"), stagedConflict, modified]);
        Assert.Equal(["s.txt"], unstage.Select(change => change.Path));
    }

    [Fact]
    public void Rows_name_the_file_its_status_and_section_for_screen_readers()
    {
        var item = FileItem.FromChange(new Change("docs/notes/README.md", null, 'M', '.', false, false), staged: true);
        Assert.Equal("README.md in docs/notes, Modified, staged", item.AccessibleName);
        Assert.Equal("Unstage README.md", item.StageActionName);
        Assert.Equal("U", Untracked("x.txt").Letter);
        Assert.Equal("Untracked", Untracked("x.txt").StatusWord);
    }
}

public sealed class ComposerIdentityTests
{
    private static readonly GitIdentity Robin = new("Robin Example", "robin@example.invalid");
    private static readonly GitIdentity Default = new("Default Person", "default@example.invalid");

    private static ConfiguredGitAuthor Git(string name, string email, string? scope = "global") =>
        new(new GitIdentity(name, email), email.Length > 0 ? scope : null, name.Length > 0 ? scope : null);

    private static void Store(SettingsStore store, string repository, RepositoryIdentityChoice choice) =>
        store.Update(settings => CommitIdentities.SetChoice(settings, repository, choice));

    [Fact]
    public void Automatic_follows_Git_precedence_with_the_app_default_as_fallback()
    {
        var local = CommitIdentities.Resolve(RepositoryIdentityChoice.Automatic, Git("Local Name", "local@example.invalid", "local"), Default);
        Assert.Equal("Local Name", local.Effective.Name);
        Assert.Equal("Git repository configuration", local.Source);
        Assert.Null(local.Override);

        var worktree = CommitIdentities.Resolve(RepositoryIdentityChoice.Automatic, Git("W", "w@example.invalid", "worktree"), null);
        Assert.Equal("Git worktree configuration", worktree.Source);

        var global = CommitIdentities.Resolve(RepositoryIdentityChoice.Automatic, Git("Global", "global@example.invalid"), Default);
        Assert.Equal("Global", global.Effective.Name);
        Assert.Null(global.Override);

        // Git has only an email: the app default fills the name, and the commit passes the combined identity.
        var partial = CommitIdentities.Resolve(RepositoryIdentityChoice.Automatic, Git("", "only@example.invalid"), Default);
        Assert.Equal(new GitIdentity("Default Person", "only@example.invalid"), partial.Effective);
        Assert.Equal(partial.Effective, partial.Override);

        var none = CommitIdentities.Resolve(RepositoryIdentityChoice.Automatic, Git("", ""), Default);
        Assert.Equal(Default, none.Effective);
        Assert.True(none.IsUsable);

        var unusable = CommitIdentities.Resolve(RepositoryIdentityChoice.Automatic, Git("", ""), null);
        Assert.False(unusable.IsUsable);
        Assert.Equal("No commit identity", unusable.Display);
    }

    [Fact]
    public void An_explicit_identity_wins_and_is_passed_unless_Git_already_uses_it()
    {
        var chosen = CommitIdentities.Resolve(RepositoryIdentityChoice.For(Robin), Git("Other", "other@example.invalid", "local"), Default);
        Assert.Equal(Robin, chosen.Effective);
        Assert.Equal(Robin, chosen.Override);
        var same = CommitIdentities.Resolve(RepositoryIdentityChoice.For(Robin), Git(Robin.Name, Robin.Email.ToUpperInvariant()), null);
        Assert.Null(same.Override);
    }

    [Fact]
    public void App_default_follows_the_current_default_and_falls_back_to_Git_without_one()
    {
        var withDefault = CommitIdentities.Resolve(RepositoryIdentityChoice.AppDefault, Git("Git", "git@example.invalid", "local"), Default);
        Assert.Equal(Default, withDefault.Effective);
        Assert.Equal(Default, withDefault.Override);
        var renamed = CommitIdentities.Resolve(RepositoryIdentityChoice.AppDefault, Git("Git", "git@example.invalid", "local"), Default with { Name = "Renamed" });
        Assert.Equal("Renamed", renamed.Effective.Name);
        var without = CommitIdentities.Resolve(RepositoryIdentityChoice.AppDefault, Git("Git", "git@example.invalid", "local"), null);
        Assert.Equal("Git", without.Effective.Name);
        Assert.StartsWith("App default is not set", without.Source);
    }

    [Fact]
    public void Choices_are_stored_per_repository_and_App_default_is_not_a_pinned_copy()
    {
        var root = Path.Combine(Path.GetTempPath(), $"gwc-identity-{Guid.NewGuid():N}");
        var store = new SettingsStore(new SettingsLocation(Path.Combine(root, "settings.json")));
        store.Load();
        const string repository = @"C:\dev\orchard\.git";
        Store(store, repository, RepositoryIdentityChoice.For(Robin));
        Assert.Equal(RepositoryIdentityChoice.For(Robin), CommitIdentities.ChoiceFor(store.Current, repository + "\\"));
        Store(store, repository, RepositoryIdentityChoice.AppDefault);
        Assert.Empty(store.Current.AuthorByRepository);
        Assert.Equal(RepositoryIdentityChoice.AppDefault, CommitIdentities.ChoiceFor(store.Current, repository));
        Store(store, repository, RepositoryIdentityChoice.Automatic);
        Assert.Empty(store.Current.FollowDefaultIdentity);
        Assert.Equal(RepositoryIdentityChoice.Automatic, CommitIdentities.ChoiceFor(store.Current, repository));

        // Survives a restart (the JSON round trip).
        Store(store, repository, RepositoryIdentityChoice.AppDefault);
        store.FlushAsync().Wait(TestContext.Current.CancellationToken);
        var reloaded = new SettingsStore(store.Location);
        reloaded.Load();
        Assert.Equal(RepositoryIdentityChoice.AppDefault, CommitIdentities.ChoiceFor(reloaded.Current, repository));
        Directory.Delete(root, recursive: true);
    }

    [Fact]
    public void Profiles_are_the_saved_complete_ones_without_duplicates()
    {
        var settings = new AppSettings
        {
            AuthorProfiles = [Robin, Robin with { Email = "ROBIN@example.invalid" }, new GitIdentity("", "x@example.invalid"), Default]
        };
        Assert.Equal([Robin, Default], CommitIdentities.Profiles(settings));
    }

    [Theory]
    [InlineData("Alex Morgan", "AM")]
    [InlineData("Ada", "A")]
    [InlineData("  ", "·")]
    [InlineData(null, "·")]
    [InlineData("élodie de la tour", "ÉT")]
    public void Initials_use_the_first_and_last_name(string? name, string expected) =>
        Assert.Equal(expected, CommitIdentities.Initials(name));
}

public sealed class DraftStoreTests
{
    [Fact]
    public async Task Drafts_survive_a_restart_and_an_empty_draft_is_removed()
    {
        var root = Path.Combine(Path.GetTempPath(), $"gwc-drafts-{Guid.NewGuid():N}");
        var file = DraftStore.PathBeside(Path.Combine(root, "desktop-settings.json"));
        Assert.EndsWith("desktop-settings.drafts.json", file);
        var store = new DraftStore(file);
        store.Set(@"C:\dev\orchard\.git", "Summary\n\nBody with ünïcödé");
        store.Set(@"C:\dev\orchard\.git\worktrees\feature", "Other draft");
        store.Flush();
        var reloaded = new DraftStore(file);
        await reloaded.LoadAsync();
        Assert.Equal("Summary\n\nBody with ünïcödé", reloaded.Get(@"C:\dev\orchard\.git\"));
        Assert.Equal("Other draft", reloaded.Get(@"C:\dev\orchard\.git\worktrees\feature"));
        reloaded.Remove(@"C:\dev\orchard\.git");
        reloaded.Flush();
        var third = new DraftStore(file);
        await third.LoadAsync();
        Assert.Equal("", third.Get(@"C:\dev\orchard\.git"));
        Directory.Delete(root, recursive: true);
    }

    [Fact]
    public async Task Typing_is_saved_after_a_pause_not_per_keystroke()
    {
        var time = new ManualTime();
        var root = Path.Combine(Path.GetTempPath(), $"gwc-drafts-{Guid.NewGuid():N}");
        var file = Path.Combine(root, "drafts.json");
        var store = new DraftStore(file, time);
        store.Set("key", "a");
        store.Set("key", "ab");
        Assert.False(File.Exists(file));
        time.Advance(TimeSpan.FromMilliseconds(500));
        await store.WhenWrittenAsync();
        Assert.Contains("\"ab\"", await File.ReadAllTextAsync(file, TestContext.Current.CancellationToken));
        Directory.Delete(root, recursive: true);
    }

    [Fact]
    public async Task A_damaged_file_is_ignored()
    {
        var root = Path.Combine(Path.GetTempPath(), $"gwc-drafts-{Guid.NewGuid():N}");
        Directory.CreateDirectory(root);
        var file = Path.Combine(root, "drafts.json");
        await File.WriteAllTextAsync(file, "{ not json", TestContext.Current.CancellationToken);
        var store = new DraftStore(file);
        await store.LoadAsync();
        Assert.Equal("", store.Get("anything"));
        Directory.Delete(root, recursive: true);
    }
}

public sealed class CommitMarkdownTests
{
    [Fact]
    public void Strikethrough_is_strikethrough_not_bold_or_italic()
    {
        var blocks = CommitMarkdown.Parse("Keep ~~this~~ out, **bold**, *italic* and `code`.");
        var runs = Assert.Single(blocks).Runs;
        Assert.Contains(runs, run => run is { Text: "this", Strike: true, Bold: false, Italic: false });
        Assert.Contains(runs, run => run is { Text: "bold", Bold: true });
        Assert.Contains(runs, run => run is { Text: "italic", Italic: true });
        Assert.Contains(runs, run => run is { Text: "code", Code: true });
    }

    [Fact]
    public void Escapes_render_as_literal_characters()
    {
        var runs = Assert.Single(CommitMarkdown.Parse(@"A \*literal\* star")).Runs;
        Assert.Equal("A *literal* star", string.Concat(runs.Select(run => run.Text)));
        Assert.DoesNotContain(runs, run => run.Italic);
    }

    [Fact]
    public void Headings_keep_their_level_and_lists_their_numbers()
    {
        var blocks = CommitMarkdown.Parse("### Three\n\n5. five\n6. six\n\n- bullet\n  - nested\n\n> quoted\n\n```\ncode\n```\n\n---");
        Assert.Equal(3, blocks[0].Level);
        Assert.Equal(["5.", "6."], blocks.Where(block => block.Marker?.EndsWith('.') == true).Select(block => block.Marker));
        Assert.Contains(blocks, block => block is { Kind: MarkdownBlockKind.ListItem, Depth: 1 });
        Assert.Contains(blocks, block => block is { Kind: MarkdownBlockKind.Paragraph, QuoteDepth: 1 });
        Assert.Contains(blocks, block => block is { Kind: MarkdownBlockKind.Code, Text: "code" });
        Assert.Contains(blocks, block => block.Kind == MarkdownBlockKind.Rule);
    }

    [Fact]
    public void Tables_and_html_show_the_source_as_written()
    {
        const string source = "| a | b |\n| - | - |\n| 1 | 2 |";
        var block = Assert.Single(CommitMarkdown.Parse(source));
        Assert.Equal(MarkdownBlockKind.Raw, block.Kind);
        Assert.Equal(source, block.Text);
    }
}
