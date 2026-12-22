//! How Git reaches a remote: authentication profiles and the transport runner. Port of `GitAuthentication.cs` and
//! `GitRepository.Transport.cs`, with the upstream lookup `FindUpstreamAsync` (`GitRepository.Revisions.cs`) that push
//! needs.

use crate::Git;
use crate::cancel::{Cancel, invalid_argument};
use crate::parse::lines;
use crate::process::{GitResult, RunOptions};
use crate::revisions::Upstream;
use anyhow::Result;
use std::collections::HashMap;
use std::path::Path;

/// The ways Git can authenticate to a remote (C#: `GitAuthenticationKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitAuthenticationKind {
    GitDefaults,
    HttpsGcm,
    OpenSshKey,
    OpenSshAgent,
    Pageant,
}

/// A remote's authentication profile (C#: `GitAuthentication`). `client_path` is the SSH client program and `key_path`
/// a private key file; both are absolute paths as the user entered them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitAuthentication {
    pub kind: GitAuthenticationKind,
    pub client_path: Option<String>,
    pub key_path: Option<String>,
}

/// Profiles by remote name (C#: `IReadOnlyDictionary<string, GitAuthentication>`).
pub type AuthenticationProfiles = HashMap<String, GitAuthentication>;

impl GitAuthentication {
    pub fn new(kind: GitAuthenticationKind) -> GitAuthentication {
        GitAuthentication { kind, client_path: None, key_path: None }
    }

    /// Checks that the profile fits `url` and that its files exist; an `InvalidArgument` error says what to fix.
    pub fn validate(&self, url: &str) -> Result<()> {
        match self.kind {
            GitAuthenticationKind::GitDefaults => return Ok(()),
            GitAuthenticationKind::HttpsGcm => {
                return if try_get_https_url(url) {
                    Ok(())
                } else {
                    Err(invalid_argument("Choose an HTTPS URL for Git Credential Manager."))
                };
            }
            _ => {}
        }
        if !is_ssh_url(url) {
            return Err(invalid_argument("Choose an SSH URL for this authentication method."));
        }
        if self.kind == GitAuthenticationKind::Pageant && !cfg!(windows) {
            return Err(invalid_argument(
                "Pageant and Plink are available on Windows only. Use the OpenSSH agent instead.",
            ));
        }
        if self.kind == GitAuthenticationKind::OpenSshAgent
            && !cfg!(windows)
            && std::env::var_os("SSH_AUTH_SOCK").is_none_or(|socket| socket.is_empty())
        {
            return Err(invalid_argument(
                "No SSH agent is running for this session (SSH_AUTH_SOCK is not set). Start ssh-agent and add your key.",
            ));
        }
        executable_path(self.client_path.as_deref())?;
        if self.kind == GitAuthenticationKind::OpenSshKey && !is_existing_file(self.key_path.as_deref()) {
            return Err(invalid_argument("Choose an existing private key file."));
        }
        Ok(())
    }

    /// The Git arguments for the profile: Git Credential Manager is selected as the only helper.
    pub(crate) fn command_arguments(&self, args: &[String]) -> Vec<String> {
        if self.kind == GitAuthenticationKind::HttpsGcm {
            let mut all: Vec<String> =
                ["-c", "credential.helper=", "-c", "credential.helper=manager"].map(String::from).into();
            all.extend(args.iter().cloned());
            all
        } else {
            args.to_vec()
        }
    }

    /// The variables that make Git use the profile's SSH client (None for Git's defaults and for HTTPS).
    pub(crate) fn command_environment(&self) -> Result<Option<Vec<(String, String)>>> {
        if matches!(self.kind, GitAuthenticationKind::GitDefaults | GitAuthenticationKind::HttpsGcm) {
            return Ok(None);
        }
        let client = quote(&executable_path(self.client_path.as_deref())?);
        let command = match self.kind {
            GitAuthenticationKind::OpenSshKey if is_existing_file(self.key_path.as_deref()) => {
                format!("{client} -o IdentitiesOnly=yes -i {}", quote(self.key_path.as_deref().unwrap_or_default()))
            }
            GitAuthenticationKind::OpenSshKey => return Err(invalid_argument("Choose an existing private key file.")),
            GitAuthenticationKind::OpenSshAgent => client,
            GitAuthenticationKind::Pageant => format!("{client} -agent -batch"),
            _ => return Err(invalid_argument("Choose a supported authentication method.")),
        };
        Ok(Some(vec![
            ("GIT_SSH_COMMAND".to_string(), command),
            (
                "GIT_SSH_VARIANT".to_string(),
                if self.kind == GitAuthenticationKind::Pageant { "plink" } else { "ssh" }.to_string(),
            ),
        ]))
    }
}

