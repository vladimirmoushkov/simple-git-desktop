//! Port of `Desktop/Platform/HttpFetcher.cs`.
//!
//! `HttpFetcher` over `ureq` 3 with rustls: HTTPS only, no cookies, no credentials, no headers but the caller's
//! User-Agent and Accept (plus what HTTP itself needs, such as Host), at most 1 MB of answer, a short connect time
//! limit, and at most three redirects, followed only to HTTPS. The app's only network access of its own; only the
//! app's start creates it, for the update check, and no test calls `get_text` with an address that would reach the
//! network.
//!
//! Trust: certificates are checked by the operating system's verifier (`RootCerts::PlatformVerifier`, ureq's
//! `platform-verifier` feature, i.e. `rustls-platform-verifier`: Windows CryptoAPI, macOS Security framework, the
//! system certificate store on Linux), as the C# `HttpClient` does. A TLS-inspecting corporate proxy whose root is in
//! the OS store therefore works. The crypto provider is `ring`, set explicitly because ureq's default `aws-lc-rs`
//! needs cmake to build; the verifier takes the provider ureq's config hands it, so the two combine.
//!
//! Why `ureq`: a small blocking client (the app calls it from a background thread, one request a day), no async
//! runtime, no OpenSSL on Linux. Other differences from the C# client: there is no `Accept-Encoding` (the answer is
//! a few KB); the proxy comes from the usual environment variables (`HTTPS_PROXY`) rather than the system settings.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, anyhow};
use sgd_workspace::platform::{HttpFetcher, HttpTextResponse};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// C#: `HttpFetcher`.
pub struct UreqFetcher;

impl UreqFetcher {
    /// The longest answer read, in bytes.
    pub const MAX_BODY: u64 = 1024 * 1024;

    /// How long connecting may take (the call's own time limit covers the rest).
    pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

    pub const MAX_REDIRECTS: u32 = 3;

    // rustls marks the `ring` provider deprecated for lacking post-quantum key exchange; the one request is a public
    // GET to GitHub, and the alternative (aws-lc-rs) needs cmake to build.
    #[allow(deprecated)]
    fn agent(user_agent: &str, timeout: Duration) -> ureq::Agent {
        ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(Self::MAX_REDIRECTS)
            .timeout_global(Some(timeout))
            .timeout_connect(Some(Self::CONNECT_TIMEOUT))
            // The caller wants the status of whatever answered (403 and 429 are GitHub's rate limits).
            .http_status_as_error(false)
            .user_agent(user_agent)
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::Rustls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
                    .build(),
            )
            .build()
            .into()
    }

    /// The address checks that need no network: HTTPS only.
    fn require_https(uri: &str) -> anyhow::Result<()> {
        let url = url::Url::parse(uri).with_context(|| "Only HTTPS addresses are fetched.")?;
        if url.scheme() != "https" {
            return Err(anyhow!("Only HTTPS addresses are fetched."));
        }
        Ok(())
    }
}

impl HttpFetcher for UreqFetcher {
    fn get_text(
        &self,
        uri: &str,
        user_agent: &str,
        accept: &str,
        timeout: Duration,
    ) -> anyhow::Result<HttpTextResponse> {
        Self::require_https(uri)?;
        let agent = Self::agent(user_agent, timeout);
        let mut response = agent.get(uri).header("Accept", accept).call()?;
        let status_code = response.status().as_u16();
        let body = response.body_mut().with_config().limit(Self::MAX_BODY).read_to_string()?;
        Ok(HttpTextResponse { status_code, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // No test reaches the network: the addresses below are refused before any connection is made.
    #[test]
    fn only_https_addresses_are_fetched() {
        for refused in ["http://example.com/", "ftp://example.com/", "file:///etc/passwd", "example.com", ""] {
            let error = UreqFetcher
                .get_text(refused, "SimpleGitDesktop/0.0.0", "application/json", Duration::from_secs(1))
                .unwrap_err();
            assert_eq!(error.to_string(), "Only HTTPS addresses are fetched.", "{refused}");
        }
        assert!(UreqFetcher::require_https("https://api.github.com/repos/x/y/releases/latest").is_ok());
    }

    #[test]
    fn the_agent_is_configured_without_touching_the_network() {
        let agent = UreqFetcher::agent("SimpleGitDesktop/0.34.0", Duration::from_secs(10));
        let config = agent.config();
        assert!(config.https_only());
        assert!(matches!(config.tls_config().root_certs(), RootCerts::PlatformVerifier));
        assert_eq!(config.max_redirects(), UreqFetcher::MAX_REDIRECTS);
        assert_eq!(config.timeouts().global, Some(Duration::from_secs(10)));
        assert_eq!(config.timeouts().connect, Some(UreqFetcher::CONNECT_TIMEOUT));
        assert!(!config.http_status_as_error());
    }
}
