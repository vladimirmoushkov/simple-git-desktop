using Avalonia.Threading;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Desktop.Platform;

/// <summary>Posts workflow results to Avalonia's UI thread.</summary>
internal sealed class AvaloniaUiDispatcher : IUiDispatcher
{
    public bool CheckAccess() => Dispatcher.UIThread.CheckAccess();
    public void Post(Action action) => Dispatcher.UIThread.Post(action);
}
