using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Header;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Shell;

/// <summary>Reads the card's commits for a session (<see cref="SyncCardReads.ReadAsync"/>; tests pass their own).</summary>
public delegate Task<SyncCardData> SyncCardReader(WorkspaceSession session, SyncCardNeeds needs, int generation, CancellationToken token);

/// <summary>
/// The commits card of the sync button's primary segment: when it opens and closes, and what it shows.
/// <list type="bullet">
/// <item>It opens when the pointer has rested on the primary segment for <see cref="HoverDelay"/>, or keyboard focus has
/// been on it for <see cref="FocusDelay"/>. It stays open while the pointer is over the segment or the card, or keyboard
/// focus is on the segment, and closes <see cref="CloseDelay"/> after none of these holds.</item>
/// <item><see cref="Dismiss"/> closes it at once (Escape, a click anywhere, the window losing activation, a click on the
/// segment, which still runs the verb); it does not reopen until the pointer has left the segment or focus has left it.
/// The menu and the card are never open together (<see cref="MenuOpened"/>).</item>
/// <item>What it shows comes from <see cref="SyncCardRules"/>. Opening reads the commits off the UI thread through
/// <see cref="SyncCardReads"/> (cached by HEAD and upstream); the latest read wins; after <see cref="ReadingDelay"/>
/// without them the card says "Reading commits…", and a failed read is one muted line. While it is open a status
/// refresh (<see cref="Update"/>) checks the cache again; while it is closed nothing is read.</item>
/// </list>
/// The view forwards pointer, focus and dismiss events and binds <see cref="IsOpen"/> and <see cref="Content"/>. UI thread.
/// </summary>
public sealed class SyncCardViewModel : ObservableObject
{
    public static readonly TimeSpan HoverDelay = TimeSpan.FromMilliseconds(350);
    public static readonly TimeSpan FocusDelay = TimeSpan.FromMilliseconds(600);
    public static readonly TimeSpan CloseDelay = TimeSpan.FromMilliseconds(150);
    public static readonly TimeSpan ReadingDelay = TimeSpan.FromMilliseconds(150);

    /// <summary>
    /// The pointer that arrives on the segment this soon after the menu closed was handed back by the menu (where the
    /// menu's overlay held it), not a visit: the card opens only after it leaves and comes back. Focus the menu hands
    /// back is not reported as keyboard focus at all (the view knows when it does that).
    /// </summary>
    private static readonly TimeSpan MenuReturn = TimeSpan.FromMilliseconds(250);

    private readonly IUiDispatcher _ui;
    private readonly TimeProvider _time;
    private readonly Func<int> _generation;
    private readonly SyncCardReader _read;
    private readonly LatestRequest _request = new();
    private readonly Delay _hoverOpen;
    private readonly Delay _focusOpen;
    private readonly Delay _close;
    private readonly Delay _readingNote;

    private WorkspaceSession? _session;
    private SyncState _state = SyncState.Hidden;
    private SyncCardData? _data;
    private bool _dataCurrent;
    private bool _isOpen;
    private bool _overButton;
    private bool _overCard;
    private bool _focusOnButton;
    private bool _hoverSuppressed;
    private bool _focusSuppressed;
    private bool _menuOpen;
    private long? _pointerReturn;
    private bool _reading;
    private bool _showReading;
    private bool _failed;
    private SyncCardContent _content = SyncCardContent.Empty;

    public SyncCardViewModel(IUiDispatcher ui, TimeProvider time, Func<int> generation, SyncCardReader? read = null)
    {
        _ui = ui;
        _time = time;
        _generation = generation;
        Reads = new SyncCardReads();
        _read = read ?? Reads.ReadAsync;
        _hoverOpen = new Delay(this);
        _focusOpen = new Delay(this);
        _close = new Delay(this);
        _readingNote = new Delay(this);
    }

    /// <summary>The Git reads and their cache (the default reader).</summary>
    public SyncCardReads Reads { get; }

