using System.Diagnostics;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Header;

/// <summary>
/// The title bar's actions: the repository registry (add, clone, initialize, remove), worktrees (new, move, lock,
/// unlock, delete), branches (switch, new, merge, delete) and sync (fetch, pull, push, publish, rewrite). Each is a
/// registry command; every write goes through the operation tracker, checks after its dialog that the same checkout
/// is still open and nothing else is writing, and then re-reads the checkout and the cached flyout rows.
/// <para>
/// Enable rules follow R32 (PARITY §2–4) and are also gated on "ready" (open, not opening, not writing) — R32 left
/// Move, Lock, Unlock and Remove registration enabled during writes and then dropped them silently (inconsistency 9).
/// </para>
/// UI thread.
/// </summary>
public sealed partial class HeaderActions
{
    public const string BlockedByWrite = "Wait for the running Git operation to finish.";
    public const string CheckoutChanged = "The checkout changed meanwhile. Try again.";

    private readonly TitleBarViewModel _title;
    private readonly WorkspaceController _workspace;
    private readonly CommandRegistry _commands;
    private readonly DialogService _dialogs;
    private readonly PlatformServices _platform;
    private readonly OperationTracker _operations;
    private readonly SettingsFeature _settings;
    private PendingOpen? _pendingOpen;

    /// <summary>What happens once a checkout a registry action asked for has opened.</summary>
    private enum SpeedUpAfterOpen { None, Silent, Chosen }

    /// <param name="Known">The common directories in the list when the open was asked for (a speed-up applies only to a new one).</param>
    private sealed record PendingOpen(string Path, string? Notice, SpeedUpAfterOpen SpeedUp, IReadOnlySet<string> Known);

    internal HeaderActions(TitleBarViewModel title, WorkspaceController workspace, CommandRegistry commands, DialogService dialogs,
        PlatformServices platform, SettingsFeature settings)
    {
        _title = title;
        _settings = settings;
        _workspace = workspace;
        _commands = commands;
        _dialogs = dialogs;
        _platform = platform;
        _operations = workspace.Operations;
        CloseGuard = new CloseGuard(_operations, workspace.Ui);
        _workspace.Opened += OnOpened;
        AttachRegistry();
        AttachWorktrees();
        AttachBranches();
        AttachSync();
    }

    /// <summary>The rule for closing the window while Git works (inconsistency 20).</summary>
    public CloseGuard CloseGuard { get; }

    private WorkspaceSession? Session => _workspace.Session;

    /// <summary>R32's "ready": a checkout is open, nothing is opening and no write runs.</summary>
    private bool Ready => _workspace.HasSession && !_workspace.IsOpening && !_operations.IsWriting;

    private bool IsWorktree => Session is { Location.IsBare: false };

    private string? NotReadyReason() =>
        !_workspace.HasSession ? "Open a repository first"
        : _workspace.IsOpening ? "Wait for the checkout to open"
        : _operations.IsWriting ? "Wait for the running Git operation to finish"
        : null;

    /// <summary>Opens <paramref name="path"/> and shows <paramref name="notice"/> once it is open (R32 footer after routing).</summary>
    public void OpenWithNotice(string path, string notice) => OpenAfterAdd(path, notice, SpeedUpAfterOpen.None);

    /// <summary>
    /// Opens <paramref name="path"/>; once it is open shows <paramref name="notice"/> and, when its repository was not in
    /// the list yet, speeds up Git for it: <see cref="SpeedUpAfterOpen.Silent"/> (Add existing, Initialize) with the
    /// remembered answer and Undo in the notice, <see cref="SpeedUpAfterOpen.Chosen"/> (Clone) as its checkbox said.
    /// </summary>
    private void OpenAfterAdd(string path, string? notice, SpeedUpAfterOpen speedUp)
    {
        var known = speedUp == SpeedUpAfterOpen.None ? new HashSet<string>()
            : _workspace.Settings.Current.Recent.Select(entry => PathKeys.Normalize(entry.CommonDirectory)).ToHashSet(PathKeys.Comparer);
        _pendingOpen = new PendingOpen(path, notice, speedUp, known);
        _workspace.Open(path);
    }

