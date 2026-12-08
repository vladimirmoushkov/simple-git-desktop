using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Header;

// Repository registry: add existing, clone, initialize, remove from the list (PARITY §1).
public sealed partial class HeaderActions
{
    private void AttachRegistry()
    {
        _commands[RepositoryCommands.AddExisting].SetHandler(_ => AddExistingAsync(), _ => !_operations.IsWriting);
        _commands[RepositoryCommands.Clone].SetHandler(_ => CloneAsync(), _ => !_operations.IsWriting);
        _commands[RepositoryCommands.Initialize].SetHandler(_ => InitializeAsync(), _ => !_operations.IsWriting);
        _commands[RepositoryCommands.RemoveRepository].SetHandler(parameter => RemoveAsync(Item<RepositoryItem>(parameter)),
            parameter => !_operations.IsWriting && (parameter is RepositoryItem || _workspace.HasSession),
            _ => _operations.IsWriting ? "Wait for the running Git operation to finish" : null);
    }

    /// <summary>
    /// "Add existing…": a folder picker starting in the open checkout (R32 "Open"). It has no confirmation step, so a
    /// repository new to the list gets Git's speed-ups silently (when the remembered answer is yes), with Undo in the notice.
    /// </summary>
    private async Task AddExistingAsync()
    {
        _title.CloseFlyouts();
        var folder = await _platform.Files.PickFolderAsync("Open a repository or worktree", Session?.CheckoutPath).ConfigureAwait(true);
        if (folder != null)
            OpenAfterAdd(folder, null, SpeedUpAfterOpen.Silent);
    }

    /// <summary>"Initialize…": a folder; one that already has <c>.git</c> is just opened (R32). Speed-ups as Add existing.</summary>
    private async Task InitializeAsync()
    {
        _title.CloseFlyouts();
        var folder = await _platform.Files.PickFolderAsync("Choose a folder for the Git repository", null).ConfigureAwait(true);
        if (folder == null)
            return;
        var path = Path.GetFullPath(folder);
        var existing = await Task.Run(() => Directory.Exists(Path.Combine(path, ".git")) || File.Exists(Path.Combine(path, ".git")))
            .ConfigureAwait(true);
        if (existing)
        {
            OpenAfterAdd(path, null, SpeedUpAfterOpen.Silent);
            return;
        }
        if (await _workspace.GetGitAsync().ConfigureAwait(true) is not { } git)
        {
            _operations.ReportError(new GitException("Git was not found. Install Git and make sure it is on PATH.", -1));
            return;
        }
        if (_operations.IsWriting)
        {
            _operations.ShowNotice(BlockedByWrite);
            return;
        }
        if (await _operations.RunAsync("Initializing repository…", operation => git.InitializeAsync(path, operation.Token),
                OperationOptions.Write).ConfigureAwait(true))
            OpenAfterAdd(path, "Repository initialized", SpeedUpAfterOpen.Silent);
    }

    /// <summary>
    /// "Clone…": the dialog runs the clone with progress and Cancel, then the clone opens (R32 §1). Its "Speed up Git for
    /// this repository" box starts with the remembered answer; a finished clone remembers the new one.
    /// </summary>
    private async Task CloneAsync()
    {
        _title.CloseFlyouts();
        var recent = _workspace.Settings.Current.Recent.FirstOrDefault()?.MainPath ?? Session?.MainPath;
        // The folder of the last repository suggests where the clone goes. The dialog opens at once; whether that folder
        // still exists is checked behind it (a slow or missing drive never holds it back).
        var parent = recent == null ? null : Path.GetDirectoryName(Path.TrimEndingDirectorySeparator(recent));
        var speedUp = _settings.SpeedUp;
        var dialog = new CloneDialog(parent, _title.AuthenticationChoice, speedUp.DefaultChoice, speedUp.Os) { Run = RunCloneAsync };
        var shown = _dialogs.ShowAsync(dialog);
        if (parent != null)
            _ = dialog.LoadBehindAsync("Checking the suggested folder…", token => Task.Run(() => Directory.Exists(parent), token),
                exists =>
                {
                    if (!exists)
                        dialog.ForgetDefaultParent();
                }, null, _workspace.Ui, _workspace.Time);
        if (await shown.ConfigureAwait(true) && dialog.ClonedPath is { } cloned)
        {
            speedUp.RememberChoice(dialog.SpeedUp.IsChecked);
            OpenAfterAdd(cloned, "Repository cloned", dialog.SpeedUp.IsChecked ? SpeedUpAfterOpen.Chosen : SpeedUpAfterOpen.None);
        }
    }