    public bool IsOpen
    {
        get => _isOpen;
        private set
        {
            if (Set(ref _isOpen, value))
                Opened?.Invoke(value);
        }
    }

    /// <summary>Raised on the UI thread when the card opens (true) or closes (false); the view closes the menu and watches the window.</summary>
    public event Action<bool>? Opened;

    public SyncCardContent Content { get => _content; private set => Set(ref _content, value); }

    /// <summary>A read is running for the open card.</summary>
    public bool IsReading => _reading;

    private bool CanShow => _state.Card != SyncCardKind.Hidden && _session != null && !_menuOpen;

    // ------------------------------------------------------------------ input from the view

    public void PointerEnteredButton()
    {
        _overButton = true;
        _close.Cancel();
        // Where the menu took the pointer (an overlay), it comes back to the segment when the menu closes: not a visit.
        if (MenuHandsBack(ref _pointerReturn))
            _hoverSuppressed = true;
        if (!_isOpen && !_hoverSuppressed && CanShow)
            _hoverOpen.Start(HoverDelay, Show);
    }

    public void PointerExitedButton()
    {
        _overButton = false;
        _hoverSuppressed = false;
        _hoverOpen.Cancel();
        CloseLater();
    }

    public void PointerEnteredCard()
    {
        _overCard = true;
        _close.Cancel();
    }

    public void PointerExitedCard()
    {
        _overCard = false;
        CloseLater();
    }

    /// <summary>Keyboard focus (not a click, and not focus the closing menu handed back) arrived on the primary segment.</summary>
    public void KeyboardFocusEntered()
    {
        _focusOnButton = true;
        _close.Cancel();
        if (!_isOpen && !_focusSuppressed && CanShow)
            _focusOpen.Start(FocusDelay, Show);
    }

    public void KeyboardFocusLeft()
    {
        _focusOnButton = false;
        _focusSuppressed = false;
        _focusOpen.Cancel();
        CloseLater();
    }

    /// <summary>
    /// Closes the card now: Escape, a click anywhere (including the segment itself, whose click still runs the verb),
    /// or the window losing activation. It reopens only after the pointer or focus has left the segment and come back.
    /// </summary>
    public void Dismiss()
    {
        _hoverSuppressed = _overButton;
        _focusSuppressed = _focusOnButton;
        _hoverOpen.Cancel();
        _focusOpen.Cancel();
        Close();
    }

    /// <summary>The sync menu opened: the card closes and stays closed while the menu is open.</summary>
    public void MenuOpened()
    {
        _menuOpen = true;
        _hoverOpen.Cancel();
        _focusOpen.Cancel();
        Close();
    }

    /// <summary>The pointer's first arrival within <see cref="MenuReturn"/> after the menu closed (used up either way).</summary>
    private bool MenuHandsBack(ref long? closedAt)
    {
        var handsBack = closedAt is { } closed && _time.GetElapsedTime(closed) < MenuReturn;
        closedAt = null;
        return handsBack;
    }

    public void MenuClosed()
    {
        _menuOpen = false;
        _pointerReturn = _time.GetTimestamp();
        _hoverSuppressed = _overButton;
    }

    /// <summary>
    /// The session (a status refresh replaces it) or the sync state changed. An open card shows the new status at once
    /// and checks its commits again (the cache answers when HEAD and the upstream did not move); a closed card reads nothing.
    /// </summary>
    public void Update(WorkspaceSession? session, SyncState state)
    {
        if (session == null || _session == null || !PathKeys.Same(session.Location.GitDirectory, _session.Location.GitDirectory))
        {
            _data = null;
            _failed = false;
        }
        _session = session;
        _state = state;
        if (!CanShow)
        {
            _hoverOpen.Cancel();
            _focusOpen.Cancel();
            Close();
            return;
        }
        if (_isOpen)
            Load();
    }

    // ------------------------------------------------------------------ open, close, read

    private void Show()
    {
        _hoverOpen.Cancel();
        _focusOpen.Cancel();
        if (_isOpen || !CanShow)
            return;
        Load();
        IsOpen = true;
    }

