using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>A shell over fake platform adapters and a throwaway settings file; Git is not needed.</summary>
internal sealed class TestShell : IDisposable
{
    private readonly string _root = Directory.CreateDirectory(
        Path.Combine(Path.GetTempPath(), "gwc-settings-tests", Guid.NewGuid().ToString("N"))).FullName;

    public TestShell(Action<AppSettings>? seed = null)
    {
        Store = new SettingsStore(new SettingsLocation(Path.Combine(_root, "settings.json")));
        Store.Load();
        if (seed != null)
            Store.Update(seed);
        Theme = new FakeTheme { Preference = Store.Current.Theme };
        Shell = new ShellViewModel(InlineDispatcher.Instance,
            new PlatformServices(new NoGit(), new RecordingLauncher(), new NoClipboard(), new NoPicker(), Theme, new NoChrome()),
            Store, Task.CompletedTask);
        Feature.Discovery = new ToolDiscovery(new FakeProbe(OsInfo.Current));
    }

    public string Root => _root;
    public SettingsStore Store { get; }
    public FakeTheme Theme { get; }
    public ShellViewModel Shell { get; }
    public SettingsFeature Feature => Shell.SettingsFeature;
    public DialogService Dialogs => Shell.Dialogs;

    public void Dispose()
    {
        Store.FlushAsync().Wait(TimeSpan.FromSeconds(5));
        try { Directory.Delete(_root, recursive: true); }
        catch (IOException) { }
    }

    internal sealed class FakeTheme : IThemeService
    {
        public List<ThemePreference> Applied { get; } = [];
        private ThemePreference _preference;
        public ThemePreference Preference
        {
            get => _preference;
            set { _preference = value; Applied.Add(value); }
        }
        public bool IsDark => _preference == ThemePreference.Dark;
        public event Action? Changed { add { } remove { } }
    }

    private sealed class NoGit : IGitDiscovery
    {
        public string? FindGit() => null;
        public IReadOnlyList<string> Candidates() => [];
    }

    internal sealed class RecordingLauncher : IShellLauncher, IEditorLauncher
    {
        public List<string> Calls { get; } = [];
        public Task OpenFolderAsync(string path) { Calls.Add($"folder {path}"); return Task.CompletedTask; }
        public Task RevealFileAsync(string path) { Calls.Add($"reveal {path}"); return Task.CompletedTask; }
        public Task OpenTerminalAsync(string directory) { Calls.Add($"terminal {directory}"); return Task.CompletedTask; }
        public Task OpenFileAsync(string path) { Calls.Add($"file {path}"); return Task.CompletedTask; }
        public Task OpenUriAsync(Uri uri) { Calls.Add($"uri {uri}"); return Task.CompletedTask; }
        public Task OpenInEditorAsync(string? editorPath, string file) { Calls.Add($"editor {editorPath ?? "(default)"} {file}"); return Task.CompletedTask; }
    }

    private sealed class NoClipboard : IClipboardService
    {
        public Task SetTextAsync(string text) => Task.CompletedTask;
    }

    private sealed class NoPicker : IFilePicker
    {
        public Task<string?> PickFolderAsync(string title, string? startDirectory = null) => Task.FromResult<string?>(null);
        public Task<string?> PickFileAsync(string title, string? startDirectory = null, IReadOnlyList<FileFilter>? filters = null) =>
            Task.FromResult<string?>(null);
        public Task<string?> PickSaveFileAsync(string title, string? suggestedName = null, string? startDirectory = null,
            IReadOnlyList<FileFilter>? filters = null) => Task.FromResult<string?>(null);
    }

    private sealed class NoChrome : IWindowChrome
    {
        public ChromeKind Kind => ChromeKind.CustomRight;
        public double LeadingInset => 0;
    }
}

public sealed class SettingsDialogTests
{
    private static readonly GitIdentity Work = new("Alex Morgan", "alex@work.example");
    private static readonly GitIdentity Home = new("Alex", "alex@home.example");