    private async Task<bool> RunCloneAsync(CloneDialog dialog, CancellationToken token)
    {
        if (_operations.IsWriting)
        {
            dialog.Error = BlockedByWrite;
            return false;
        }
        if (await _workspace.GetGitAsync().ConfigureAwait(true) is not { } git)
        {
            dialog.Error = "Git was not found. Install Git and make sure it is on PATH.";
            return false;
        }
        var url = dialog.Url.Text.Trim();
        var destination = Path.GetFullPath(dialog.Destination.Text.Trim());
        var authentication = dialog.Authentication?.Authentication;
        var existedBefore = await Task.Run(() => Directory.Exists(destination), token).ConfigureAwait(true);
        var name = Path.GetFileName(Path.TrimEndingDirectorySeparator(destination));
        var text = $"Cloning {name}…";
        var operation = _operations.Start(text, OperationOptions.Write, token);
        var clock = StartClock();
        string? phase = null;
        dialog.ShowProgress(text);
        // The dialog shows Git's phase ("Cloning orchard · Receiving objects 45%") or the elapsed time before Git reports.
        using var progress = new GitOperationProgress(operation, text, _workspace.Time,
            AuthenticationRules.MayPrompt(authentication, url), shown => Volatile.Write(ref phase, shown));
        using var ticker = _workspace.Time.CreateTimer(_ => _workspace.Ui.Post(() =>
        {
            if (operation.IsRunning && !dialog.IsClosed)
                dialog.ShowProgress(Volatile.Read(ref phase) ?? $"{text} {clock.Elapsed.TotalSeconds:0} s");
        }), null, TimeSpan.FromMilliseconds(250), TimeSpan.FromMilliseconds(250));
        try
        {
            // Core runs every saved mode itself (an executable SSH client on every OS since main bc3d7f0).
            var location = await git.CloneAsync(url, destination, progress, operation.Token, authentication).ConfigureAwait(true);
            if (authentication is { Kind: not GitAuthenticationKind.GitDefaults })
            {
                // R32: a chosen authentication is saved for origin (or the first remote).
                var remotes = await git.ListRemotesAsync(location, CancellationToken.None).ConfigureAwait(true);
                var remote = remotes.Contains("origin") ? "origin" : remotes.FirstOrDefault();
                if (remote != null)
                    RemoteAuthenticationStore.Save(_workspace.Settings, location.CommonDirectory, remote, authentication);
            }
            operation.Complete("Repository cloned");
            dialog.ClonedPath = destination;
            return true;
        }
        catch (OperationCanceledException) when (operation.Token.IsCancellationRequested)
        {
            operation.Report("Removing the partly cloned folder…");
            await Task.Run(() => RemovePartialClone(destination, existedBefore), CancellationToken.None).ConfigureAwait(true);
            operation.Cancelled();
            if (!dialog.IsClosed)
                dialog.Error = "Clone cancelled.";
            return false;
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            operation.Fail(ex);
            dialog.Error = OperationError.From(ex).Summary;
            return false;
        }
    }

    /// <summary>
    /// After a cancelled clone: removes what Git wrote. A folder that did not exist before is deleted; a folder that
    /// existed (it was empty, the dialog checks) is emptied. Retries briefly while killed processes release files.
    /// </summary>
    internal static void RemovePartialClone(string destination, bool existedBefore)
    {
        for (var attempt = 0; attempt < 10; attempt++)
        {
            try
            {
                if (!Directory.Exists(destination))
                    return;
                foreach (var file in Directory.EnumerateFiles(destination, "*", SearchOption.AllDirectories))
                    File.SetAttributes(file, FileAttributes.Normal);
                if (existedBefore)
                {
                    foreach (var directory in Directory.EnumerateDirectories(destination))
                        Directory.Delete(directory, recursive: true);
                    foreach (var file in Directory.EnumerateFiles(destination))
                        File.Delete(file);
                }
                else
                    Directory.Delete(destination, recursive: true);
                return;
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Thread.Sleep(100 * (attempt + 1));
            }
        }
    }

    /// <summary>
    /// "Remove from list": confirms naming the repository, closes it if it is open (back to Welcome), and forgets its
    /// registry entries, saved identity and saved authentication; the composer drops its draft through
    /// <see cref="Shell.TitleBarViewModel.RepositoryRemoved"/> (inconsistency 10). Disabled while writing (inconsistency 9).
    /// </summary>
    private async Task RemoveAsync(RepositoryItem? item)
    {
        var session = Session;
        var entry = item?.Entry ?? (session == null ? null
            : _workspace.Settings.Current.Recent.FirstOrDefault(recent => PathKeys.Same(recent.CommonDirectory, session.Location.CommonDirectory))
              ?? new RecentRepository(session.Location.CommonDirectory, session.MainPath, session.CheckoutPath));
        if (entry == null)
            return;
        _title.CloseFlyouts();
        var caption = entry.Caption;
        if (!await _dialogs.ConfirmAsync($"Remove {caption} from the list?",
                "The files stay on disk. The repository's saved commit identity, remote authentication and unsent commit message are forgotten.",
                entry.MainPath, "Remove from list", destructive: true).ConfigureAwait(true))
            return;
        if (_operations.IsWriting)
        {
            _operations.ShowNotice(BlockedByWrite);
            return;
        }
        var common = entry.CommonDirectory;
        if (Session is { } open && PathKeys.Same(open.Location.CommonDirectory, common) || _workspace.IsOpening && session != null &&
            PathKeys.Same(session.Location.CommonDirectory, common))
            _workspace.Close();
        _workspace.Settings.Update(settings => RepositoryRegistry.RemoveEntry(settings, common));
        _settings.ForgetRepository(common);
        _title.RaiseRepositoryRemoved(common);
        _title.LoadRepositories();
        _operations.ShowNotice($"Removed {caption} from the list");
    }
}
