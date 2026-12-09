using System.Globalization;
using System.Text.RegularExpressions;

namespace SimpleGit.Core;

/// <summary>
/// Progress of a long Git operation. <see cref="Phase"/> is Git's own phase name ("Receiving objects",
/// "Writing objects", "Updating files", …, prefixed "remote: " phases have <see cref="IsRemote"/>) or one of
/// this library's: "Waiting" (for another write to the same repository), "Connecting" (before Git reports
/// anything), "Finishing" (local updates after the transfer). <see cref="CanCancel"/> is false once the
/// operation has reached a step that must run to completion; the UI should then show "Finishing…" instead of
/// a Cancel button, and a cancellation request is ignored (the operation completes normally).
/// </summary>
public sealed record GitProgress(string Phase, int? Percent, long? Completed, long? Total, bool CanCancel,
    bool IsRemote = false, string? Detail = null)
{
    public const string Waiting = "Waiting";
    public const string Connecting = "Connecting";
    public const string Finishing = "Finishing";
}

/// <summary>The long operations whose cancellation rules differ.</summary>
internal enum TrackedOperation
{
    /// <summary>fetch: cancellable until the remote has sent the whole pack, the received pack is complete or ref updates are reported.</summary>
    Fetch,
    /// <summary>pull: fetch rules, then the merge or checkout runs to completion.</summary>
    Pull,
    /// <summary>push: cancellable until every object is written; then the remote decides and local tracking refs update.</summary>
    Push,
    /// <summary>clone: always cancellable; the new directory is removed on cancellation.</summary>
    Clone,
    /// <summary>switch, merge, worktree add and other local writes: never cancellable once started.</summary>
    Local
}

/// <summary>Parses Git's progress output (progress.c: "Phase:  45% (450/1000), 1.20 MiB | 2.00 MiB/s" or "Phase: 1234").</summary>
internal static partial class GitProgressParser
{
    public static (string Phase, int? Percent, long? Completed, long? Total, bool Remote, bool Done)? Parse(string line)
    {
        var match = ProgressLine().Match(line);
        if (!match.Success)
            return null;
        var remote = match.Groups["remote"].Success;
        var phase = match.Groups["phase"].Value;
        int? percent = match.Groups["percent"].Success ? int.Parse(match.Groups["percent"].Value, CultureInfo.InvariantCulture) : null;
        long? completed = long.Parse(match.Groups["done"].Value, CultureInfo.InvariantCulture);
        long? total = match.Groups["total"].Success ? long.Parse(match.Groups["total"].Value, CultureInfo.InvariantCulture) : null;
        var done = line.EndsWith(", done.", StringComparison.Ordinal) || line.EndsWith(" done.", StringComparison.Ordinal);
        return (phase, percent, completed, total, remote, done);
    }

    [GeneratedRegex(@"^(?<remote>remote: )?(?<phase>[A-Z][A-Za-z ]+?):\s+(?:(?<percent>\d{1,3})% \((?<done>\d+)/(?<total>\d+)\)|(?<done>\d+))(?:,|\s|$)")]
    private static partial Regex ProgressLine();
}

/// <summary>
/// Tracks phase and cancellability from Git's diagnostic lines. A phase change and a cancellation decision are
/// made under one lock, so a request either kills Git while it is still cancellable or is ignored.
/// </summary>
internal sealed class ProgressTracker(TrackedOperation operation, IProgress<GitProgress>? progress)
{
    private readonly object _gate = new();
    private bool _canCancel = operation != TrackedOperation.Local;
    private string _phase = operation == TrackedOperation.Local ? GitProgress.Finishing : GitProgress.Connecting;

    public object Gate => _gate;
    public bool CanCancel
    {
        get
        {
            lock (_gate)
                return _canCancel;
        }
    }

    public void Start() => progress?.Report(new GitProgress(_phase, null, null, null, _canCancel));

    /// <summary>Feeds one line (split at CR or LF). Returns true when it was a progress line (not an error message).</summary>
    public bool Observe(string line)
    {
        var parsed = GitProgressParser.Parse(line);
        GitProgress report;
        lock (_gate)
        {
            if (_canCancel && EndsCancellableWork(line, parsed))
                _canCancel = false;
            if (parsed is { } value)
            {
                _phase = value.Phase;
                report = new GitProgress(value.Remote ? "remote: " + value.Phase : value.Phase, value.Percent, value.Completed, value.Total,
                    _canCancel, value.Remote);
            }
            else
            {
                if (!_canCancel)
                    _phase = GitProgress.Finishing;
                report = new GitProgress(_canCancel ? _phase : GitProgress.Finishing, null, null, null, _canCancel, Detail: line);
            }
        }
        progress?.Report(report);
        return parsed != null || line.StartsWith("remote: ", StringComparison.Ordinal) && line.TrimEnd().EndsWith("done.", StringComparison.Ordinal);
    }

    /// <summary>Reports "Finishing" after a cancellation request arrived in a non-cancellable phase.</summary>
    public void ReportFinishing() => progress?.Report(new GitProgress(GitProgress.Finishing, null, null, null, false));

    private bool EndsCancellableWork(string line, (string Phase, int? Percent, long? Completed, long? Total, bool Remote, bool Done)? parsed)
    {
        switch (operation)
        {
            case TrackedOperation.Clone:
                return false;
            case TrackedOperation.Push:
                // Every object is on its way to the remote, or the remote has answered: let it finish.
                return parsed is { Phase: "Writing objects", Remote: false } written && (written.Done || written.Percent == 100) ||
                       line.StartsWith("To ", StringComparison.Ordinal) || line.StartsWith("Total ", StringComparison.Ordinal);
            default:
                // The pack is complete (only local work remains) or reference updates are being reported. "remote: Total"
                // comes after the remote's last pack byte; Git 2.56 with --atomic prints "From" and the reference lines only
                // after the reference transaction, so for a small pack (no delayed local progress) it is the last line
                // before Git locks the references.
                return line.StartsWith("remote: Total ", StringComparison.Ordinal) ||
                       parsed is { Remote: false } local && (local.Phase is "Receiving objects" or "Unpacking objects" && (local.Done || local.Percent == 100) ||
                                                             local.Phase is "Resolving deltas" or "Checking connectivity" or "Updating files" or "Checking out files") ||
                       line.StartsWith("From ", StringComparison.Ordinal) || line.StartsWith("Auto packing", StringComparison.Ordinal) ||
                       line.StartsWith("Updating ", StringComparison.Ordinal) || line.StartsWith("Fast-forward", StringComparison.Ordinal) ||
                       line.StartsWith(" * ", StringComparison.Ordinal) || line.StartsWith("   ", StringComparison.Ordinal) ||
                       line.StartsWith(" + ", StringComparison.Ordinal) || line.StartsWith(" - ", StringComparison.Ordinal) ||
                       line.StartsWith(" t ", StringComparison.Ordinal) || line.StartsWith(" ! ", StringComparison.Ordinal);
        }
    }
}
