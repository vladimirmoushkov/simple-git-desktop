//! Git's version, the configured identity, remotes' configuration and the History search arguments. Port of
//! `GitRepository.Settings.cs`.
//!
//! `check_remote` (C#: `CheckRemoteAsync`) is here too: the built-in engine connects and reads the references itself;
//! the Git program's `ls-remote` is used only where one is selected.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::*;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use std::path::PathBuf;

fn current_directory() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir())
}

/// The first line `git --version` prints ("git version 2.47.1.windows.1"), when it is one.
fn version_line(output: &str) -> Option<String> {
    let line = output.trim().split('\n').next().unwrap_or("").trim();
    line.get(..12).is_some_and(|p| p.eq_ignore_ascii_case("git version ")).then(|| line.to_string())
}

impl Git {
    /// The first line `git --version` prints ("git version 2.47.1.windows.1"), for diagnostics. Fails when Git fails
    /// or prints no version. C#: `ReadVersionAsync`.
    pub fn read_version(&self) -> Result<String> {
        let result = self.run(&current_directory(), &["--version"])?;
        result.ensure_success(&[])?;
        version_line(&result.output).ok_or_else(|| git_error("The selected program did not report a Git version.", 1))
    }

    /// Checks that the selected program is Git. C#: `ValidateExecutableAsync`.
    pub fn validate_executable(&self) -> Result<()> {
        let result = self.run(&current_directory(), &["--version"])?;
        result.ensure_success(&[])?;
        if version_line(&result.output).is_none() {
            return Err(git_error("Choose a Git executable. The selected program did not report a Git version.", 1));
        }
        Ok(())
    }

    /// C#: `GetConfiguredIdentityAsync`.
    pub fn configured_identity(&self, location: Option<&RepositoryLocation>) -> Result<Identity> {
        Ok(self.configured_author(location)?.identity)
    }

    /// Git's configured author (`user.name`, `user.email`) with the scope each comes from. For a repository the
    /// answer is kept while the configuration files Git reads (with their includes) and HEAD (for `includeIf
    /// "onbranch:"`) are unchanged, when those files are known (`standard_attribute_files`): the composer asks on
    /// every refresh, and the answer then costs no Git process. C#: `GetConfiguredAuthorAsync`.
    pub fn configured_author(&self, location: Option<&RepositoryLocation>) -> Result<ConfiguredAuthor> {
        let mut stamp = None;
        if let Some(location) = location
            && self.standard_attribute_files().is_some()
        {
            let current = self.read_repository_stamp(location);
            let key = location.git_directory.to_string_lossy().into_owned();
            if let Some((configuration, head, author)) = self.inner.state.authors.lock().unwrap().get(&key)
                && *configuration == current.configuration
                && *head == current.head
            {
                return Ok(author.clone());
            }
            stamp = Some((key, current));
        }
        let author = self.read_configured_author(location)?;
        if let Some((key, stamp)) = stamp {
            self.inner.state.authors.lock().unwrap().insert(key, (stamp.configuration, stamp.head, author.clone()));
        }
        Ok(author)
    }

    /// C#: `ReadConfiguredAuthorAsync`.
    fn read_configured_author(&self, location: Option<&RepositoryLocation>) -> Result<ConfiguredAuthor> {
        if self.is_native() {
            return self.read_configured_author_native(location);
        }
        let mut args = vec!["config"];
        if location.is_none() {
            args.push("--global");
        }
        args.extend(["--includes", "--null", "--show-scope", "--get-regexp", "^user\\.(name|email)$"]);
        let directory = location.map(|l| l.command_directory().clone()).unwrap_or_else(current_directory);
        let result = self.run(&directory, &args)?;
        result.ensure_success(&[1])?;
        let (mut name, mut email) = (String::new(), String::new());
        let (mut email_scope, mut name_scope) = (None, None);
        let fields: Vec<&str> = result.output.split('\0').collect();
        let mut index = 0;
        while index + 1 < fields.len() && !fields[index].is_empty() {
            let mut value = fields[index + 1].splitn(2, '\n');
            match (value.next(), value.next()) {
                (Some("user.name"), Some(text)) => {
                    name = text.to_string();
                    name_scope = Some(fields[index].to_string());
                }
                (Some("user.email"), Some(text)) => {
                    email = text.to_string();
                    email_scope = Some(fields[index].to_string());
                }
                _ => {}
            }
            index += 2;
        }
        Ok(ConfiguredAuthor { identity: Identity { name, email }, email_scope, name_scope })
    }

