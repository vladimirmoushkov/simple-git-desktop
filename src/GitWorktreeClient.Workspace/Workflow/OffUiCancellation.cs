namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// Core stops a cancelled Git process inside the token's callback (<c>Process.Kill(entireProcessTree: true)</c>, which
/// walks the process list). Cancelling a request on the UI thread would pay for that there, so reads get a token that
/// is cancelled on the thread pool when the request's token is: the UI thread only queues the work.
/// </summary>
internal static class OffUiCancellation
{
    public static CancellationToken From(CancellationToken token)
    {
        if (!token.CanBeCanceled)
            return token;
        var source = new CancellationTokenSource();
        if (token.IsCancellationRequested)
        {
            source.Cancel();
            return source.Token;
        }
        token.UnsafeRegister(static state => ThreadPool.UnsafeQueueUserWorkItem(static s =>
        {
            try { ((CancellationTokenSource)s!).Cancel(); }
            catch (ObjectDisposedException) { }
            catch (AggregateException) { }
        }, state), source);
        return source.Token;
    }
}
