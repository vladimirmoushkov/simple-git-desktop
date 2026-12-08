using System.Diagnostics;
using Avalonia;
using Avalonia.Headless;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Styling;
using Avalonia.VisualTree;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// <c>--selfcheck --area settings</c>: drives the settings feature headlessly with key input over a disposable
/// repository (<see cref="SettingsFixture"/>): Settings opens at once and keeps focus inside, access keys, live theme and
/// its revert, nested identities (Esc closes only the inner dialog), Repository settings (one at a time, Esc closes,
/// remotes compared with the Git CLI), a check that waits for a sign-in shows "Waiting for sign-in…" and stops on Cancel
/// while the window keeps handling input, a successful check, adding a remote, and GitHub sign-in cancel. Settings'
/// About group: Copy diagnostics and "Check for updates" with the update notice from a fake client (<see cref="UpdatesCheck"/>).
/// Exit code 0 when every check passes.
/// </summary>
internal static class SettingsSelfCheck
{
    private static int _failures;

    public static int Run()
    {
        SettingsFixture.Setup();
        Application.Current!.RequestedThemeVariant = ThemeVariant.Light;
        using var fixture = SettingsFixture.Create();
        var window = SettingsFixture.OpenWindow(fixture.NewSettings(ThemePreference.Light), ThemePreference.Light, 1270, 810, fixture.Repository);
        Check("workspace opens", window.Controller.Session != null);
        if (window.Controller.Session == null)
            return 1;
        var shell = window.Shell;
        var feature = shell.SettingsFeature;
        var dialogs = shell.Dialogs;

        // ---------------------------------------------------------------- Settings
        // A user opens Settings seconds after the window, not within 2 s: let the idle prewarm run first.
        Pump(3_000);
        var never = new TaskCompletionSource<ToolCatalog>();
        feature.SetTools(never.Task);
        window.TitleBar.FocusTarget.Focus(NavigationMethod.Tab);
        var clock = Stopwatch.StartNew();
        Press(window, Key.OemComma, RawInputModifiers.Control);
        var opened = clock.ElapsedMilliseconds;
        var settings = dialogs.Current as SettingsDialog;
        Check($"Ctrl+, opens Settings at once while discovery runs ({opened} ms)", settings is { IsDiscovering: true });
        Pump(100);
        Check("focus starts in the Git executable field", FocusedIn(window, "GitBox"));
        AccessKeysAreNamesWithoutMarkers(window, "Settings");
        Press(window, Key.E, RawInputModifiers.Alt);
        Check("Alt+E moves to the Editor field", FocusedIn(window, "EditorBox"));
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Press(window, Key.Tab);
        Check("Tab stays inside the dialog", window.DialogLayer.IsKeyboardFocusWithin);

        settings!.IsDarkTheme = true;
        Pump(100);
        Check("the theme applies live", Application.Current.ActualThemeVariant == ThemeVariant.Dark);
        Press(window, Key.Escape);
        Pump(100);
        Check("Esc closes Settings", !dialogs.IsOpen);
        Check("Cancel restores the theme", Application.Current.ActualThemeVariant == ThemeVariant.Light &&
                                           shell.Settings.Current.Theme == ThemePreference.Light);
        Check("focus returns to the invoking control", window.TitleBar.IsKeyboardFocusWithin);

        // Discovery that finishes after the dialog is shown rebuilds the identity list: the default stays shown (QA D10).
        var later = new TaskCompletionSource<ToolCatalog>();
        feature.SetTools(later.Task);
        Press(window, Key.OemComma, RawInputModifiers.Control);
        Pump(() => dialogs.Current is SettingsDialog, 2_000);
        var discovering = dialogs.Current as SettingsDialog;
        Pump(100);
        later.SetResult(ToolCatalog.Empty);
        Pump(() => discovering is { IsDiscovering: false }, 10_000);
        Pump(100);
        var identityBox = window.DialogLayer.GetVisualDescendants().OfType<ComboBox>().FirstOrDefault(box => box.Name == "IdentityBox");
        Check("the default commit identity shows after discovery finishes (QA D10)", discovering is { IsDiscovering: false } &&
            identityBox?.SelectedItem is IdentityChoice shown && ReferenceEquals(shown, discovering.DefaultIdentity) &&
            discovering.IdentityChoices.Contains(shown) && shown.Caption.Length > 0);
        Press(window, Key.Escape);
        Pump(100);

        // Nested identities: Esc closes only the inner dialog; nothing is saved until Settings is.
        feature.SetTools(Task.FromResult(ToolCatalog.Empty));
        clock.Restart();
        window.KeyPress(Key.OemComma, RawInputModifiers.Control, PhysicalKey.None, null);
        var created = clock.Elapsed.TotalMilliseconds;
        SettingsFixture.Pump(() => window.DialogLayer.IsKeyboardFocusWithin, 2_000);
        var focused = clock.Elapsed.TotalMilliseconds;
        window.KeyRelease(Key.OemComma, RawInputModifiers.Control, PhysicalKey.None, null);
        Check($"second open: dialog shown {created:0} ms after the key, focused inside {focused:0} ms", dialogs.Current is SettingsDialog && focused < 1_000);
        settings = (SettingsDialog)dialogs.Current!;
        Pump(100);
        Press(window, Key.D, RawInputModifiers.Alt);
        Pump(100);
        var identities = dialogs.Current as IdentitiesDialog;
        Check("Alt+D opens identities over Settings", identities != null && dialogs.Covered.Contains(settings));
        AccessKeysAreNamesWithoutMarkers(window, "Commit identities");
        var addButton = window.DialogLayer.GetVisualDescendants().OfType<Button>().FirstOrDefault(button => button.Name == "AddButton");
        Check("“_Add…” is named “Add…” with the access key Alt+A (QA D11)", addButton != null &&
            AccessibilityProbe.NameOf(addButton) == "Add…" && AccessibilityProbe.AccessKeyOf(addButton) == "Alt+A");
        Press(window, Key.A, RawInputModifiers.Alt);
        Pump(100);
        Check("Alt+A opens the Add identity form", dialogs.Current is IdentityFormDialog);
        Check("the form focuses Name", Focused(window) is TextBox);
        window.KeyTextInput("Robin Example");
        Press(window, Key.Tab);
        window.KeyTextInput("robin@example.com");
        Press(window, Key.Enter);
        Pump(100);
        Check("Enter adds the identity", identities != null && identities.Editor.Entries.Any(entry => entry.Email == "robin@example.com"));
        var profileRows = AccessibilityProbe.RowNames(window.DialogLayer, SettingsFixture.Pump);
        Check("identity profile rows are named by the identity, not their type (QA D2)", profileRows.Count > 0 &&
            profileRows.All(row => !AccessibilityProbe.IsTypeNameOrEmpty(row.Name)) &&
            profileRows.Any(row => row.Name?.Contains("robin@example.com", StringComparison.Ordinal) == true));
        Press(window, Key.Escape);
        Pump(100);
        Check("Esc closes only the identities dialog", ReferenceEquals(dialogs.Current, settings));
        Check("cancelled identity edits are not saved", shell.Settings.Current.AuthorProfiles.All(profile => profile.Email != "robin@example.com"));
        Press(window, Key.Escape);
        Pump(100);

        // ---------------------------------------------------------------- About: Copy diagnostics, Check for updates
        // A fake HTTP client stands in for GitHub; nothing leaves the process (Shots/UpdatesCheck.cs).
        UpdatesCheck.Settings(window, fixture, Check);

        // ---------------------------------------------------------------- Repository settings
        _ = feature.OpenRepositorySettingsAsync();
        Pump(() => feature.OpenRepositoryDialog is { IsReady: true, IsWorking: false }, 15_000);
        var repository = feature.OpenRepositoryDialog;
        Check("Repository settings loads the remotes", repository is { IsReady: true });
        AccessKeysAreNamesWithoutMarkers(window, "Repository settings");
        var cliRemotes = fixture.Run(fixture.Repository, "remote").Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).Order();
        Check("remotes match git remote", repository!.Remotes.Where(item => !item.IsNew).Select(item => item.Name).Order().SequenceEqual(cliRemotes));
        Check("origin is selected with its URL", repository.SelectedRemote?.Name == "origin" && repository.Url == "https://github.com/example/orchard.git");
        Check("GitHub accounts is offered for github.com over HTTPS", repository.ShowGitHubAccounts && repository.ShowAccount);
        _ = feature.OpenRepositorySettingsAsync();
        Pump(50);
        Check("a second request does not open another", ReferenceEquals(dialogs.Current, repository) && dialogs.Pending == 0);