    /// `user.name` and `user.email` as libgit2 reads the configuration files Git reads (`config_context`): the
    /// highest scope wins, and within one file the last entry, as `git config --get-regexp` lists them. Without a
    /// location only the global files count (`git config --global`).
    fn read_configured_author_native(&self, location: Option<&RepositoryLocation>) -> Result<ConfiguredAuthor> {
        use git2::ConfigLevel;
        let context = self.config_context();
        context.activate().map_err(|reason| unsupported_error("read the author", reason.reason().to_string()))?;
        let config = match location {
            Some(location) => {
                // A fresh handle, never a pooled one: `includeIf "onbranch:"` and `"gitdir:"` are decided when a handle
                // loads its configuration, and the pool's stamp does not follow HEAD.
                git2::Repository::open(location.command_directory()).and_then(|repository| repository.config())
            }
            None => git2::Config::open_default(),
        }
        .map_err(|error| {
            unsupported_error("read the author", format!("the configuration cannot be read ({})", error.message()))
        })?;
        if let Some(decline) = crate::native::unreadable_include(&config) {
            return Err(unsupported_error("read the author", decline.reason().to_string()));
        }
        let mut found: [Option<(i32, String, &'static str)>; 2] = [None, None];
        let mut entries = config.entries(Some("^user\\.(name|email)$")).map_err(|error| {
            unsupported_error("read the author", format!("the configuration cannot be read ({})", error.message()))
        })?;
        while let Some(entry) = entries.next() {
            let Ok(entry) = entry else { continue };
            if !entry.has_value() {
                continue; // `[user] name` with no value: nothing to read (and git2 panics on asking)
            }
            let (Ok(name), Ok(value)) = (entry.name(), std::str::from_utf8(entry.value_bytes())) else { continue };
            let level = entry.level();
            if location.is_none() && !matches!(level, ConfigLevel::Global | ConfigLevel::XDG) {
                continue;
            }
            let (rank, scope) = match level {
                ConfigLevel::ProgramData | ConfigLevel::System => (1, "system"),
                ConfigLevel::XDG => (2, "global"),
                ConfigLevel::Global => (3, "global"),
                ConfigLevel::Local => (4, "local"),
                ConfigLevel::Worktree => (5, "worktree"),
                _ => (6, "command"),
            };
            let slot = if name.eq_ignore_ascii_case("user.name") { 0 } else { 1 };
            if found[slot].as_ref().is_none_or(|(best, _, _)| rank >= *best) {
                found[slot] = Some((rank, value.to_string(), scope));
            }
        }
        let [name, email] = found;
        Ok(ConfiguredAuthor {
            identity: Identity {
                name: name.as_ref().map(|(_, value, _)| value.clone()).unwrap_or_default(),
                email: email.as_ref().map(|(_, value, _)| value.clone()).unwrap_or_default(),
            },
            email_scope: email.map(|(_, _, scope)| scope.to_string()),
            name_scope: name.map(|(_, _, scope)| scope.to_string()),
        })
    }

    /// A remote's URL (without credentials) and the account an HTTP(S) URL names. C#: `GetRemoteAsync`.
    pub fn get_remote(&self, location: &RepositoryLocation, name: &str) -> Result<Remote> {
        let key = format!("remote.{name}.url");
        let native_url;
        let raw = if self.is_native() {
            native_url = crate::native_picks::remote_url(self, location, name)
                .map_err(|decline| crate::process::unsupported_error("read a remote", decline.to_string()))?
                .ok_or_else(|| git_error(format!("error: No such remote '{name}'"), 1))?;
            native_url.as_str()
        } else {
            let result = self.run(location.command_directory(), &["config", "--null", "--get-all", &key])?;
            result.ensure_success(&[])?;
            native_url = result.output.split('\0').next().unwrap_or("").to_string();
            native_url.as_str()
        };
        let Some(url) = HttpUrl::parse(raw) else {
            return Ok(Remote { name: name.to_string(), url: raw.to_string(), account: String::new() });
        };
        let user = url.user_info.split(':').next().unwrap_or("");
        Ok(Remote { name: name.to_string(), url: url.absolute_uri(""), account: unescape(user) })
    }

    /// `git remote add` or `set-url` (the account goes into an HTTPS URL as its user name). C#: `SaveRemoteAsync`.
    pub fn save_remote(&self, location: &RepositoryLocation, remote: &Remote, add: bool) -> Result<()> {
        if remote.name.trim().is_empty() || remote.url.trim().is_empty() {
            anyhow::bail!("A remote name and URL are required.");
        }
        let url = remote_url_with_account(&remote.url, &remote.account)?;
        if self.is_native() {
            return self.in_write_lock(location, &Cancel::new(), None, || {
                crate::native_remote_config::save_remote(self, location, &remote.name, &url, add)
            });
        }
        let args = ["remote", if add { "add" } else { "set-url" }, "--", &remote.name, &url];
        self.mutate(location, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), false, false, None)
    }

    /// Connects to a remote and reads the references it advertises (`git ls-remote -- <name> HEAD` with a Git
    /// program) with the given authentication: the connection check of Repository settings. `name` is a saved remote
    /// or an address that is not saved yet. Read-only; credential prompts are allowed (the caller's `cancel` stops
    /// them).
    /// C#: `CheckRemoteAsync`.
    pub fn check_remote(
        &self,
        location: &RepositoryLocation,
        name: &str,
        cancel: &Cancel,
        authentication: Option<&crate::GitAuthentication>,
    ) -> Result<()> {
        if self.is_native() {
            return self.native_check_remote(location, name, cancel, authentication);
        }
        let args: Vec<String> = ["ls-remote", "--", name, "HEAD"].map(String::from).into();
        let result =
            self.run_transport(location.command_directory(), &args, Some(cancel), authentication, true, false, None)?;
        result.ensure_success(&[])
    }

    /// The `git log` selection of the History search: the tip alone, a commit ID, or the terms as `--grep`
    /// patterns (each also matching one typo). C#: `HistoryArgumentsAsync`.
    pub fn history_arguments(
        &self,
        location: &RepositoryLocation,
        tip: &str,
        search: Option<&str>,
    ) -> Result<Vec<String>> {
        let Some(search) = search.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(vec![tip.to_string()]) };
        if looks_like_commit_id(search) {
            let spec = format!("{search}^{{commit}}");
            let matched = self.run(location.command_directory(), &["rev-parse", "--verify", "--quiet", &spec])?;
            if matched.exit_code == 0 {
                return Ok(vec!["--max-count=1".to_string(), matched.output.trim().to_string()]);
            }
        }
        let mut terms: Vec<&str> = Vec::new();
        for term in search.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|t| !t.is_empty()) {
            if !terms.iter().any(|seen| seen.to_lowercase() == term.to_lowercase()) {
                terms.push(term);
            }
            if terms.len() == 12 {
                break;
            }
        }
        if terms.is_empty() {
            return Ok(vec![
                "--fixed-strings".into(),
                "--regexp-ignore-case".into(),
                format!("--grep={search}"),
                tip.to_string(),
            ]);
        }
        let mut args = vec!["--extended-regexp".to_string(), "--regexp-ignore-case".into(), "--all-match".into()];
        args.extend(terms.iter().map(|term| format!("--grep={}", fuzzy_term(term))));
        args.push(tip.to_string());
        Ok(args)
    }
}

