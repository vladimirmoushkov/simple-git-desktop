using System.Net;
using System.Net.Http;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Desktop.Platform;

/// <summary>
/// <see cref="IHttpFetcher"/> over one <see cref="HttpClient"/>: HTTPS only, no cookies, no credentials (not even to a
/// proxy), no headers but the caller's User-Agent and Accept, at most 1 MB of answer, and a short connect time limit.
/// Redirects are followed only to HTTPS (the handler never follows HTTPS to HTTP). The app's only network access of its
/// own; only <see cref="App"/> creates it, for the update check.
/// </summary>
internal sealed class HttpFetcher : IHttpFetcher
{
    private static readonly HttpClient Client = new(new SocketsHttpHandler
    {
        UseCookies = false,
        Credentials = null,
        PreAuthenticate = false,
        DefaultProxyCredentials = null,
        AllowAutoRedirect = true,
        MaxAutomaticRedirections = 3,
        ConnectTimeout = TimeSpan.FromSeconds(5),
        AutomaticDecompression = DecompressionMethods.GZip | DecompressionMethods.Deflate | DecompressionMethods.Brotli,
        PooledConnectionLifetime = TimeSpan.FromMinutes(5)
    })
    {
        // The caller's token sets the real limit (UpdateCheck.RequestLimit); this is a backstop.
        Timeout = TimeSpan.FromSeconds(30),
        MaxResponseContentBufferSize = 1024 * 1024
    };

    public async Task<HttpTextResponse> GetTextAsync(Uri uri, string userAgent, string accept, CancellationToken token)
    {
        if (uri.Scheme != Uri.UriSchemeHttps)
            throw new ArgumentException("Only HTTPS addresses are fetched.", nameof(uri));
        using var request = new HttpRequestMessage(HttpMethod.Get, uri);
        request.Headers.TryAddWithoutValidation("User-Agent", userAgent);
        request.Headers.TryAddWithoutValidation("Accept", accept);
        using var response = await Client.SendAsync(request, HttpCompletionOption.ResponseContentRead, token).ConfigureAwait(false);
        var body = await response.Content.ReadAsStringAsync(token).ConfigureAwait(false);
        return new HttpTextResponse((int)response.StatusCode, body);
    }
}