        // A check that waits for a sign-in (the client never answers): status row text, Cancel, input keeps working.
        repository.SelectedRemote = repository.Remotes.Single(item => item.Name == "mirror");
        Pump(() => repository.IsReady && !repository.IsWorking, 10_000);
        Check("the mirror's saved agent mode is shown", repository.Authentication.Mode.Kind == Core.GitAuthenticationKind.OpenSshAgent &&
                                                       repository.Authentication.ClientPath == fixture.SlowSsh);
        _ = repository.CheckConnectionAsync();
        Pump(() => shell.Operations.Current?.Text == SignInWatch.Text, 5_000);
        Check("after 2 s the status row reads Waiting for sign-in…", shell.Operations.Current?.Text == SignInWatch.Text &&
                                                                    shell.Operations.Current.CanCancel);
        Check("the dialog shows progress and Cancel", repository.IsWorking && repository.CanCancelWork &&
                                                      repository.PrimaryText == "Save alias and identity");
        var before = window.Controller.Generation;
        window.KeyTextInput("x");
        Press(window, Key.Back);
        Check("the window handles input meanwhile", window.Controller.Generation == before);
        clock.Restart();
        repository.CancelWork();
        Pump(() => !repository.IsWorking, 5_000);
        Check($"Cancel stops the check ({clock.ElapsedMilliseconds} ms)", !repository.IsWorking && repository.Status == "Cancelled" &&
                                                                         clock.ElapsedMilliseconds < 3_000);