/// The History search treats this text as a commit ID first. C#: `LooksLikeCommitId`.
pub fn looks_like_commit_id(search: &str) -> bool {
    (4..=64).contains(&search.chars().count())
        && search.chars().all(|c| c.is_ascii_hexdigit())
        && (search.len() >= 7 || search.chars().any(|c| c.is_ascii_alphabetic()))
}

/// A pattern that matches `term` and the words one typing mistake away from it (a letter changed, dropped, added or
/// swapped) for terms of 4 to 24 letters. C#: `FuzzyTerm`.
fn fuzzy_term(term: &str) -> String {
    let chars: Vec<char> = term.chars().collect();
    if !(4..=24).contains(&chars.len()) || !chars.iter().all(|c| c.is_ascii_alphabetic()) {
        return term.to_string();
    }
    let mut variants: Vec<String> = Vec::new();
    let mut add = |variant: String| {
        if !variants.contains(&variant) {
            variants.push(variant);
        }
    };
    let letter = "[[:alpha:]]";
    let part = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    for index in 0..chars.len() {
        add(format!("{}{letter}?{}", part(0, index), part(index + 1, chars.len())));
        add(format!("{}{letter}{}", part(0, index), part(index, chars.len())));
        if index + 1 < chars.len() {
            add(format!("{}{}{}{}", part(0, index), chars[index + 1], chars[index], part(index + 2, chars.len())));
        }
    }
    add(format!("{term}{letter}"));
    format!("({term}|(^|[^[:alnum:]_])({})([^[:alnum:]_]|$))", variants.join("|"))
}

