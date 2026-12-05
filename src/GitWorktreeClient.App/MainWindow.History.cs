using System.Collections.ObjectModel;
using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Threading;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public partial class MainWindow
{
    private readonly DispatcherTimer CommitFilterTimer = new(DispatcherPriority.Background)
        { Interval = TimeSpan.FromMilliseconds(160) };
    private readonly DispatcherTimer HistorySearchTimer = new(DispatcherPriority.Background)
        { Interval = TimeSpan.FromMilliseconds(270) };
    private sealed record ParentChoice(string Caption, string? Id);

    private PagedStream<Commit>? _history;
    private string? _historyTip;
    private string _historyQuery = "";
    private StreamPage<Commit>? _historyPage;
    private CancellationTokenSource? _historyStart;
    private CancellationTokenSource? _filesRead;
    private bool _historyPaging;
    private bool _historyReadCanceled;
    private string? _selectedCommitId;
    private RepositoryLocation? _openingPreview;
    private IReadOnlyList<CommitFile> _unfiltered = [];

    private async void OnTabSelected(object sender, SelectionChangedEventArgs e)
    {
        if (!_loaded || _updating || e.Source != WorkspaceTabs)
            return;

        _openingPreview = null;
        UpdateProgress();
        if (WorkspaceTabs.SelectedItem == HistoryTab)
        {
            ResetPatch(ChangesPatchHost, "Select a changed file");
            var previous = CommitList.SelectedItem as Commit;
            await EnsureHistoryAsync();
            if (WorkspaceTabs.SelectedItem != HistoryTab || previous == null || !ReferenceEquals(CommitList.SelectedItem, previous))
                return;
            if (CommitFiles.SelectedItem is CommitFile)
                await RefreshCommitDiffAsync();
            else if (CommitFiles.ItemsSource == null && _filesRead == null)
                await RefreshCommitFilesAsync(openFirst: true);
        }
        else
        {
            if (_historyPaging || _historyStart != null && _historyPage == null)
                ResetHistory();
            Cancel(_filesRead);
            if (HistoryPatchHost.Content is not PatchView view || !view.RetainCompletedCommitPreview())
                ResetPatch(HistoryPatchHost, "Select a file from this commit");
            await RefreshChangeDiffAsync();
        }
    }

    private async void OnChangeSelected(object sender, SelectionChangedEventArgs e)
    {
        if (!_loaded || _updating || sender is not ListBox list)
            return;
        _openingPreview = null;
        if (list.SelectedItems.Count > 0)
        {
            var other = list == StagedChangesList ? UnstagedChangesList : StagedChangesList;
            WithUpdate(other.UnselectAll);
        }
        UpdateSelectionActions();
        await RefreshChangeDiffAsync(e.AddedItems.Count == 0 ? null : e.AddedItems[^1] as Change);
    }

    private void OnSelectAllUnstaged(object sender, RoutedEventArgs e) => UnstagedChangesList.SelectAll();
    private void OnClearUnstaged(object sender, RoutedEventArgs e) => UnstagedChangesList.UnselectAll();
    private void OnInvertUnstaged(object sender, RoutedEventArgs e) => UnstagedChangesList.InvertSelection();

    private void UpdateSelectionActions()
    {
        var available = UnstagedChangesList.Items.Count;
        var selected = UnstagedChangesList.SelectedItems.Count;
        SelectAllUnstagedButton.IsEnabled = selected < available;
        ClearUnstagedButton.IsEnabled = selected > 0;
        InvertUnstagedButton.IsEnabled = available > 0;
    }

    private void OnChangeContextRequested(object sender, MouseButtonEventArgs e)
    {
        if (sender is not ListBoxItem item || item.IsSelected || ItemsControl.ItemsControlFromItemContainer(item) is not ListBox list)
            return;
        list.SelectedItem = item.DataContext;
        item.Focus();
    }

    private void OnChangeContextOpened(object sender, RoutedEventArgs e)
    {
        var staged = ReferenceEquals(sender, StagedChangesList.ContextMenu);
        var list = staged ? StagedChangesList : UnstagedChangesList;
        var command = staged ? UnstageSelectedItem : StageSelectedItem;
        var action = staged ? "_Unstage" : "_Stage";
        var count = list.SelectedItems.Count;
        command.Header = count switch
        {
            0 => $"{action} selected files",
            1 => $"{action} 1 file",
            _ => $"{action} {count:N0} files"
        };
        command.IsEnabled = count > 0 && !_writing && _openRead == null;
    }

    private void ApplyChanges(IReadOnlyList<Change> changes)
    {
        var index = changes.Where(change => change.IsStaged && !change.IsUnmerged).ToArray();
        var working = changes.Where(change => change.IsUnstaged).ToArray();
        var indexChanged = StagedChangesList.ItemsSource is not IReadOnlyList<Change> previousIndex || !previousIndex.SequenceEqual(index);
        var worktreeChanged = UnstagedChangesList.ItemsSource is not IReadOnlyList<Change> previousWorking || !previousWorking.SequenceEqual(working);
        if (!indexChanged && !worktreeChanged)
            return;

        var staged = StagedChangesList.SelectedItems.Count > 0;
        var selectedList = staged ? StagedChangesList : UnstagedChangesList;
        var selectionNeedsRestore = staged ? indexChanged : worktreeChanged;
        var paths = selectionNeedsRestore
            ? selectedList.SelectedItems.Cast<Change>().Select(change => change.Path).ToHashSet(StringComparer.Ordinal)
            : null;
        if (indexChanged)
            StagedChangesList.UpdateRows(index);
        if (worktreeChanged)
            UnstagedChangesList.UpdateRows(working);
        StagedHeading.Text = $"Staged ({index.Length:N0})";
        UnstagedHeading.Text = $"Unstaged ({working.Length:N0})";
        ShowStagingPane(index.Length != 0);
        if (paths is not { Count: > 0 })
            return;

        var selection = selectedList.Items.Cast<Change>().Where(change => paths.Contains(change.Path)).ToArray();
        if (selection.Length == 0)
        {
            selectedList = staged ? UnstagedChangesList : StagedChangesList;
            selection = selectedList.Items.Cast<Change>().Where(change => paths.Contains(change.Path)).ToArray();
        }
        selectedList.ReplaceSelection(selection);
    }

    private DiffRequest? SelectedChangeDiff(Change? focused = null)
    {
        var staged = StagedChangesList.SelectedItem is Change;
        var selected = staged ? StagedChangesList : UnstagedChangesList;
        var file = focused ?? selected.SelectedItem as Change;
        if (_repository?.WorktreePath is not { } directory || file == null)
            return null;

        var mode = staged ? DiffKind.Index : file.IsUntracked ? DiffKind.Untracked : DiffKind.Worktree;
        return new DiffRequest(directory, file.Path, file.OldPath, mode);
    }

    private async Task RefreshChangeDiffAsync(Change? focused = null)
    {
        if (_git is { } git && _repository is { } checkout && SelectedChangeDiff(focused) is { } request)
        {
            var view = GetPatch(ChangesPatchHost);
            await view.LoadCheckoutAsync(git, checkout, request);
            var list = StagedChangesList.SelectedItem is Change ? StagedChangesList : UnstagedChangesList;
            var next = list.SelectedIndex + 1;
            if (ReferenceEquals(_repository, checkout) && request == SelectedChangeDiff() && WorkspaceTabs.SelectedItem == ChangesTab &&
                list.SelectedItems.Count == 1 && next < list.Items.Count && list.Items[next] is Change file &&
                SelectedChangeDiff(file) is { } following)
                view.WarmSmallPreview(git, checkout, following);
        }
        else
            ResetPatch(ChangesPatchHost, "Select a changed file");
    }

    private void OnHistorySearchChanged(object sender, TextChangedEventArgs e)
    {
        if (!_loaded || _updating)
            return;
        _openingPreview = null;
        HistorySearchTimer.Stop();
        HistorySearchTimer.Start();
    }

    private async void OnHistorySearchKeyDown(object sender, KeyEventArgs e)
    {
        if (e.Key == Key.Enter)
        {
            HistorySearchTimer.Stop();
            e.Handled = true;
            await ApplyHistorySearchAsync();
        }
        else if (e.Key == Key.Escape && HistorySearch.Text.Length != 0)
        {
            HistorySearch.Clear();
            e.Handled = true;
        }
    }

    private async Task ApplyHistorySearchAsync()
    {
        var query = HistorySearch.Text.Trim();
        if (query == _historyQuery && _history is not null && !_historyReadCanceled)
            return;
        _historyReadCanceled = false;
        _historyQuery = query;
        ResetHistory();
        if (WorkspaceTabs.SelectedItem == HistoryTab)
            await EnsureHistoryAsync();
    }

    private async Task EnsureHistoryAsync()
    {
        if (_historyReadCanceled || _repository is not { } target || _git is not { } git || _historyStart != null || _history != null)
            return;

        var read = new CancellationTokenSource();
        _historyStart = read;
        HistorySummary.Text = "Opening history…";
        UpdateProgress();
        try
        {
            var tip = _status?.Head ?? await git.ResolveTipAsync(target, read.Token);
            if (read.IsCancellationRequested || !ReferenceEquals(_repository, target))
                return;
            if (tip == null)
            {
                HistorySummary.Text = "This checkout has no commits";
                return;
            }

            _historyTip = tip;
            var stream = git.OpenHistory(target, tip, search: _historyQuery);
            _history = stream;
            await ReadHistoryPageAsync(stream, 0, selectFirst: _historyQuery.Length == 0);
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (!read.IsCancellationRequested)
                ReportError(ex);
        }
        finally
        {
            if (ReferenceEquals(_historyStart, read))
                _historyStart = null;
            read.Dispose();
            UpdateHistoryControls();
        }
    }

    private async void OnPreviousHistory(object sender, RoutedEventArgs e)
    {
        if (_history is { } stream && _historyPage is { Number: > 0 } page)
            await ReadHistoryPageAsync(stream, page.Number - 1);
    }

    private async void OnNextHistory(object sender, RoutedEventArgs e)
    {
        if (_history is { } stream && _historyPage is { HasNext: true } page)
            await ReadHistoryPageAsync(stream, page.Number + 1);
    }

    private async Task ReadHistoryPageAsync(PagedStream<Commit> stream, int number, bool selectFirst = false)
    {
        if (_historyPaging)
            return;
        _historyPaging = true;
        UpdateHistoryControls();
        HistorySummary.Text = _historyQuery.Length == 0 ? "Reading commits…" : "Searching…";
        ObservableCollection<Commit>? preview = null;
        Action<IReadOnlyList<Commit>>? publish = null;
        var initialPage = selectFirst;
        var queuedInitialRow = 0;
        if (selectFirst || _historyQuery.Length != 0)
        {
            preview = [];
            var rows = preview;
            ClearCommitSelection();
            WithUpdate(() => CommitList.ItemsSource = rows);
            publish = items =>
            {
                if (initialPage && Interlocked.Exchange(ref queuedInitialRow, 1) != 0)
                    return;

                _ = Dispatcher.InvokeAsync(() =>
                {
                    if (!ReferenceEquals(stream, _history) || !ReferenceEquals(CommitList.ItemsSource, rows) || !_historyPaging)
                        return;
                    AppendCommitResults(rows, items);
                    SelectFirstCommit();
                    if (!initialPage)
                        HistorySummary.Text = $"{rows.Count:N0} matches on this page · searching…";
                }, DispatcherPriority.DataBind);
            };
        }
        try
        {
            var page = await stream.ReadPageAsync(number, publish);
            if (!ReferenceEquals(stream, _history))
                return;
            _historyPage = page;
            if (initialPage)
            {
                var previous = CommitList.SelectedItem;
                WithUpdate(() =>
                {
                    CommitList.ItemsSource = page.Items;
                    if (previous != null)
                        CommitList.SelectedItem = previous;
                });
                SelectFirstCommit();
            }
            else if (preview != null)
            {
                AppendCommitResults(preview, page.Items);
            }
            else
            {
                WithUpdate(() => CommitList.ItemsSource = page.Items);
                ClearCommitSelection();
            }
            UpdateHistorySummary();
        }
        catch (OperationCanceledException) { }
        catch (ObjectDisposedException) { }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (ReferenceEquals(stream, _history))
            {
                ReportError(ex);
                UpdateHistorySummary();
            }
        }
        finally
        {
            if (ReferenceEquals(stream, _history))
            {
                _historyPaging = false;
                UpdateHistoryControls();
            }
        }

        void SelectFirstCommit()
        {
            if (!selectFirst || CommitList.Items.Count == 0 || WorkspaceTabs.SelectedItem != HistoryTab ||
                !string.IsNullOrWhiteSpace(HistorySearch.Text))
                return;

            selectFirst = false;
            if (CommitList.SelectedItem == null)
                CommitList.SelectedIndex = 0;
        }
    }

    private static void AppendCommitResults(ObservableCollection<Commit> rows, IReadOnlyList<Commit> results)
    {
        for (var index = rows.Count; index < results.Count; index++)
            rows.Add(results[index]);
    }

    private void UpdateHistorySummary()
    {
        if (_historyPage is not { } page)
            return;
        var first = page.Number * 200L + 1;
        var last = first + page.Items.Count - 1;
        if (_historyQuery.Length != 0)
        {
            HistorySummary.Text = page.Items.Count == 0 ? "No matching commits" : $"Matches {first:N0}–{last:N0}";
            return;
        }
        HistorySummary.Text = page.Items.Count == 0 ? "No commits" : $"Commits {first:N0}–{last:N0}";
        HistorySummary.ToolTip = _historyTip;
    }

    private void UpdateHistoryControls()
    {
        PreviousHistory.IsEnabled = !_historyPaging && _historyPage is { Number: > 0 };
        NextHistory.IsEnabled = !_historyPaging && _historyPage is { HasNext: true };
        UpdateHistoryActions();
        ShowHistoryFiles(CommitList.SelectedItem is Commit);
        ParentPicker.IsEnabled = CommitList.SelectedItem is Commit { Parents.Count: > 1 };
        ParentPicker.Visibility = ParentPicker.IsEnabled ? Visibility.Visible : Visibility.Collapsed;
        CommitFileFilter.IsEnabled = _unfiltered.Count > 0;
        UpdateProgress();
    }

    private void ResetHistory()
    {
        Cancel(_historyStart);
        _historyStart = null;

        var stream = _history;
        _history = null;
        if (stream != null)
            _ = stream.DisposeAsync().AsTask();

        _historyPage = null;
        _historyTip = null;
        _historyPaging = false;
        WithUpdate(() => CommitList.ItemsSource = null);
        HistorySummary.Text = _historyReadCanceled ? "Search cancelled · edit the query or refresh to retry" : "Commits at the selected checkout";
        ClearCommitSelection();
        UpdateHistoryControls();
    }

    private void ClearCommitSelection()
    {
        Cancel(_filesRead);
        _selectedCommitId = null;
        _unfiltered = [];
        WithUpdate(() =>
        {
            CommitList.SelectedItem = null;
            CommitFiles.ItemsSource = null;
            CommitFileFilter.Clear();
            ParentPicker.ItemsSource = null;
        });
        CommitDetails.Text = "Select a commit";
        CommitFilesLabel.Text = "";
        ResetPatch(HistoryPatchHost, "Select a file from this commit");
        UpdateHistoryControls();
    }

    private async void OnCommitSelected(object sender, SelectionChangedEventArgs e)
    {
        if (_updating || !_loaded)
            return;
        _openingPreview = null;
        if (CommitList.SelectedItem is not Commit commit)
        {
            ClearCommitSelection();
            return;
        }

        if (_selectedCommitId == commit.Id)
        {
            UpdateHistoryControls();
            return;
        }
        await ShowCommitAsync(commit);
    }

    private async Task ShowCommitAsync(Commit commit)
    {
        _selectedCommitId = commit.Id;
        var parents = commit.Parents.Count == 0
            ? new[] { new ParentChoice("Root commit", null) }
            : commit.Parents.Select((parent, index) => new ParentChoice($"Parent {index + 1}  {parent[..8]}", parent)).ToArray();
        WithUpdate(() =>
        {
            ParentPicker.ItemsSource = parents;
            ParentPicker.SelectedIndex = 0;
            CommitFileFilter.Clear();
        });
        CommitDetails.Text = commit.Subject.Length > 0 ? $"{commit.ShortId} · {commit.Subject}" : commit.ShortId;
        CommitDetails.ToolTip = commit.Id;
        UpdateHistoryControls();
        await RefreshCommitFilesAsync(openFirst: true);
    }

    private async void OnParentSelected(object sender, SelectionChangedEventArgs e)
    {
        if (_loaded && !_updating)
        {
            _openingPreview = null;
            await RefreshCommitFilesAsync(openFirst: true);
        }
    }

    private async Task RefreshCommitFilesAsync(bool openFirst = false)
    {
        if (_repository is not { } target || _git is not { } git ||
            CommitList.SelectedItem is not Commit commit || ParentPicker.SelectedItem is not ParentChoice parent)
            return;
        Cancel(_filesRead);
        var read = new CancellationTokenSource();
        _filesRead = read;
        var startingFilter = CommitFileFilter.Text;
        UpdateProgress();
        _unfiltered = [];
        WithUpdate(() => CommitFiles.ItemsSource = null);
        CommitFilesLabel.Text = "Reading changed files…";
        ResetPatch(HistoryPatchHost, "Select a file from this commit");
        try
        {
            var files = await git.ListCommitFilesAsync(target, commit, parent.Id, read.Token);
            if (!read.IsCancellationRequested && ReferenceEquals(_filesRead, read) && ReferenceEquals(_repository, target))
            {
                _unfiltered = files;
                ShowFilteredFiles();
                if (openFirst && WorkspaceTabs.SelectedItem == HistoryTab && CommitList.SelectedItem is Commit selected &&
                    selected.Id == commit.Id && CommitFileFilter.Text == startingFilter && CommitFiles.SelectedItem == null &&
                    CommitFiles.Items.Count > 0)
                    CommitFiles.SelectedIndex = 0;
            }
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            if (!read.IsCancellationRequested)
            {
                CommitFilesLabel.Text = "Unable to load changed files";
                ReportError(ex);
            }
        }
        finally
        {
            if (ReferenceEquals(_filesRead, read))
                _filesRead = null;
            read.Dispose();
            UpdateHistoryControls();
        }
    }

    private void OnFilterCommitFiles(object sender, TextChangedEventArgs e)
    {
        if (_updating || !_loaded)
            return;
        _openingPreview = null;
        CommitFilterTimer.Stop();
        CommitFilterTimer.Start();
    }

    private void ShowFilteredFiles()
    {
        var query = CommitFileFilter.Text.Trim();
        var selected = CommitFiles.SelectedItem as CommitFile;
        var files = query.Length == 0 ? _unfiltered : _unfiltered.Where(file =>
            file.Path.Contains(query, StringComparison.OrdinalIgnoreCase) ||
            file.OldPath?.Contains(query, StringComparison.OrdinalIgnoreCase) == true).ToArray();

        WithUpdate(() =>
        {
            CommitFiles.ItemsSource = files;
            CommitFiles.SelectedItem = selected != null && files.Contains(selected) ? selected : null;
        });
        if (selected != null && CommitFiles.SelectedItem == null)
            ResetPatch(HistoryPatchHost, "Select a file from this commit");
        CommitFilesLabel.Text = query.Length == 0 ? $"{files.Count:N0} changed files" : $"{files.Count:N0} of {_unfiltered.Count:N0} changed files";
        UpdateHistoryControls();
    }

    private async void OnCommitFileSelected(object sender, SelectionChangedEventArgs e)
    {
        if (_loaded && !_updating)
        {
            _openingPreview = null;
            await RefreshCommitDiffAsync();
        }
    }

    private async Task RefreshCommitDiffAsync()
    {
        if (_repository is not { } target || _git is not { } git || CommitList.SelectedItem is not Commit commit ||
            ParentPicker.SelectedItem is not ParentChoice parent || CommitFiles.SelectedItem is not CommitFile file)
            return;
        var view = GetPatch(HistoryPatchHost);
        var request = new DiffRequest(target.CommandDirectory, file.Path, file.OldPath, DiffKind.Commit, commit.Id, parent.Id);
        if (view.HasCompletedCommitPreview(git, request))
            return;
        await view.LoadCheckoutAsync(git, target, request);
        var next = CommitFiles.SelectedIndex + 1;
        if (ReferenceEquals(_repository, target) && WorkspaceTabs.SelectedItem == HistoryTab &&
            ReferenceEquals(CommitList.SelectedItem, commit) && ReferenceEquals(ParentPicker.SelectedItem, parent) &&
            ReferenceEquals(CommitFiles.SelectedItem, file) && next < CommitFiles.Items.Count && CommitFiles.Items[next] is CommitFile following)
            view.WarmSmallPreview(git, target, new DiffRequest(target.CommandDirectory, following.Path,
                following.OldPath, DiffKind.Commit, commit.Id, parent.Id));
    }

    private bool OpenInitialComparison(RepositoryLocation target, RepositoryStatus status)
    {
        if (!ReferenceEquals(_openingPreview, target))
            return false;

        var files = UnstagedChangesList.Items.Count > 0 ? UnstagedChangesList : StagedChangesList;
        if (target.WorktreePath != null && files.Items.Count > 0)
        {
            _openingPreview = null;
            WithUpdate(() =>
            {
                WorkspaceTabs.SelectedItem = ChangesTab;
                files.SelectedIndex = 0;
            });
            return false;
        }

        if (status.Head == null)
        {
            _openingPreview = null;
            return false;
        }

        HistorySearchTimer.Stop();
        WithUpdate(() =>
        {
            HistorySearch.Clear();
            WorkspaceTabs.SelectedItem = HistoryTab;
        });
        if (_historyQuery.Length != 0)
        {
            _historyQuery = "";
            ResetHistory();
        }
        _openingPreview = null;
        _ = EnsureHistoryAsync();
        return true;
    }

    private async void OnCopyCommit(object sender, RoutedEventArgs e)
    {
        var commits = CommitList.SelectedItems.Cast<Commit>().ToArray();
        if (commits.Length > 0)
            await CopyTextAsync(string.Join(Environment.NewLine, commits.Select(commit => commit.Id)));
    }

    private async void OnCopyCommitMessage(object sender, RoutedEventArgs e)
    {
        var ids = CommitList.SelectedItems.Cast<Commit>().Select(commit => commit.Id).ToArray();
        if (ids.Length == 0 || _revisionRead != null || _repository is not { } target || _git is not { } git)
            return;

        using var read = new CancellationTokenSource();
        _revisionRead = read;
        _revisionActivity = "Reading commit messages…";
        UpdateHistoryControls();
        try
        {
            var messages = await git.ReadMessagesAsync(target, ids, read.Token);
            if (read.IsCancellationRequested || !ReferenceEquals(_repository, target))
                return;
            if (messages.All(message => message.Length == 0))
                SetFooter("The selected commits have no message.");
            else
                await CopyTextAsync(string.Join("\n\n", messages));
        }
        catch (OperationCanceledException) { }
        catch (Exception ex) when (IsWorkflowError(ex)) { ReportError(ex); }
        finally
        {
            _revisionRead = null;
            _revisionActivity = null;
            UpdateHistoryControls();
        }
    }

    private async Task CopyTextAsync(string text)
    {
        var completion = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var thread = new Thread(() =>
        {
            try
            {
                Clipboard.SetText(text);
                completion.SetResult();
            }
            catch (Exception ex) { completion.SetException(ex); }
        }) { IsBackground = true };
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        try { await completion.Task; }
        catch (Exception ex) when (IsWorkflowError(ex) || ex is ExternalException) { ReportError(ex); }
    }

    private static PatchView GetPatch(ContentControl host)
    {
        if (host.Content is PatchView existing)
            return existing;

        var view = new PatchView();
        host.Content = view;
        return view;
    }

    private static void ResetPatch(ContentControl host, string label)
    {
        if (host.Content is PatchView view)
            view.Reset(label);
        else if (host.Content is TextBlock placeholder)
            placeholder.Text = label;
    }
}