        repository.SelectedRemote = repository.Remotes.Single(item => item.Name == "backup");
        Pump(() => repository.IsReady && !repository.IsWorking, 10_000);
        _ = repository.CheckConnectionAsync();
        Pump(() => !repository.IsWorking, 30_000);
        Check("a reachable remote checks out", repository.Status == "Connection succeeded");

        // Add a remote, compare with the Git CLI.
        repository.SelectedRemote = repository.Remotes.Single(item => item.IsNew);
        repository.NewRemoteName = "upstream";
        repository.Url = fixture.Bare;
        repository.Alias = "orchard-renamed";
        _ = repository.AcceptAsync();
        Pump(() => repository.IsClosed, 10_000);
        Check("Save closes Repository settings", repository.IsClosed);
        Check("the new remote is in git config", fixture.Run(fixture.Repository, "remote", "get-url", "upstream").Trim() == fixture.Bare);
        Check("the alias is saved", shell.Settings.Current.Recent.Any(entry => entry.Alias == "orchard-renamed"));
        Check("the new alias is in the repository chip and the window title at once (QA D12)",
            shell.Title.RepositoryText == "orchard-renamed" && shell.Title.RepositoryTooltip.StartsWith("orchard-renamed\n", StringComparison.Ordinal) &&
            window.Title == "orchard-renamed · Simple Git Desktop");

        _ = feature.OpenRepositorySettingsAsync();
        Pump(() => feature.OpenRepositoryDialog != null, 5_000);
        Pump(100);
        Press(window, Key.Escape);
        Pump(100);
        Check("Esc closes Repository settings", !dialogs.IsOpen);

        // Speed up Git: the checkbox read behind the dialog, applied after Save and checked with Git (Shots/SpeedUpCheck.cs).
        SpeedUpCheck.Settings(window, fixture, Check);

        // ---------------------------------------------------------------- GitHub accounts (fake GCM)
        _ = feature.ShowGitHubAccountsAsync(new SettingsShots.ShotAccounts(["alex-morgan"]));
        Pump(() => dialogs.Current is GitHubAccountsDialog { IsAvailable: true, IsWorking: false }, 5_000);
        var accounts = (GitHubAccountsDialog)dialogs.Current!;
        Check("accounts are listed", accounts.Accounts.SequenceEqual(["alex-morgan"]) && accounts.Status == "1 saved GitHub account");
        _ = accounts.SignInAsync();
        Pump(100);
        Check("sign-in waits with Cancel in the dialog and the status row", accounts.IsSigningIn && shell.Operations.Current?.Text == SignInWatch.Text);
        accounts.CancelSignIn();
        Pump(() => !accounts.IsWorking, 3_000);
        Check("Cancel stops the sign-in", !accounts.IsSigningIn && accounts.Status == "Cancelled" && shell.Operations.Current == null);
        _ = accounts.ForgetAsync();
        Pump(100);
        var confirm = dialogs.Current as ConfirmationDialog;
        Check("Forget asks, naming the account and its scope", confirm is { IsDestructive: true } && confirm.Target == "alex-morgan · github.com" &&
                                                            confirm.Message.Contains("every Git tool", StringComparison.Ordinal));
        Check("Forget is not the default", Focused(window) is Button { Name: "CancelButton" });
        Press(window, Key.Enter);
        Pump(100);
        Check("Enter keeps the account", accounts.Accounts.Count == 1 && ReferenceEquals(dialogs.Current, accounts));
        Press(window, Key.Escape);
        Pump(100);

