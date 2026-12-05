using GitWorktreeClient.Workspace.Operations;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>
/// For a remote command that can open a credential prompt (a browser sign-in, a passphrase, a security-key touch): when
/// it has not finished after <see cref="Delay"/>, the operation text becomes "Waiting for sign-in…" so the user knows
/// the window is not stuck, and Cancel stays available (the prompt belongs to Git's helper process, which Cancel
/// stops). It cannot know whether a prompt is really open, so it says what is likely. Use: <c>using var watch = SignInWatch.Start(operation, time, mayPrompt);</c>
/// </summary>
public sealed class SignInWatch : IDisposable
{
    public static readonly TimeSpan Delay = TimeSpan.FromSeconds(2);
    public const string Text = "Waiting for sign-in…";

    private readonly ITimer? _timer;

    private SignInWatch(Operation operation, TimeProvider time)
    {
        _timer = time.CreateTimer(_ =>
        {
            if (operation.State == OperationState.Running)
                operation.Report(Text);
        }, null, Delay, Timeout.InfiniteTimeSpan);
    }

    private SignInWatch() { }

    public static SignInWatch Start(Operation operation, TimeProvider time, bool mayPrompt = true) =>
        mayPrompt ? new SignInWatch(operation, time) : new SignInWatch();

    public void Dispose() => _timer?.Dispose();
}
