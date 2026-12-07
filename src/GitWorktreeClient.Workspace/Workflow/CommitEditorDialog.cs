using System.ComponentModel;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// The expanded commit editor over the window: Write edits the same draft as the composer (no separate Apply, so
/// nothing is lost on Close or Esc); Preview renders the Markdown read-only, parsed off the UI thread. The primary
/// button commits ("Commit 3 files") and follows the composer's enable rule; Close keeps the text.
/// If the checkout changes while it is open, the text keeps going to the checkout it was opened for.
/// </summary>
public sealed class CommitEditorDialog : DialogViewModel
{
    private readonly ComposerViewModel _composer;
    private readonly string? _key;
    private readonly LatestRequest _render = new();
    private string _detachedText;
    private bool _isPreview;
    private IReadOnlyList<MarkdownBlock> _preview = [];
    private bool _isRendering;

    public CommitEditorDialog(ComposerViewModel composer) : base("Commit message")
    {
        _composer = composer;
        _key = composer.DraftKey;
        _detachedText = composer.Message;
        Width = 720;
        CancelText = "Close";
        PrimaryText = composer.CommitFilesText;
        composer.PropertyChanged += OnComposerChanged;
        composer.CommitStateChanged += OnCommitStateChanged;
    }

    /// <summary>Still editing the open checkout's draft (the composer shows the same text).</summary>
    private bool IsAttached => _key != null && _composer.DraftKey != null && PathKeys.Same(_key, _composer.DraftKey);

    public string Text
    {
        get => IsAttached ? _composer.Message : _detachedText;
        set
        {
            value ??= "";
            if (IsAttached)
                _composer.Message = value;
            else if (_detachedText != value)
            {
                _detachedText = value;
                if (_key != null)
                    _composer.StoreDraft(_key, value, onlyIfEmpty: false);
                Raise();
            }
            if (_isPreview)
                Render();
        }
    }

    public bool IsPreview
    {
        get => _isPreview;
        set
        {
            if (!Set(ref _isPreview, value))
                return;
            Raise(nameof(IsWrite));
            if (value)
                Render();
        }
    }

    public bool IsWrite { get => !_isPreview; set => IsPreview = !value; }

    /// <summary>The rendered preview (read-only; the source text is never rewritten).</summary>
    public IReadOnlyList<MarkdownBlock> Preview { get => _preview; private set => Set(ref _preview, value); }

    public bool IsRendering { get => _isRendering; private set => Set(ref _isRendering, value); }

    public bool IsPreviewEmpty => _preview.Count == 0 && !_isRendering;

    /// <summary>"Summary 46 / 72 · 1 file staged".</summary>
    public string Hint => $"{_composer.SummaryHint} · {_composer.StagedHint}";

    public bool IsSummaryLong => _composer.IsSummaryLong;

    /// <summary>Why Commit is disabled, shown in the footer (null when it can commit).</summary>
    public string? BlockedReason => IsAttached ? _composer.CommitBlockedReason : "The open checkout changed; this text was kept as its draft";

    public override bool CanAccept => base.CanAccept && IsAttached && _composer.CanCommit;

    private void Render()
    {
        var text = Text;
        var ticket = _render.Begin();
        IsRendering = true;
        Raise(nameof(IsPreviewEmpty));
        _ = Task.Run(() =>
        {
            try
            {
                var blocks = CommitMarkdown.Parse(text, ticket.Token);
                Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    Preview = blocks;
                    IsRendering = false;
                    Raise(nameof(IsPreviewEmpty));
                });
            }
            catch (OperationCanceledException) { }
        }, ticket.Token);
    }

    private void Post(Action action) => _composer.Post(action);

    private void OnComposerChanged(object? sender, PropertyChangedEventArgs e)
    {
        switch (e.PropertyName)
        {
            case nameof(ComposerViewModel.Message):
                Raise(nameof(Text));
                Raise(nameof(Hint));
                Raise(nameof(IsSummaryLong));
                break;
            case nameof(ComposerViewModel.DraftKey):
                Raise(nameof(Text));
                break;
        }
    }

    private void OnCommitStateChanged()
    {
        PrimaryText = _composer.CommitFilesText;
        Raise(nameof(Hint));
        Raise(nameof(BlockedReason));
        RaiseCanAccept();
    }

    protected override void OnClosed(bool accepted)
    {
        _render.Cancel();
        _composer.PropertyChanged -= OnComposerChanged;
        _composer.CommitStateChanged -= OnCommitStateChanged;
    }
}