        // ---------------------------------------------------------------- the authentication field in a form (clone dialog)
        var form = new EmbedForm(feature);
        _ = dialogs.ShowAsync(form);
        Pump(300);
        Check("the authentication fields render inside a form dialog", window.DialogLayer.GetVisualDescendants().OfType<Views.Dialogs.AuthenticationFieldsView>().Any());
        form.Auth.Fields.Mode = form.Auth.Fields.Modes.Single(mode => mode.Kind == Core.GitAuthenticationKind.HttpsGcm);
        form.Url.Text = "git@github.com:example/orchard.git";
        Pump(100);
        Check("the field follows the URL and blocks a mismatched mode", form.Auth.ValidationError == "Choose an HTTPS URL for Git Credential Manager." && !form.CanAccept);
        form.Url.Text = "https://github.com/example/orchard.git";
        Pump(100);
        Check("a matching URL clears it", form.Auth.ValidationError == null && form.CanAccept &&
                                          form.Auth.Authentication?.Kind == Core.GitAuthenticationKind.HttpsGcm);
        form.Cancel();
        Pump(50);

        window.Close();
        Pump(50);
        Console.WriteLine(_failures == 0 ? "All settings checks passed." : $"{_failures} settings check(s) failed.");
        return _failures == 0 ? 0 : 1;
    }

    /// <summary>A form like the clone dialog: a URL field and the authentication field after it.</summary>
    internal sealed class EmbedForm : FormDialog
    {
        public EmbedForm(SettingsFeature feature) : base("Clone repository")
        {
            Url = Add(new TextField("Repository URL", required: true));
            Auth = Add(feature.CreateAuthenticationField(Url));
            PrimaryText = "Clone";
        }

        public TextField Url { get; }
        public AuthenticationFormField Auth { get; }
    }

    private static object? Focused(TopLevel top) => top.FocusManager?.GetFocusedElement();

    private static bool FocusedIn(TopLevel top, string name) =>
        Focused(top) is Visual visual && (visual is Control { Name: var own } && own == name ||
                                          visual.GetVisualAncestors().OfType<Control>().Any(control => control.Name == name));

    private static void Press(Window window, Key key, RawInputModifiers modifiers = RawInputModifiers.None)
    {
        // Access keys match the key symbol, so letters carry theirs.
        var symbol = key is >= Key.A and <= Key.Z ? key.ToString().ToLowerInvariant() : null;
        window.KeyPress(key, modifiers, PhysicalKey.None, symbol);
        window.KeyRelease(key, modifiers, PhysicalKey.None, symbol);
        Pump(30);
    }

    /// <summary>No automation name in the open dialog carries an access-key underscore; each access key is reported (QA D11).</summary>
    private static void AccessKeysAreNamesWithoutMarkers(MainWindow window, string dialog)
    {
        var problems = AccessibilityProbe.AccessKeyProblems(window.DialogLayer);
        Check($"{dialog}: names without access-key underscores, access keys reported (QA D11)" +
              (problems.Count == 0 ? "" : ": " + string.Join("; ", problems)), problems.Count == 0);
    }

    private static void Pump(int milliseconds) => SettingsFixture.Pump(() => false, milliseconds);

    private static void Pump(Func<bool> done, int timeoutMs) => SettingsFixture.Pump(done, timeoutMs);

    private static void Check(string name, bool passed)
    {
        Console.WriteLine($"{(passed ? "PASS" : "FAIL")}  {name}");
        if (!passed)
            _failures++;
    }
}
