using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Operations;

/// <summary>
/// Shows Core's <see cref="GitProgress"/> for a long Git operation in the status row: Git's phase and percent while
/// data moves ("Fetching origin · Receiving objects" 45%), "Waiting for sign-in…" when a transfer that may prompt has
/// not started after 2 s (<see cref="SignInWatch"/>), and "Finishing…" without Cancel once Core says the operation must
/// run to completion. Pass it as the <c>progress</c> argument of Core's overloads. Reports arrive on Git's reader
/// threads; <see cref="Operation"/> coalesces them per frame. Dispose when the operation ends.
/// </summary>
public sealed class GitOperationProgress : IProgress<GitProgress>, IDisposable
{
    public const string WaitingText = "Waiting for another Git operation on this repository…";
    public const string FinishingText = "Finishing…";

    private readonly Operation _operation;
    private readonly string _subject;
    private readonly SignInWatch _signIn;
    private readonly Action<string>? _mirror;
    private int _finishing;
    private int _transferring;

    /// <param name="operation">The tracked operation.</param>
    /// <param name="subject">What runs, without an ellipsis ("Fetching", "Pushing main").</param>
    /// <param name="time">The shell's clock (the sign-in hint's delay).</param>
    /// <param name="mayPrompt">The transport can open a credential prompt (see <see cref="AuthenticationRules.MayPrompt"/>).</param>
    /// <param name="mirror">Also receives each text (the clone dialog shows it). Called on any thread.</param>
    public GitOperationProgress(Operation operation, string subject, TimeProvider time, bool mayPrompt, Action<string>? mirror = null)
    {
        _operation = operation;
        _subject = subject.TrimEnd('…', '.', ' ');
        _mirror = mirror;
        _signIn = SignInWatch.Start(operation, time, mayPrompt, mirror);
    }

    /// <summary>The operation has entered a phase that must finish (Cancel withdrawn).</summary>
    public bool IsFinishing => Volatile.Read(ref _finishing) != 0;

    public void Report(GitProgress value)
    {
        if (!value.CanCancel && Interlocked.Exchange(ref _finishing, 1) == 0)
        {
            _signIn.Dispose();
            _operation.EnterFinishing(FinishingText);
            _mirror?.Invoke(FinishingText);
        }
        string? text;
        switch (value.Phase)
        {
            case GitProgress.Waiting:
                text = WaitingText;
                break;
            case GitProgress.Connecting:
                // Keep the operation's own text; the sign-in hint replaces it if nothing arrives.
                return;
            case GitProgress.Finishing:
                text = IsFinishing ? FinishingText : null;
                break;
            default:
                if (Interlocked.Exchange(ref _transferring, 1) == 0)
                    _signIn.Dispose();
                text = Describe(value);
                break;
        }
        if (text == null)
            return;
        if (value.Percent is { } percent)
            _operation.Report(text, percent / 100.0);
        else
        {
            _operation.Report(text);
            _operation.ClearProgress();
        }
        _mirror?.Invoke(value.Percent is { } shown ? $"{text} {shown}%" : text);
    }

    /// <summary>"Pushing main · Writing objects" or "Fetching · Remote: counting objects".</summary>
    internal string Describe(GitProgress value)
    {
        var phase = value.IsRemote && value.Phase.StartsWith("remote: ", StringComparison.Ordinal)
            ? "Remote: " + Lower(value.Phase["remote: ".Length..])
            : value.Phase;
        return IsFinishing && !value.IsRemote ? $"Finishing · {phase}" : $"{_subject} · {phase}";
    }

    private static string Lower(string text) => text.Length > 0 ? char.ToLowerInvariant(text[0]) + text[1..] : text;

    public void Dispose() => _signIn.Dispose();
}