    /// <summary>Closes after <see cref="CloseDelay"/> unless the pointer or keyboard focus keeps the card open meanwhile.</summary>
    private void CloseLater()
    {
        if (!_isOpen || KeptOpen)
            return;
        _close.Start(CloseDelay, () =>
        {
            if (!KeptOpen)
                Close();
        });
    }

    private bool KeptOpen => _overButton || _overCard || _focusOnButton;

    private void Close()
    {
        _close.Cancel();
        _readingNote.Cancel();
        _request.Cancel();
        _reading = false;
        _showReading = false;
        _overCard = false;
        IsOpen = false;
    }

    private void Load()
    {
        var session = _session!;
        var needs = SyncCardRules.NeedsOf(_state.Card);
        if (needs == SyncCardNeeds.None)
        {
            _request.Cancel();
            _reading = _showReading = false;
            _readingNote.Cancel();
            Rebuild();
            return;
        }
        var ticket = _request.Begin();
        _reading = true;
        _dataCurrent = false;
        if (!_showReading)
            _readingNote.Start(ReadingDelay, () =>
            {
                if (!_reading)
                    return;
                _showReading = true;
                Rebuild();
            });
        Rebuild();
        var generation = _generation();
        _ = Task.Run(async () =>
        {
            try
            {
                var data = await _read(session, needs, generation, ticket.Token).ConfigureAwait(false);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent || !SameCheckout(session))
                        return;
                    _data = data;
                    _dataCurrent = true;
                    _failed = false;
                    Finished();
                });
            }
            catch (OperationCanceledException)
            {
            }
            catch (Exception ex) when (ex is not OutOfMemoryException)
            {
                // Never an exception from a hover: one muted line says the commits could not be read.
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent || !SameCheckout(session))
                        return;
                    _failed = true;
                    Finished();
                });
            }
        }, ticket.Token);
    }

    private void Finished()
    {
        _reading = false;
        _showReading = false;
        _readingNote.Cancel();
        Rebuild();
    }

    private bool SameCheckout(WorkspaceSession session) =>
        _session != null && PathKeys.Same(_session.Location.GitDirectory, session.Location.GitDirectory);

    private void Rebuild()
    {
        // The headers always follow the status. Commits from an earlier read show while a new read checks them only if
        // they still fit the status (same HEAD, same counts), so a reopened card over an unchanged branch is complete at
        // once and a changed one never shows stale rows; the read's own answer always shows.
        var needs = SyncCardRules.NeedsOf(_state.Card);
        var status = _session?.Status;
        var data = _data != null && _data.Covers(needs) && (_dataCurrent || status != null && Fits(_data, needs, status)) ? _data : null;
        Content = SyncCardRules.Build(_state, status, _state.IsWorktree, data, _showReading, _failed && !_reading,
            _time.GetUtcNow());
        Raise(nameof(IsReading));
    }

    private static bool Fits(SyncCardData data, SyncCardNeeds needs, RepositoryStatus status) =>
        data.Tips?.Head == status.Head &&
        (!needs.HasFlag(SyncCardNeeds.Outgoing) || data.Outgoing?.Count == status.Ahead) &&
        (!needs.HasFlag(SyncCardNeeds.Incoming) || data.Incoming?.Count == status.Behind);

    /// <summary>One pending action after a delay, on the UI thread; starting or cancelling it drops the previous one.</summary>
    private sealed class Delay(SyncCardViewModel owner)
    {
        private ITimer? _timer;
        private int _generation;

        public void Start(TimeSpan due, Action action)
        {
            Cancel();
            var generation = _generation;
            _timer = owner._time.CreateTimer(_ => owner._ui.Post(() =>
            {
                if (generation != _generation)
                    return;
                Cancel();
                action();
            }), null, due, Timeout.InfiniteTimeSpan);
        }

        public void Cancel()
        {
            _generation++;
            var timer = _timer;
            _timer = null;
            timer?.Dispose();
        }
    }
}