    [Fact]
    public async Task Settings_opens_at_once_while_discovery_is_still_running()
    {
        using var test = new TestShell(settings => settings.GitPath = @"C:\Git\cmd\git.exe");
        var discovery = new TaskCompletionSource<ToolCatalog>();
        test.Feature.SetTools(discovery.Task);

        var shown = test.Feature.OpenSettingsAsync();
        var dialog = Assert.IsType<SettingsDialog>(test.Dialogs.Current);
        Assert.True(dialog.IsDiscovering);
        Assert.Equal(@"C:\Git\cmd\git.exe", dialog.GitPath);           // saved values are there at once
        Assert.Equal("Looking for Git installations…", dialog.GitHint);
        Assert.False(shown.IsCompleted);

        discovery.SetResult(new ToolCatalog([@"C:\Program Files\Git\cmd\git.exe", @"D:\git\git.exe"],
            [new DetectedTool("Visual Studio Code", @"C:\Code\Code.exe")]));
        await WaitFor(() => dialog.GitCandidates.Count == 3);
        Assert.Contains(@"C:\Git\cmd\git.exe", dialog.GitCandidates);  // the saved path stays selectable
        Assert.StartsWith("2 Git installations found", dialog.GitHint);
        Assert.Equal([@"C:\Code\Code.exe"], dialog.EditorCandidates);
        dialog.Cancel();
        await shown;
        Assert.False(dialog.Completion.Result);
    }

    [Fact]
    public void Theme_applies_live_and_cancel_restores_it()
    {
        using var test = new TestShell();
        test.Feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        _ = test.Feature.OpenSettingsAsync();
        var dialog = (SettingsDialog)test.Dialogs.Current!;
        dialog.IsDarkTheme = true;
        Assert.Equal(ThemePreference.Dark, test.Theme.Preference);
        dialog.IsLightTheme = true;
        Assert.Equal(ThemePreference.Light, test.Theme.Preference);
        dialog.Cancel();
        Assert.Equal(ThemePreference.System, test.Theme.Preference);
        Assert.Equal(ThemePreference.System, test.Store.Current.Theme);
    }

    [Fact]
    public async Task Save_stores_theme_editor_and_default_identity()
    {
        using var test = new TestShell(settings => settings.AuthorProfiles.AddRange([Work, Home]));
        test.Feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        var editor = Path.Combine(test.Root, "editor.exe");
        File.WriteAllText(editor, "");
        _ = test.Feature.OpenSettingsAsync();
        var dialog = (SettingsDialog)test.Dialogs.Current!;
        // Discovery rebuilds the identity list when the Git global identity read completes (on a worker here).
        await WaitFor(() => !dialog.IsDiscovering);
        dialog.IsDarkTheme = true;
        dialog.EditorPath = editor;
        dialog.DefaultIdentity = dialog.IdentityChoices.Single(choice => choice.Identity == Home);
        await dialog.AcceptAsync();
        Assert.True(dialog.IsClosed);
        Assert.Equal(ThemePreference.Dark, test.Store.Current.Theme);
        Assert.Equal(ThemePreference.Dark, test.Theme.Preference);
        Assert.Equal(editor, test.Store.Current.EditorPath);
        Assert.Equal(Home, CommitIdentities.Default(test.Store.Current));
        Assert.Equal("Settings saved", test.Shell.Operations.Notice);

        // The configured editor is the one "Open in editor" and Export patch use (inconsistency 3).
        var launcher = (TestShell.RecordingLauncher)test.Shell.Platform.Shell;
        await test.Feature.OpenInEditorAsync(@"C:\x\a.patch");
        Assert.Equal($"editor {editor} C:\\x\\a.patch", launcher.Calls.Single());
    }

    [Fact]
    public async Task Missing_executables_are_rejected_with_r32_message()
    {
        using var test = new TestShell();
        test.Feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        _ = test.Feature.OpenSettingsAsync();
        var dialog = (SettingsDialog)test.Dialogs.Current!;
        dialog.GitPath = Path.Combine(test.Root, "missing", "git.exe");
        dialog.EditorPath = "relative.exe";
        await dialog.AcceptAsync();
        Assert.False(dialog.IsClosed);
        Assert.Equal("Choose existing Git and editor executables.", dialog.Error);
        Assert.EndsWith("does not exist.", dialog.GitError);
        Assert.StartsWith("Enter the full path", dialog.EditorError);
        Assert.False(dialog.CanAccept);
        dialog.EditorPath = "";
        dialog.GitPath = "";
        Assert.True(dialog.CanAccept);
        dialog.Cancel();
    }

