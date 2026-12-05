using System.Globalization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Threading;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public partial class MainWindow
{
    private CancellationTokenSource? _revisionRead;
    private string? _revisionActivity;
    private sealed record RecentCommit(string GitDirectory, string Tip);
    private RecentCommit? _recentCommit;
    private sealed record PendingTip(RepositoryLocation Checkout, string Tip, bool LocalOnly);
    private PendingTip? _pendingTip;
    private Commit? _pendingCommit;
    private CancellationTokenSource? _pendingRead;

    private bool CanEditHistory() => !_writing && _openRead == null && _repository?.WorktreePath != null &&
        _git != null && _status is { Branch: not null, Head: not null, Operation: null };

    private string? CurrentBranchName() => _status?.Branch ?? _worktrees.FirstOrDefault(item =>
        SamePath(item.Path, _repository?.CommandDirectory))?.Branch;

    private void BindBranchPicker()
    {
        var name = CurrentBranchName();
        var choices = _branches.ToList();
        var current = _branches.FirstOrDefault(branch => branch.Name == name);
        if (current == null && name != null)
        {
            current = new BranchReference(name, _repository?.WorktreePath);
            choices.Insert(0, current);
        }
        if (BranchPicker.ItemsSource is IReadOnlyList<BranchReference> existing && existing.SequenceEqual(choices))
            current = existing.FirstOrDefault(branch => branch.Name == name);
        else
            BranchPicker.ItemsSource = choices;
        if (!ReferenceEquals(BranchPicker.SelectedItem, current))
            BranchPicker.SelectedItem = current;
    }

    private void UpdateRecentCommitAction()
    {
        var show = _pendingCommit is { } commit && _status?.Head == commit.Id &&
            ReferenceEquals(_repository, _pendingTip?.Checkout);
        PendingCommitPanel.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
        UndoRecentCommitButton.IsEnabled = show && CanEditHistory();
        if (show && _pendingCommit is { } item)
        {
            var when = DateTimeOffset.TryParse(item.Date, CultureInfo.InvariantCulture, DateTimeStyles.None, out var stamp)
                ? stamp.ToLocalTime().ToString("g", CultureInfo.CurrentCulture) : item.Date;
            PendingCommitSubject.Text = item.Subject;
            PendingCommitByline.Text = $"{item.Author} · {when}";
            PendingCommitPanel.ToolTip = $"{item.ShortId} · {item.Subject}\n{PendingCommitByline.Text}";
        }
    }

    private void ResetPendingCommit()
    {
        Cancel(_pendingRead);
        _pendingTip = null;
        _pendingCommit = null;
    }

    private async Task RefreshPendingCommitAsync(GitRepository git, RepositoryLocation target, RepositoryStatus status,
        Task? preview)
    {
        var recent = _recentCommit is { } authored && status.Head == authored.Tip && SamePath(authored.GitDirectory, target.GitDirectory);
        if (target.WorktreePath == null || status.Branch == null || status.Head == null ||
            status.Upstream != null && status.Ahead == 0 && !recent)
        {
            ResetPendingCommit();
            UpdateRecentCommitAction();
            return;
        }

        var tip = new PendingTip(target, status.Head, status.Upstream == null && !recent);
        if (tip == _pendingTip)
            return;

        ResetPendingCommit();
        _pendingTip = tip;
        using var read = new CancellationTokenSource();
        _pendingRead = read;
        UpdateRecentCommitAction();
        try
        {
            if (preview != null)
                await preview.WaitAsync(read.Token);
            await Dispatcher.Yield(DispatcherPriority.ContextIdle);
            read.Token.ThrowIfCancellationRequested();
            var pending = await git.ReadPendingTipAsync(target, tip.Tip, tip.LocalOnly, read.Token);
            if (!read.IsCancellationRequested && ReferenceEquals(_pendingTip, tip) && ReferenceEquals(_repository, target))
                _pendingCommit = pending;
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (ReferenceEquals(_pendingTip, tip))
                _pendingTip = null;
        }
        finally
        {
            if (ReferenceEquals(_pendingRead, read))
                _pendingRead = null;
            UpdateRecentCommitAction();
        }
    }

    private bool CanUndoSelectedCommit() => CanEditHistory() && _revisionRead == null && CommitList.SelectedItems.Count == 1 &&
        CommitList.SelectedItem is Commit commit && commit.Id == _status?.Head;

    private bool CanSquashSelectedCommits() => CanEditHistory() && _revisionRead == null &&
        SelectedLinearCommits().Length > 1;

    private void UpdateHistoryActions()
    {
        HistoryUndoButton.IsEnabled = CanUndoSelectedCommit();
        HistoryUndoButton.ToolTip = HistoryUndoButton.IsEnabled ? "Undo the current tip and stage its changes" :
            "Undo is available for the latest commit on the current branch";
        HistorySquashButton.IsEnabled = CanSquashSelectedCommits();
    }

    private void OnCommitContextOpened(object sender, RoutedEventArgs e)
    {
        var count = CommitList.SelectedItems.Count;
        CopyCommitIdItem.Header = count > 1 ? "Copy commit _IDs" : "Copy commit _ID";
        CopyCommitIdItem.IsEnabled = count > 0;
        CopyCommitMessageItem.Header = count > 1 ? "Copy commit _messages" : "Copy commit _message";
        CopyCommitMessageItem.IsEnabled = count > 0 && _revisionRead == null;
        OpenCommitTerminalItem.IsEnabled = count == 1 && _repository != null && _git != null;
        HistoryEditSeparator.Visibility = count > 0 ? Visibility.Visible : Visibility.Collapsed;
        ContextUndoItem.Visibility = count == 1 ? Visibility.Visible : Visibility.Collapsed;
        ContextUndoItem.IsEnabled = CanUndoSelectedCommit();
        ContextSquashItem.Visibility = count > 1 ? Visibility.Visible : Visibility.Collapsed;
        ContextSquashItem.IsEnabled = CanSquashSelectedCommits();
    }

    private Commit[] SelectedLinearCommits()
    {
        if (CommitList.SelectedItems.Count < 2)
            return [];
        var selection = CommitList.SelectedItems.Cast<Commit>().ToDictionary(commit => commit.Id);
        if (selection.Values.Any(commit => commit.Parents.Count > 1))
            return [];
        var parents = selection.Values.SelectMany(commit => commit.Parents).ToHashSet(StringComparer.Ordinal);
        var tips = selection.Keys.Where(id => !parents.Contains(id)).ToArray();
        if (tips.Length != 1)
            return [];
        var chain = new List<Commit>();
        string? tip = tips[0];
        while (tip != null && selection.TryGetValue(tip, out var commit) && commit.Parents.Count <= 1)
        {
            chain.Add(commit);
            tip = commit.Parents.FirstOrDefault();
        }
        return chain.Count == selection.Count ? chain.ToArray() : [];
    }

    private void OnUndoSelectedCommit(object sender, RoutedEventArgs e)
    {
        if (CanUndoSelectedCommit())
            OnUndoCommit(sender, e);
    }

    private async void OnUndoCommit(object sender, RoutedEventArgs e)
    {
        if (!CanEditHistory() || _repository is not { } target || _git is not { } git ||
            _status is not { Branch: { } branch, Head: { } tip })
            return;

        if (MessageBox.Show(this, $"Undo {tip[..8]} on {branch}? The changes stay in this checkout. Git keeps them staged when the index already contains staged changes.", "Undo last commit",
                MessageBoxButton.OKCancel, MessageBoxImage.Question, MessageBoxResult.Cancel) != MessageBoxResult.OK)
            return;
        UndoCommitResult? undone = null;
        await RunWriteAsync("Undoing commit", "Commit undone", async () =>
        {
            undone = await git.UndoCommitWithPlacementAsync(target, branch, tip);
            if (_recentCommit?.Tip == tip)
                _recentCommit = null;
            if (!ReferenceEquals(target, _repository))
                _drafts.TryAdd(target.GitDirectory, NewDraft(undone.Message));
        }, async () =>
        {
            if (string.IsNullOrWhiteSpace(CommitMessageBox.Text))
                CommitMessageBox.Text = undone!.Message;
            WorkspaceTabs.SelectedItem = ChangesTab;
            await RefreshAsync(refreshWorktrees: false);
            var list = undone!.Staged ? StagedChangesList : UnstagedChangesList;
            if (ReferenceEquals(target, _repository) && list.Items.Count > 0)
                list.SelectedIndex = 0;
        });
        if (undone != null && _error == null && ReferenceEquals(_repository, target))
            SetFooter(undone.Staged ? "Commit undone · changes staged" : "Commit undone · changes unstaged");
    }

    private async void OnSquashCommits(object sender, RoutedEventArgs e)
    {
        if (!CanEditHistory() || _repository is not { } target || _git is not { } git ||
            _status is not { Branch: { } branch, Head: { } tip })
            return;
        var selected = SelectedLinearCommits();
        if (selected.Length <= 1)
            return;
        if (_revisionRead != null)
            return;
        var ids = selected.Select(commit => commit.Id).ToArray();
        using var read = new CancellationTokenSource();
        _revisionRead = read;
        _revisionActivity = "Reading commit messages…";
        UpdateHistoryControls();
        IReadOnlyList<string> messages;
        try
        {
            messages = await git.ReadMessagesAsync(target, ids, read.Token);
            if (!ReferenceEquals(target, _repository) || read.IsCancellationRequested || _status?.Head != tip)
                return;
        }
        catch (OperationCanceledException) { return; }
        catch (Exception ex) when (IsWorkflowError(ex)) { ReportError(ex); return; }
        finally
        {
            _revisionRead = null;
            _revisionActivity = null;
            UpdateHistoryControls();
        }
        OpenExpandedEditor(target, string.Join("\n\n", messages.Reverse()), $"Squash {ids.Length:N0} commits", "Squash commits", async message =>
        {
            if (!ReferenceEquals(target, _repository) || _status?.Head != tip || !CanEditHistory())
            {
                SetFooter("The checkout changed. Select the commits again to squash them.");
                return;
            }
            await RunWriteAsync("Squashing commits", "Commits squashed", async () =>
            {
                var author = await GetCommitOverrideAsync(git, target);
                await git.SquashCommitsAsync(target, branch, tip, ids, message.Trim(), author);
            });
        }, requiresText: true);
    }

    private async void OnMergeBranch(object sender, RoutedEventArgs e)
    {
        BranchPicker.IsDropDownOpen = false;
        if (!CanEditHistory() || _repository is not { } target || _git is not { } git ||
            _status is not { Branch: { } branch, Head: { } tip })
            return;
        var choices = _branches.Select(item => item.Name).Where(name => name != branch).ToArray();
        if (choices.Length == 0)
            return;
        var result = ClientDialogs.Prompt(this, "Merge branch", $"Choose a local branch to merge into {branch}.",
            "Merge", new FormField("_Source branch", Choices: choices));
        if (result == null || !choices.Contains(result[0]))
            return;
        await RunWriteAsync("Merging branch", "Branch merged", () => git.MergeBranchAsync(target, branch, tip, result[0]));
    }

    private async void OnRewriteRemote(object sender, RoutedEventArgs e)
    {
        if (_revisionRead != null || !CanEditHistory() || _repository is not { } target || _git is not { } git ||
            _status is not { Branch: { } branch, Head: { } tip, Behind: > 0 } status ||
            !GitRepository.IsSmallRemoteRewrite(status.Ahead, status.Behind))
            return;
        using var read = new CancellationTokenSource();
        _revisionRead = read;
        UpdateProgress();
        RemoteRewrite rewrite;
        try
        {
            rewrite = await git.PrepareRemoteRewriteAsync(target, branch, tip, read.Token);
            if (read.IsCancellationRequested || !ReferenceEquals(target, _repository) || !CanEditHistory())
                return;
        }
        catch (OperationCanceledException) { return; }
        catch (Exception ex) when (IsWorkflowError(ex)) { ReportError(ex); return; }
        finally
        {
            _revisionRead = null;
            UpdateProgress();
        }

        var remoteBranch = rewrite.RemoteRef["refs/heads/".Length..];
        var result = ClientDialogs.Prompt(this, "Rewrite remote branch",
            $"Replace {rewrite.Remote}/{remoteBranch} at {rewrite.ExpectedRemoteCommit[..8]} with {rewrite.LocalCommit[..8]}. Type the branch name to confirm.",
            "Rewrite", new FormField("Remote _branch name"));
        if (result == null)
            return;
        if (!string.Equals(result[0], remoteBranch, StringComparison.Ordinal))
        {
            SetFooter("The remote branch name did not match.");
            return;
        }
        var authentication = GetRemoteAuthentication(target.CommonDirectory, rewrite.Remote);
        await RunWriteAsync("Rewriting remote branch", "Remote branch rewritten",
            () => git.RewriteRemoteAsync(target, rewrite, authentication));
    }
}