/// C#: `AuthenticationFor`: the profile of `remote`, unless it is Git's defaults.
pub(crate) fn authentication_for<'a>(
    profiles: Option<&'a AuthenticationProfiles>,
    remote: Option<&str>,
) -> Option<&'a GitAuthentication> {
    let remote = remote.filter(|r| !r.is_empty())?;
    profiles?.get(remote).filter(|profile| profile.kind != GitAuthenticationKind::GitDefaults)
}

/// C#: `Path.IsPathRooted`.
fn is_path_rooted(text: &str) -> bool {
    let bytes = text.as_bytes();
    if cfg!(windows) {
        text.starts_with(['/', '\\']) || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    } else {
        text.starts_with('/')
    }
}

/// An absolute scheme://authority URL as .NET's `Uri.TryCreate(text, UriKind.Absolute)` reads it, for the schemes the
/// transport code looks at (`http`, `https`, `ssh`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Url {
    /// Lower case.
    pub scheme: String,
    pub user_info: String,
    /// Lower case.
    pub host: String,
    pub port: Option<u16>,
    /// As written; "/" when empty.
    pub path: String,
    pub query: String,
}

impl Url {
    pub fn parse(text: &str) -> Option<Url> {
        let (scheme, rest) = text.split_once("://")?;
        if scheme.is_empty()
            || !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            return None;
        }
        let rest = rest.split('#').next().unwrap_or("");
        let (before_query, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (authority, path) = match before_query.find('/') {
            Some(slash) => (&before_query[..slash], &before_query[slash..]),
            None => (before_query, ""),
        };
        let (user_info, host_port) = match authority.rfind('@') {
            Some(at) => (&authority[..at], &authority[at + 1..]),
            None => ("", authority),
        };
        let (host, port) = if let Some(end) = host_port.find(']').filter(|_| host_port.starts_with('[')) {
            (&host_port[..=end], host_port[end + 1..].strip_prefix(':'))
        } else {
            match host_port.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (host_port, None),
            }
        };
        let port = match port {
            None | Some("") => None,
            Some(digits) => Some(digits.parse::<u16>().ok()?),
        };
        let scheme = scheme.to_ascii_lowercase();
        // The known schemes need a host; an unknown one may go without.
        if host.is_empty() && matches!(scheme.as_str(), "http" | "https") {
            return None;
        }
        Some(Url {
            scheme,
            user_info: user_info.to_string(),
            host: host.to_ascii_lowercase(),
            port,
            path: if path.is_empty() { "/".to_string() } else { path.to_string() },
            query: query.to_string(),
        })
    }

    /// The port of the scheme when none was written (`Uri.Port`); None where the scheme has no default.
    pub fn default_port(&self) -> Option<u16> {
        match self.scheme.as_str() {
            "http" => Some(80),
            "https" => Some(443),
            "ssh" => Some(22),
            _ => None,
        }
    }
}

/// C#: `GitRemote.TryGetHttpsUrl`.
pub(crate) fn try_get_https_url(text: &str) -> bool {
    Url::parse(text).is_some_and(|url| url.scheme == "https")
}

/// The scheme and host (both lower case) of an absolute `scheme://host/...` URL, as .NET's `Uri.TryCreate` reads it
/// for the schemes the transport code looks at; the host is empty for a scheme without one (`ssh:///x`). The
/// workspace's `RemoteUrls` uses it (C#: `Uri.TryCreate(url, UriKind.Absolute, ...)` and `.Scheme`, `.Host`).
pub fn url_scheme_and_host(text: &str) -> Option<(String, String)> {
    Url::parse(text).map(|url| (url.scheme, url.host))
}

/// An address of a kind that names a server (`http`, `https`, `git`, `ssh`) with nothing where the host belongs:
/// `https://`, `https:///x.git`, `https://ann@/x.git`. No transport can connect to it, and one of them ended the
/// process on it, so it is refused before any connection and while it is typed.
pub fn address_has_no_host(text: &str) -> bool {
    let Some((scheme, rest)) = text.trim().split_once("://") else { return false };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "git" | "ssh" | "git+ssh" | "ssh+git") {
        return false;
    }
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = match host_port.strip_prefix('[') {
        Some(inner) => inner.split(']').next().unwrap_or(""),
        None => host_port.split(':').next().unwrap_or(""),
    };
    host.is_empty()
}

/// C#: `IsSshUrl`.
fn is_ssh_url(url: &str) -> bool {
    if let Some(uri) = Url::parse(url)
        && uri.scheme == "ssh"
    {
        return !uri.host.is_empty();
    }
    if url.contains("://") || is_path_rooted(url) {
        return false;
    }
    let colon = url.find(':');
    let slash = url.find(['/', '\\']);
    match colon {
        Some(colon) => {
            colon > 0
                && colon < url.len() - 1
                && slash.is_none_or(|slash| colon < slash)
                && !url[..colon].contains([' ', '\t'])
        }
        None => false,
    }
}