    [Fact]
    public async Task Identity_edits_inside_settings_are_kept_until_settings_is_saved()
    {
        // Inconsistency 15: R32 saved identity edits even when the outer dialog was cancelled.
        using var test = new TestShell(settings =>
        {
            settings.AuthorProfiles.Add(Work);
            CommitIdentities.SetDefault(settings, Work);
        });
        test.Feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        _ = test.Feature.OpenSettingsAsync();
        var settings = (SettingsDialog)test.Dialogs.Current!;
        await WaitFor(() => !settings.IsDiscovering);                      // discovery rebuilds the identity list

        var editing = settings.EditIdentitiesAsync();
        var identities = Assert.IsType<IdentitiesDialog>(test.Dialogs.Current);
        Assert.Same(settings, test.Dialogs.Covered.Single());              // shown over Settings, not queued behind it
        Assert.Equal("Done", identities.PrimaryText);
        identities.Editor.Replace(identities.Editor.Entries[0], Home);
        await identities.AcceptAsync();
        await editing;
        Assert.Same(settings, test.Dialogs.Current);                       // Settings comes back
        Assert.True(settings.HasIdentityEdits);
        Assert.Equal(Home, settings.DefaultIdentity.Identity);             // the edited default is remapped in the draft
        Assert.Equal([Work], test.Store.Current.AuthorProfiles);           // nothing written yet

        settings.Cancel();
        Assert.Equal([Work], test.Store.Current.AuthorProfiles);
        Assert.Equal(Work, CommitIdentities.Default(test.Store.Current));
        Assert.False(test.Dialogs.IsOpen);

        // Same edit, then Save.
        _ = test.Feature.OpenSettingsAsync();
        settings = (SettingsDialog)test.Dialogs.Current!;
        await WaitFor(() => !settings.IsDiscovering);
        editing = settings.EditIdentitiesAsync();
        identities = (IdentitiesDialog)test.Dialogs.Current!;
        identities.Editor.Replace(identities.Editor.Entries[0], Home);
        await identities.AcceptAsync();
        await editing;
        await settings.AcceptAsync();
        Assert.Equal([Home], test.Store.Current.AuthorProfiles);
        Assert.Equal(Home, CommitIdentities.Default(test.Store.Current));
    }

    [Fact]
    public async Task The_identities_command_is_its_own_save_and_cancel_unit()
    {
        using var test = new TestShell(settings => settings.AuthorProfiles.Add(Work));
        _ = test.Shell.Commands[SettingsCommands.EditIdentities].ExecuteAsync();
        var dialog = Assert.IsType<IdentitiesDialog>(test.Dialogs.Current);
        Assert.Equal("Save", dialog.PrimaryText);
        dialog.Editor.Add(Home);
        dialog.Cancel();
        Assert.Equal([Work], test.Store.Current.AuthorProfiles);

        _ = test.Shell.Commands[SettingsCommands.EditIdentities].ExecuteAsync();
        dialog = (IdentitiesDialog)test.Dialogs.Current!;
        dialog.Editor.Add(Home);
        await dialog.AcceptAsync();
        Assert.Equal([Work, Home], test.Store.Current.AuthorProfiles);
    }

