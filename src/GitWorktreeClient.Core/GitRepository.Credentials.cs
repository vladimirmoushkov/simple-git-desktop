namespace GitWorktreeClient.Core;

public sealed partial class GitRepository
{
    public async Task<string> CredentialManagerVersionAsync(CancellationToken token = default)
    {
        var result = await _git.RunAsync(Environment.CurrentDirectory, ["credential-manager", "--version"], token)
            .ConfigureAwait(false);
        result.EnsureSuccess();
        return result.Output.Trim();
    }

    public async Task<IReadOnlyList<string>> ListGitHubAccountsAsync(CancellationToken token = default)
    {
        var result = await _git.RunAsync(Environment.CurrentDirectory,
            ["credential-manager", "github", "list", "--no-ui"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        return Lines(result.Output).Select(account => account.Trim()).Where(account => account.Length > 0).ToArray();
    }

    public async Task SignInToGitHubAsync(CancellationToken token = default)
    {
        var result = await _git.RunAsync(Environment.CurrentDirectory,
            ["credential-manager", "github", "login", "--browser"], token,
            readOnly: false, interactive: true).ConfigureAwait(false);
        result.EnsureSuccess();
    }

    public async Task ForgetGitHubAccountAsync(string account)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);
        var result = await _git.RunAsync(Environment.CurrentDirectory,
            ["credential-manager", "github", "logout", "--no-ui", "--", account], CancellationToken.None,
            readOnly: false).ConfigureAwait(false);
        result.EnsureSuccess();
    }
}