    private void OnOpened()
    {
        if (_pendingOpen is not { } pending || Session is not { } session)
            return;
        _pendingOpen = null;
        var requested = Path.GetFullPath(pending.Path);
        // A folder picked inside a checkout opens the checkout.
        if (!PathKeys.Same(requested, session.CheckoutPath) &&
            !PathKeys.Normalize(requested).StartsWith(PathKeys.Normalize(session.CheckoutPath) + Path.DirectorySeparatorChar, PathKeys.Comparison))
            return;
        if (pending.Notice != null)
            _operations.ShowNotice(pending.Notice);
        if (pending.SpeedUp != SpeedUpAfterOpen.None && !pending.Known.Contains(PathKeys.Normalize(session.Location.CommonDirectory)))
            _ = _settings.SpeedUp.AfterAddedAsync(session, silent: pending.SpeedUp == SpeedUpAfterOpen.Silent);
    }

    private bool SameCheckout(WorkspaceSession before) =>
        Session is { } now && PathKeys.Same(now.CheckoutPath, before.CheckoutPath) &&
        PathKeys.Same(now.Location.CommonDirectory, before.Location.CommonDirectory);

    private bool SameRepository(WorkspaceSession before) =>
        Session is { } now && PathKeys.Same(now.Location.CommonDirectory, before.Location.CommonDirectory);

    /// <summary>After a dialog: the checkout must still be open and nothing may be writing; says why otherwise.</summary>
    private bool CanStillWrite(WorkspaceSession before)
    {
        if (!SameCheckout(before))
        {
            _operations.ShowNotice(CheckoutChanged);
            return false;
        }
        if (_operations.IsWriting)
        {
            _operations.ShowNotice(BlockedByWrite);
            return false;
        }
        return true;
    }

    /// <summary>
    /// Runs a write through the tracker, then (if the same repository is still open) re-reads the checkout in the
    /// background — which keeps the completion notice or the error — and the cached flyout rows; or runs
    /// <paramref name="after"/> instead of the re-read when it succeeded (R32 <c>RunWriteAsync</c>).
    /// </summary>
    private async Task<bool> RunWriteAsync(string text, Func<Operation, Task> work, string? notice, OperationOptions options,
        Action? after = null)
    {
        var session = Session;
        if (_operations.IsWriting)
        {
            _operations.ShowNotice(BlockedByWrite);
            return false;
        }
        var succeeded = await _operations.RunAsync(text, work, options, notice).ConfigureAwait(true);
        if (session != null && SameRepository(session) && !_workspace.IsOpening)
        {
            _title.InvalidateLists();
            if (succeeded && after != null)
                after();
            else
                _workspace.Refresh(background: true);
        }
        else if (succeeded && after != null && session == null)
            after();
        return succeeded;
    }

    /// <summary>A short read the user waits for (branch list before a dialog): cancellable, reported, latest wins.</summary>
    private async Task<T?> ReadAsync<T>(string text, Func<CancellationToken, Task<T>> read) where T : class
    {
        var operation = _operations.Start(text, OperationOptions.Read);
        try
        {
            var result = await Task.Run(() => read(operation.Token), operation.Token).ConfigureAwait(true);
            operation.Complete();
            return result;
        }
        catch (OperationCanceledException) when (operation.Token.IsCancellationRequested)
        {
            operation.Cancelled();
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            operation.Fail(ex);
        }
        return null;
    }

    /// <summary>
    /// Reads what an open dialog needs behind it (the dialog opened at once with the cached data): off the UI thread,
    /// latest request wins, cancelled when the dialog closes, a muted line in the dialog only after 150 ms. The result
    /// is applied while the same checkout is open. A failed read, or one for a checkout that is no longer open, goes to
    /// <paramref name="failed"/>; by default the dialog keeps the cached data (Git still rejects a real conflict when the
    /// user goes ahead, and the write checks the checkout again).
    /// </summary>
    private void LoadBehind<T>(DialogViewModel dialog, WorkspaceSession session, string text, Func<CancellationToken, Task<T>> read,
        Action<T> apply, Action<Exception>? failed = null) =>
        _ = dialog.LoadBehindAsync(text, read, result =>
        {
            if (SameCheckout(session))
                apply(result);
            else
                failed?.Invoke(new InvalidOperationException(CheckoutChanged));
        }, failed, _workspace.Ui, _workspace.Time);

    /// <summary>Runs a Core write with its progress shown on <paramref name="operation"/> (Git's phase and percent).</summary>
    private async Task WithProgress(Operation operation, string subject, Func<IProgress<GitProgress>, Task> work)
    {
        using var progress = new GitOperationProgress(operation, subject, _workspace.Time, mayPrompt: false);
        await work(progress).ConfigureAwait(true);
    }

    private static T? Item<T>(object? parameter) where T : SelectorItem => parameter as T;

    private static string Short(string id) => id.Length >= 8 ? id[..8] : id;

    private static Stopwatch StartClock() => Stopwatch.StartNew();
}