/// C#: `IsExistingFile`: an absolute path of a file.
fn is_existing_file(path: Option<&str>) -> bool {
    path.is_some_and(|path| !path.trim().is_empty() && Path::new(path).is_absolute() && Path::new(path).is_file())
}

/// An existing program: a .exe on Windows; a file with an execute permission elsewhere (C#: `ExecutablePath`).
fn executable_path(path: Option<&str>) -> Result<String> {
    let error = || invalid_argument("Choose an installed SSH client program.");
    let path = path.filter(|p| is_existing_file(Some(p))).ok_or_else(error)?;
    let executable = if cfg!(windows) {
        Path::new(path).extension().is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        {
            false
        }
    };
    if executable { Ok(path.to_string()) } else { Err(error()) }
}

fn quote(path: &str) -> String {
    format!("'{}'", path.replace('\\', "/").replace('\'', "'\"'\"'"))
}

impl Git {
    /// The remote a fetch or pull of the checkout uses: the current branch's, else the only remote, else "origin"
    /// (C#: `FetchRemoteAsync`).
    pub(crate) fn fetch_remote(&self, directory: &Path, cancel: Option<&Cancel>) -> Result<Option<String>> {
        let branch = self.run_cancellable(directory, &["symbolic-ref", "--quiet", "--short", "HEAD"], cancel)?;
        branch.ensure_success(&[1])?;
        if branch.exit_code == 0 {
            let key = format!("branch.{}.remote", branch.output.trim());
            let tracking = self.run_cancellable(directory, &["config", "--get", &key], cancel)?;
            tracking.ensure_success(&[1])?;
            let name = tracking.output.trim();
            if tracking.exit_code == 0 && !name.is_empty() {
                return Ok(Some(name.to_string()));
            }
        }
        let remotes = self.run_cancellable(directory, &["remote"], cancel)?;
        remotes.ensure_success(&[])?;
        let names = lines(&remotes.output);
        Ok(if names.len() == 1 {
            Some(names[0].to_string())
        } else if names.contains(&"origin") {
            Some("origin".to_string())
        } else {
            None
        })
    }

    /// Runs a command that talks to a remote (C#: `RunTransportAsync`): with the profile's arguments and SSH variables
    /// and `interactive` (credential prompts allowed). `write` is C#'s `!readOnly`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_transport(
        &self,
        directory: &Path,
        args: &[String],
        cancel: Option<&Cancel>,
        authentication: Option<&GitAuthentication>,
        read_only: bool,
        literal: bool,
        input: Option<Vec<u8>>,
    ) -> Result<GitResult> {
        let environment = match authentication {
            Some(profile) => profile.command_environment()?.unwrap_or_default(),
            None => Vec::new(),
        };
        let args = match authentication {
            Some(profile) => profile.command_arguments(args),
            None => args.to_vec(),
        };
        let options = RunOptions {
            write: !read_only,
            literal_paths: literal,
            interactive: true,
            input,
            environment,
            cancel: cancel.cloned(),
            ..Default::default()
        };
        self.run_with(directory, &args, &options)
    }

    /// The upstream of `branch`, when it tracks a branch of a remote (C#: `FindUpstreamAsync` with a token;
    /// `find_upstream` in `revisions.rs` is the same read without one).
    pub(crate) fn find_upstream_cancellable(
        &self,
        directory: &Path,
        branch: &str,
        cancel: Option<&Cancel>,
    ) -> Result<Option<Upstream>> {
        let reference = format!("refs/heads/{branch}");
        let result = self.run_cancellable(
            directory,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)",
                &reference,
            ],
            cancel,
        )?;
        result.ensure_success(&[])?;
        let found = lines(&result.output)
            .into_iter()
            .map(|line| line.split('\0').collect::<Vec<_>>())
            .find(|row| row.len() == 4 && row[0] == reference);
        Ok(match found {
            Some(row) if !row[2].is_empty() && row[3].starts_with("refs/heads/") => Some(Upstream {
                tracking_ref: row[1].to_string(),
                remote: row[2].to_string(),
                remote_ref: row[3].to_string(),
            }),
            _ => None,
        })
    }
}

#[cfg(test)]
mod host_tests {
    use super::address_has_no_host;