// ---------------------------------------------------------------------------------------------------------------
// HTTP(S) remote URLs (C#: `Uri`/`UriBuilder`)

/// The parts of an absolute `http` or `https` URL, as far as the remotes' settings need them.
struct HttpUrl {
    scheme: String,
    user_info: String,
    host: String,
    port: Option<u16>,
    path: String,
    query: String,
}

impl HttpUrl {
    /// `Uri.TryCreate(text, UriKind.Absolute)` for the schemes `http` and `https`; None for anything else.
    fn parse(text: &str) -> Option<HttpUrl> {
        let (scheme, rest) = text.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let rest = rest.split('#').next().unwrap_or("");
        let (authority, tail) = match rest.find(['/', '?']) {
            Some(position) => (&rest[..position], &rest[position..]),
            None => (rest, ""),
        };
        let (user_info, host_port) = match authority.rfind('@') {
            Some(at) => (&authority[..at], &authority[at + 1..]),
            None => ("", authority),
        };
        let (host, port) = match host_port.rfind(':') {
            Some(colon) if !host_port[colon..].contains(']') => {
                let port = &host_port[colon + 1..];
                (&host_port[..colon], if port.is_empty() { None } else { Some(port.parse::<u16>().ok()?) })
            }
            _ => (host_port, None),
        };
        if host.is_empty() || host.chars().any(|c| c.is_whitespace()) {
            return None;
        }
        let (path, query) = match tail.split_once('?') {
            Some((path, query)) => (path, query),
            None => (tail, ""),
        };
        Some(HttpUrl {
            scheme,
            user_info: user_info.to_string(),
            host: host.to_ascii_lowercase(),
            port,
            path: if path.is_empty() { "/".to_string() } else { escape_path(path) },
            query: query.to_string(),
        })
    }

    /// `Uri.AbsoluteUri` with `user` as the user name (none when empty), no password, query or fragment.
    fn absolute_uri(&self, user: &str) -> String {
        let default = if self.scheme == "https" { 443 } else { 80 };
        let port = self.port.filter(|p| *p != default).map(|p| format!(":{p}")).unwrap_or_default();
        let user = if user.is_empty() { String::new() } else { format!("{}@", escape_user(user)) };
        format!("{}://{user}{}{port}{}", self.scheme, self.host, self.path)
    }
}

