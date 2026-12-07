using Avalonia.Threading;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Desktop.Platform;

/// <summary>Posts workflow results to Avalonia's UI thread.</summary>
internal sealed class AvaloniaUiDispatcher : IUiDispatcher
{
    public bool CheckAccess() => Dispatcher.UIThread.CheckAccess();
    public void Post(Action action) => Dispatcher.UIThread.Post(action);
}