    #[test]
    fn addresses_without_a_host_are_found() {
        for bare in [
            "https://",
            "http://",
            "https:///x.git",
            "https://ann@/x.git",
            "HTTPS://:443/x",
            "ssh:///x",
            "git://",
            "https://[]/x",
        ] {
            assert!(address_has_no_host(bare), "{bare}");
        }
        for fine in [
            "https://example.com/x.git",
            "https://ann@example.com:8443/x",
            "https://[::1]/x",
            "file:///tmp/x",
            "C:/repos/x",
            "git@example.com:org/x.git",
            "/srv/x",
            "ftp://",
        ] {
            assert!(!address_has_no_host(fine), "{fine}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_read_like_net_uri() {
        let url = Url::parse("https://user:secret@Example.com:8443/owner/repo.git?x=1#frag").unwrap();
        assert_eq!(url.scheme, "https");
        assert_eq!(url.user_info, "user:secret");
        assert_eq!(url.host, "example.com");
        assert_eq!(url.port, Some(8443));
        assert_eq!(url.path, "/owner/repo.git");
        assert_eq!(url.query, "x=1");
        assert_eq!(Url::parse("https://example.com").unwrap().path, "/");
        assert!(Url::parse("https://").is_none());
        assert!(Url::parse("git@example.com:owner/repo.git").is_none());
        assert!(Url::parse("C:\\remote").is_none());
        assert_eq!(Url::parse("ssh://git@example.com/owner/repo").unwrap().host, "example.com");
        assert_eq!(Url::parse("http://[::1]:8080/x").unwrap().host, "[::1]");
    }

    #[test]
    fn ssh_urls_and_https_urls_are_told_apart() {
        for url in ["ssh://git@example.com/owner/repo.git", "git@example.com:owner/repo.git", "example.com:repo"] {
            assert!(is_ssh_url(url), "{url}");
        }
        for url in ["https://example.com/owner/repo.git", "/srv/repo", "ssh://", "repo:", ":repo"] {
            assert!(!is_ssh_url(url), "{url}");
        }
        // A drive path is rooted only on Windows. Elsewhere it reads as scp-style `host:path` (host "C"), as it does
        // for Git there and for the C# `Path.IsPathRooted`.
        assert_eq!(is_ssh_url("C:\\remote\\repo"), !cfg!(windows));
        assert!(try_get_https_url("https://example.com/x"));
        assert!(!try_get_https_url("http://example.com/x"));
        assert!(!try_get_https_url("git@example.com:x"));
    }

    #[test]
    fn a_profile_is_checked_against_the_url() {
        let gcm = GitAuthentication::new(GitAuthenticationKind::HttpsGcm);
        assert!(gcm.validate("https://example.com/r.git").is_ok());
        assert_eq!(
            gcm.validate("git@example.com:r.git").unwrap_err().to_string(),
            "Choose an HTTPS URL for Git Credential Manager."
        );
        let key = GitAuthentication::new(GitAuthenticationKind::OpenSshKey);
        assert_eq!(
            key.validate("https://example.com/r.git").unwrap_err().to_string(),
            "Choose an SSH URL for this authentication method."
        );
        assert_eq!(
            key.validate("git@example.com:r.git").unwrap_err().to_string(),
            "Choose an installed SSH client program."
        );
        assert!(GitAuthentication::new(GitAuthenticationKind::GitDefaults).validate("anything").is_ok());
    }

    #[test]
    fn a_gcm_profile_selects_the_manager_and_an_ssh_profile_the_client() {
        let gcm = GitAuthentication::new(GitAuthenticationKind::HttpsGcm);
        let args = gcm.command_arguments(&["fetch".to_string()]);
        assert_eq!(args, ["-c", "credential.helper=", "-c", "credential.helper=manager", "fetch"]);
        assert!(gcm.command_environment().unwrap().is_none());
        assert_eq!(
            GitAuthentication::new(GitAuthenticationKind::OpenSshAgent).command_arguments(&["push".into()]),
            ["push"]
        );
        assert_eq!(quote(r"C:\Program Files\it's\ssh.exe"), r#"'C:/Program Files/it'"'"'s/ssh.exe'"#);
    }

    #[test]
    fn only_a_chosen_profile_applies() {
        let mut profiles = AuthenticationProfiles::new();
        profiles.insert("origin".into(), GitAuthentication::new(GitAuthenticationKind::HttpsGcm));
        profiles.insert("plain".into(), GitAuthentication::new(GitAuthenticationKind::GitDefaults));
        assert!(authentication_for(Some(&profiles), Some("origin")).is_some());
        assert!(authentication_for(Some(&profiles), Some("plain")).is_none());
        assert!(authentication_for(Some(&profiles), Some("missing")).is_none());
        assert!(authentication_for(Some(&profiles), None).is_none());
        assert!(authentication_for(None, Some("origin")).is_none());
    }
}
