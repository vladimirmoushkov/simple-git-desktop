using GitWorktreeClient.Workspace.Operations;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// For a remote command that can open a credential prompt (a browser sign-in, a passphrase, a security-key touch): when
/// it has not finished after <see cref="Delay"/>, the operation text becomes "Waiting for sign-in…" so the user knows
/// the window is not stuck, and Cancel stays available (the prompt belongs to Git's helper process, which Cancel
/// stops). It cannot know whether a prompt is really open, so it says what is likely; disposing it (the transfer
/// started) stops the hint. Use: <c>using var watch = SignInWatch.Start(operation, time, mayPrompt);</c>
/// </summary>
public sealed class SignInWatch : IDisposable
{
    public static readonly TimeSpan Delay = TimeSpan.FromSeconds(2);
    public const string Text = "Waiting for sign-in…";

    private readonly ITimer? _timer;

    private SignInWatch(Operation operation, TimeProvider time, Action<string>? mirror)
    {
        _timer = time.CreateTimer(_ =>
        {
            if (operation.State == OperationState.Running)
            {
                operation.Report(Text);
                mirror?.Invoke(Text);
            }
        }, null, Delay, Timeout.InfiniteTimeSpan);
    }

    private SignInWatch() { }

    /// <param name="mirror">Also receives the text (a dialog that shows the operation's progress). Called on a timer thread.</param>
    public static SignInWatch Start(Operation operation, TimeProvider time, bool mayPrompt = true, Action<string>? mirror = null) =>
        mayPrompt ? new SignInWatch(operation, time, mirror) : new SignInWatch();

    public void Dispose() => _timer?.Dispose();
}
