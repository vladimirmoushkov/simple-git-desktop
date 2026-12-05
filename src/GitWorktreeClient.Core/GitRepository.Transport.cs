namespace GitWorktreeClient.Core;

public sealed partial class GitRepository
{
    private static GitAuthentication? AuthenticationFor(IReadOnlyDictionary<string, GitAuthentication>? profiles, string? remote) =>
        remote is { Length: > 0 } && profiles?.GetValueOrDefault(remote) is { Kind: not GitAuthenticationKind.GitDefaults } selected
            ? selected : null;

    private async Task<string?> FetchRemoteAsync(string directory, CancellationToken token)
    {
        var branch = await _git.RunAsync(directory, ["symbolic-ref", "--quiet", "--short", "HEAD"], token)
            .ConfigureAwait(false);
        branch.EnsureSuccess(1);
        if (branch.ExitCode == 0)
        {
            var tracking = await _git.RunAsync(directory, ["config", "--get", $"branch.{branch.Output.Trim()}.remote"], token)
                .ConfigureAwait(false);
            tracking.EnsureSuccess(1);
            if (tracking.ExitCode == 0 && tracking.Output.Trim() is { Length: > 0 } name)
                return name;
        }

        var remotes = await _git.RunAsync(directory, ["remote"], token).ConfigureAwait(false);
        remotes.EnsureSuccess();
        var names = Lines(remotes.Output);
        return names.Length == 1 ? names[0] : names.Contains("origin", StringComparer.Ordinal) ? "origin" : null;
    }

    private async Task<GitResult> RunTransportAsync(string directory, IReadOnlyList<string> args, CancellationToken token,
        GitAuthentication? authentication, bool readOnly, bool literal = false, string? standardInput = null)
    {
        var environment = authentication == null ? null :
            await Task.Run(authentication.CommandEnvironment, token).ConfigureAwait(false);
        return await _git.RunAsync(directory, authentication?.CommandArguments(args) ?? args, token,
            readOnly: readOnly, literalPaths: literal, interactive: true, standardInput: standardInput,
            commandEnvironment: environment).ConfigureAwait(false);
    }
}
