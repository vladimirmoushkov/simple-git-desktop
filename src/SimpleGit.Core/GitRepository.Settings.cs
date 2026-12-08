using System.Text.RegularExpressions;

namespace SimpleGit.Core;

public sealed record GitIdentity(string Name, string Email)
{
    public bool IsComplete => !string.IsNullOrWhiteSpace(Name) && !string.IsNullOrWhiteSpace(Email);
}

public sealed record ConfiguredGitAuthor(GitIdentity Identity, string? EmailScope, string? NameScope = null);

public sealed record GitRemote(string Name, string Url, string Account)
{
    public static bool TryGetHttpsUrl(string text, out Uri? uri) =>
        Uri.TryCreate(text, UriKind.Absolute, out uri) && uri.Scheme == Uri.UriSchemeHttps;
}

public sealed partial class GitRepository
{
    /// <summary>
    /// The first line <c>git --version</c> prints ("git version 2.47.1.windows.1"), for diagnostics. Throws
    /// <see cref="GitException"/> when Git fails or prints no version.
    /// </summary>
    public async Task<string> ReadVersionAsync(CancellationToken token)
    {
        var result = await _git.RunAsync(Environment.CurrentDirectory, ["--version"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var line = result.Output.Trim().Split('\n')[0].Trim();
        return line.StartsWith("git version ", StringComparison.OrdinalIgnoreCase)
            ? line
            : throw new GitException("The selected program did not report a Git version.", 1);
    }

    public async Task ValidateExecutableAsync(CancellationToken token)
    {
        var result = await _git.RunAsync(Environment.CurrentDirectory, ["--version"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        if (!result.Output.Trim().StartsWith("git version ", StringComparison.OrdinalIgnoreCase))
            throw new GitException("Choose a Git executable. The selected program did not report a Git version.", 1);
    }

    public async Task<GitIdentity> GetConfiguredIdentityAsync(RepositoryLocation? repository = null,
        CancellationToken token = default) =>
        (await GetConfiguredAuthorAsync(repository, token).ConfigureAwait(false)).Identity;

    /// <summary>
    /// Git's configured author (<c>user.name</c>, <c>user.email</c>) with the scope each comes from. For a repository the
    /// answer is kept while the configuration files Git reads (with their includes) and HEAD (for <c>includeIf
    /// "onbranch:"</c>) are unchanged, when those files are known (<see cref="GitProcess.StandardAttributeFiles"/>): the
    /// composer asks on every refresh, and the answer then costs no Git process.
    /// </summary>
    public async Task<ConfiguredGitAuthor> GetConfiguredAuthorAsync(RepositoryLocation? repository = null,
        CancellationToken token = default)
    {
        GitRepositoryStamp? stamp = null;
        if (repository != null && _git.StandardAttributeFiles() != null)
        {
            stamp = ReadRepositoryStamp(repository);
            if (_authors.TryGetValue(repository.GitDirectory, out var cached) && cached.Configuration == stamp.Configuration &&
                cached.Head == stamp.Head)
                return cached.Author;
        }
        var author = await ReadConfiguredAuthorAsync(repository, token).ConfigureAwait(false);
        if (repository != null && stamp != null)
            _authors[repository.GitDirectory] = (stamp.Configuration, stamp.Head, author);
        return author;
    }

    private readonly System.Collections.Concurrent.ConcurrentDictionary<string, (long Configuration, long Head, ConfiguredGitAuthor Author)> _authors =
        new(StringComparer.Ordinal);

    private async Task<ConfiguredGitAuthor> ReadConfiguredAuthorAsync(RepositoryLocation? repository, CancellationToken token)
    {
        string[] scope = repository == null ? ["--global"] : [];
        var result = await _git.RunAsync(repository?.CommandDirectory ?? Environment.CurrentDirectory,
            ["config", .. scope, "--includes", "--null", "--show-scope", "--get-regexp", "^user\\.(name|email)$"],
            token).ConfigureAwait(false);
        result.EnsureSuccess(1);
        string name = "", email = "";
        string? emailScope = null, nameScope = null;
        var fields = result.Output.Split('\0');
        for (var index = 0; index + 1 < fields.Length && fields[index].Length > 0; index += 2)
        {
            var value = fields[index + 1].Split('\n', 2);
            if (value is ["user.name", _])
            {
                name = value[1];
                nameScope = fields[index];
            }
            else if (value is ["user.email", _])
            {
                email = value[1];
                emailScope = fields[index];
            }
        }
        return new ConfiguredGitAuthor(new GitIdentity(name, email), emailScope, nameScope);
    }

    public async Task<GitRemote> GetRemoteAsync(RepositoryLocation repository, string name, CancellationToken token)
    {
        var result = await _git.RunAsync(repository.CommandDirectory,
            ["config", "--null", "--get-all", $"remote.{name}.url"], token).ConfigureAwait(false);
        result.EnsureSuccess();
        var raw = result.Output.Split('\0', 2)[0];
        if (!Uri.TryCreate(raw, UriKind.Absolute, out var uri) || uri.Scheme is not ("http" or "https"))
            return new GitRemote(name, raw, "");

        var user = uri.UserInfo.Split(':', 2)[0];
        var address = new UriBuilder(uri) { UserName = "", Password = "", Query = "", Fragment = "" };
        return new GitRemote(name, address.Uri.AbsoluteUri, Uri.UnescapeDataString(user));
    }

    public Task SaveRemoteAsync(RepositoryLocation repository, GitRemote remote, bool add)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(remote.Name);
        ArgumentException.ThrowIfNullOrWhiteSpace(remote.Url);
        var url = RemoteUrlWithAccount(remote.Url, remote.Account);
        return MutateAsync(repository, ["remote", add ? "add" : "set-url", "--", remote.Name, url]);
    }

    public async Task CheckRemoteAsync(RepositoryLocation repository, string name, CancellationToken token,
        GitAuthentication? authentication = null)
    {
        var result = await RunTransportAsync(repository.CommandDirectory, ["ls-remote", "--", name, "HEAD"], token,
            authentication, readOnly: true).ConfigureAwait(false);
        result.EnsureSuccess();
    }

    private static string RemoteUrlWithAccount(string text, string account)
    {
        if (Uri.TryCreate(text, UriKind.Absolute, out var uri) && uri.Scheme is "http" or "https")
        {
            if (uri.UserInfo.Contains(':') || uri.Query.Length != 0)
                throw new ArgumentException("Enter a repository URL and sign in through Git Credential Manager.");
            if (uri.Scheme == Uri.UriSchemeHttps)
                return new UriBuilder(uri) { UserName = account, Password = "", Fragment = "" }.Uri.AbsoluteUri;
        }

        if (account.Length != 0)
            throw new ArgumentException("Account selection is available for HTTPS remotes.");
        return text;
    }

    private async Task<IReadOnlyList<string>> HistoryArgumentsAsync(string directory, string tip,
        string? search, CancellationToken token)
    {
        if (string.IsNullOrWhiteSpace(search))
            return [tip];

        search = search.Trim();
        if (LooksLikeCommitId(search))
        {
            var match = await _git.RunAsync(directory,
                ["rev-parse", "--verify", "--quiet", $"{search}^{{commit}}"], token).ConfigureAwait(false);
            if (match.ExitCode == 0)
                return ["--max-count=1", match.Output.Trim()];
        }

        var terms = SearchTerms().Matches(search).Select(match => match.Value)
            .Distinct(StringComparer.OrdinalIgnoreCase).Take(12).ToArray();
        if (terms.Length == 0)
            return ["--fixed-strings", "--regexp-ignore-case", $"--grep={search}", tip];
        return ["--extended-regexp", "--regexp-ignore-case", "--all-match",
            .. terms.Select(term => $"--grep={FuzzyTerm(term)}"), tip];
    }

    private static string FuzzyTerm(string term)
    {
        if (term.Length is < 4 or > 24 || !term.All(char.IsAsciiLetter))
            return term;

        var variants = new HashSet<string>(StringComparer.Ordinal);
        const string letter = "[[:alpha:]]";
        for (var index = 0; index < term.Length; index++)
        {
            variants.Add(term[..index] + letter + "?" + term[(index + 1)..]);
            variants.Add(term[..index] + letter + term[index..]);
            if (index + 1 < term.Length)
                variants.Add(term[..index] + term[index + 1] + term[index] + term[(index + 2)..]);
        }
        variants.Add(term + letter);
        return $"({term}|(^|[^[:alnum:]_])({string.Join('|', variants)})([^[:alnum:]_]|$))";
    }

    [GeneratedRegex(@"[\p{L}\p{N}_]+")]
    private static partial Regex SearchTerms();
}