    [Fact]
    public async Task Removing_an_identity_asks_naming_it_and_defaults_to_keep()
    {
        using var test = new TestShell(settings => settings.AuthorProfiles.AddRange([Work, Home]));
        _ = test.Shell.Commands[SettingsCommands.EditIdentities].ExecuteAsync();
        var dialog = (IdentitiesDialog)test.Dialogs.Current!;
        var removing = dialog.RemoveAsync(dialog.Editor.Entries[1]);
        var confirm = Assert.IsType<ConfirmationDialog>(test.Dialogs.Current);
        Assert.Equal("Alex <alex@home.example>", confirm.Target);
        Assert.True(confirm.IsDestructive);
        Assert.Equal(DialogDefault.Cancel, confirm.Default);
        confirm.ActivateDefault();                                         // Enter keeps it
        await removing;
        Assert.Equal(2, dialog.Editor.Entries.Count);
        Assert.Same(dialog, test.Dialogs.Current);

        removing = dialog.RemoveAsync(dialog.Editor.Entries[1]);
        await ((ConfirmationDialog)test.Dialogs.Current!).AcceptAsync();
        await removing;
        Assert.Single(dialog.Editor.Entries);

        // Adding a duplicate through the form is refused with R32's message.
        var adding = dialog.AddAsync();
        var form = Assert.IsType<IdentityFormDialog>(test.Dialogs.Current);
        form.NameField.Text = Work.Name;
        form.EmailField.Text = Work.Email;
        await form.AcceptAsync();
        Assert.Equal("This identity already exists.", form.Error);
        form.Cancel();
        await adding;
        dialog.Cancel();
    }

    [Fact]
    public async Task Repository_settings_open_once_and_save_alias_and_app_default()
    {
        var common = Path.Combine(Path.GetTempPath(), "gwc-missing-repo", ".git");
        var entry = new RecentRepository(common, Path.GetDirectoryName(common)!, Path.GetDirectoryName(common)!);
        using var test = new TestShell(settings =>
        {
            settings.Recent.Add(entry);
            CommitIdentities.SetDefault(settings, Work);
        });
        var first = test.Feature.OpenRepositorySettingsAsync(entry);
        await WaitFor(() => test.Feature.OpenRepositoryDialog != null);
        var dialog = test.Feature.OpenRepositoryDialog!;
        Assert.Equal("Repository settings · gwc-missing-repo", dialog.Title);

        // A second request while it is open does nothing (inconsistency 17).
        await test.Feature.OpenRepositorySettingsAsync(entry);
        Assert.Same(dialog, test.Dialogs.Current);
        Assert.Equal(0, test.Dialogs.Pending);
        Assert.False(test.Shell.Commands[RepositoryCommands.RepositorySettings].CanExecute(entry));

        // No Git here: the remote section reports it, alias and identity still save.
        await WaitFor(() => !dialog.IsWorking);
        Assert.True(dialog.StatusIsError);
        Assert.Equal("App default · Alex Morgan <alex@work.example>", dialog.IdentityChoices[1].Caption);
        dialog.Alias = " Orchard ";
        dialog.Identity = dialog.IdentityChoices[1];
        await dialog.AcceptAsync();
        await first;
        Assert.Equal("Orchard", test.Store.Current.Recent.Single().Alias);
        Assert.Equal(RepositoryIdentityChoice.AppDefault, CommitIdentities.ChoiceFor(test.Store.Current, common));
        Assert.Empty(test.Store.Current.AuthorByRepository);
        Assert.Null(test.Feature.OpenRepositoryDialog);
    }

    [Fact]
    public async Task Nested_dialogs_return_to_the_covered_one_and_queued_ones_wait()
    {
        using var test = new TestShell();
        var outer = test.Dialogs.ConfirmAsync("Outer", "m", null, "OK");
        var queued = test.Dialogs.ConfirmAsync("Queued", "m", null, "OK");
        var over = test.Dialogs.ConfirmOverAsync("Over", "m", null, "OK");
        Assert.Equal("Over", test.Dialogs.Current!.Title);
        test.Dialogs.Current.Cancel();
        Assert.False(await over);
        Assert.Equal("Outer", test.Dialogs.Current!.Title);
        await test.Dialogs.Current.AcceptAsync();
        Assert.True(await outer);
        Assert.Equal("Queued", test.Dialogs.Current!.Title);
        test.Dialogs.Current.Cancel();
        Assert.False(await queued);
        Assert.False(test.Dialogs.IsOpen);
    }

    private static async Task WaitFor(Func<bool> condition, int timeoutMs = 10_000)
    {
        var clock = System.Diagnostics.Stopwatch.StartNew();
        while (!condition())
        {
            if (clock.ElapsedMilliseconds > timeoutMs)
                throw new TimeoutException("The condition was not met.");
            await Task.Delay(10);
        }
    }
}