/// Escapes what `Uri.AbsoluteUri` escapes in a path: controls, spaces, non-ASCII bytes and the characters URLs
/// cannot hold. Existing escapes stay.
fn escape_path(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte <= 0x20 || byte >= 0x7F || matches!(byte, b'"' | b'<' | b'>' | b'^' | b'`' | b'{' | b'|' | b'}' | b'\\')
        {
            escaped.push_str(&format!("%{byte:02X}"));
        } else {
            escaped.push(byte as char);
        }
    }
    escaped
}

/// A user name as it is written into a URL: everything but unreserved characters is escaped.
fn escape_user(user: &str) -> String {
    let mut escaped = String::new();
    for byte in user.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b'%'
            )
        {
            escaped.push(byte as char);
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
    }
    escaped
}

/// `Uri.UnescapeDataString`.
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut raw = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(digits) = std::str::from_utf8(&bytes[index + 1..index + 3])
            && let Ok(value) = u8::from_str_radix(digits, 16)
        {
            raw.push(value);
            index += 3;
        } else {
            raw.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

/// C#: `RemoteUrlWithAccount`: an HTTPS URL gets the account as its user name; other URLs are kept as typed and take
/// no account.
fn remote_url_with_account(text: &str, account: &str) -> Result<String> {
    if let Some(url) = HttpUrl::parse(text) {
        if url.user_info.contains(':') || !url.query.is_empty() {
            anyhow::bail!("Enter a repository URL and sign in through Git Credential Manager.");
        }
        if url.scheme == "https" {
            return Ok(url.absolute_uri(account));
        }
    }
    if !account.is_empty() {
        anyhow::bail!("Account selection is available for HTTPS remotes.");
    }
    Ok(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_terms_match_one_typing_mistake() {
        assert_eq!(fuzzy_term("ab"), "ab");
        assert_eq!(fuzzy_term("a1bc"), "a1bc");
        let pattern = fuzzy_term("fix");
        assert_eq!(pattern, "fix");
        let pattern = fuzzy_term("fixes");
        assert!(pattern.starts_with("(fixes|(^|[^[:alnum:]_])([[:alpha:]]?ixes|"));
        assert!(pattern.contains("|ifxes|"));
        assert!(pattern.ends_with("|fixes[[:alpha:]])([^[:alnum:]_]|$))"));
    }

    #[test]
    fn commit_id_like_searches() {
        assert!(looks_like_commit_id("abc1"));
        assert!(!looks_like_commit_id("1234"));
        assert!(looks_like_commit_id("1234567"));
        assert!(!looks_like_commit_id("abc"));
        assert!(!looks_like_commit_id("xyz1234"));
    }

    #[test]
    fn http_remotes_are_normalised_like_uri() {
        let url = HttpUrl::parse("HTTPS://User:secret@Example.com:443/team/app.git?x=1#f").unwrap();
        assert_eq!(url.absolute_uri(""), "https://example.com/team/app.git");
        assert_eq!(HttpUrl::parse("http://example.com").unwrap().absolute_uri(""), "http://example.com/");
        assert!(HttpUrl::parse("git@example.com:team/app.git").is_none());
        assert!(HttpUrl::parse("ssh://example.com/x").is_none());
        assert_eq!(
            remote_url_with_account("https://example.com/team/app.git", "casey").unwrap(),
            "https://casey@example.com/team/app.git"
        );
        assert_eq!(
            remote_url_with_account("git@example.com:team/app.git", "").unwrap(),
            "git@example.com:team/app.git"
        );
        assert!(remote_url_with_account("git@example.com:team/app.git", "casey").is_err());
        assert!(remote_url_with_account("https://u:p@example.com/x", "").is_err());
        assert_eq!(unescape("a%40b%20c"), "a@b c");
    }
}
