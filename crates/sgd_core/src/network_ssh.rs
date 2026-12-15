//! The SSH side of the built-in network engine that is app code and not libgit2: the `ssh_config` subset, the
//! known_hosts file and the key files. libssh2 (through libgit2) does the connection; it reads neither `ssh_config` nor
//! any known_hosts file but `~/.ssh/known_hosts`, so this module decides the user, port, host name, key files and
//! whether a host key may be trusted, and refuses what needs OpenSSH (ProxyJump, ProxyCommand, `Match exec`) before a
//! connection is made.
//!
//! The `ssh_config` subset: `Host` blocks with `*`, `?` and `!` patterns, `Match all|host|originalhost|user`, `Include`
//! (a path or a pattern in its last part) and the keywords `HostName`, `User`, `Port`, `IdentityFile`,
//! `IdentitiesOnly` and `UserKnownHostsFile`; the first value wins, as in OpenSSH, and `IdentityFile` accumulates.
//! Everything else is ignored, except what changes where the connection goes or how it is made and that this engine
//! cannot do: those keywords are refused with their name.

use crate::network_error::refused;
use anyhow::Result;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use std::path::{Path, PathBuf};

/// What `ssh_config` says about one host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SshSettings {
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_files: Vec<PathBuf>,
    pub identities_only: bool,
    pub user_known_hosts_file: Option<PathBuf>,
}

/// Reads files for the parser (a seam for the tests).
pub(crate) trait FileSource {
    fn read(&self, path: &Path) -> Option<String>;
    /// The files in `dir` whose name matches `pattern` (`*` and `?`), sorted by name.
    fn matching(&self, dir: &Path, pattern: &str) -> Vec<PathBuf>;
}

pub(crate) struct DiskFiles;

impl FileSource for DiskFiles {
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn matching(&self, dir: &Path, pattern: &str) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().to_str().is_some_and(|name| wildcard(pattern, name, false)))
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        found.sort();
        found
    }
}

/// `*` (any run) and `?` (one character) against `text`.
pub(crate) fn wildcard(pattern: &str, text: &str, ignore_case: bool) -> bool {
    let fold = |c: char| if ignore_case { c.to_ascii_lowercase() } else { c };
    let pattern: Vec<char> = pattern.chars().map(fold).collect();
    let text: Vec<char> = text.chars().map(fold).collect();
    let (mut p, mut t, mut star, mut mark) = (0, 0, None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// A pattern list (`a,b,!c` or `a b !c`): true when a positive pattern matches and no negated one does.
fn pattern_list(patterns: &[String], host: &str) -> bool {
    let mut positive = false;
    for pattern in patterns {
        match pattern.strip_prefix('!') {
            Some(negated) if wildcard(negated, host, true) => return false,
            Some(_) => {}
            None => positive |= wildcard(pattern, host, true),
        }
    }
    positive
}

/// Splits a line into its keyword and arguments (blanks or `=` separate; double quotes group; `#` ends the line).
fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in line.trim().chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '#' if !quoted && !started => break,
            ' ' | '\t' if !quoted => {
                if started {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            // `Keyword=value` and `Keyword = value`: only the first `=` after the keyword separates.
            '=' if !quoted && ((out.is_empty() && started) || (out.len() == 1 && !started)) => {
                if started {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            _ => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(current);
    }
    out
}

pub(crate) struct Context<'a> {
    pub home: Option<&'a Path>,
    pub host: &'a str,
    pub user: Option<&'a str>,
    pub files: &'a dyn FileSource,
}

fn expand_path(value: &str, context: &Context<'_>, host_name: &str, user: &str) -> PathBuf {
    let mut text = String::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.next() {
                Some('%') => text.push('%'),
                Some('d') => text.push_str(&context.home.map(|h| h.to_string_lossy().into_owned()).unwrap_or_default()),
                Some('h') => text.push_str(host_name),
                Some('r') => text.push_str(user),
                Some(other) => {
                    text.push('%');
                    text.push(other);
                }
                None => text.push('%'),
            }
        } else {
            text.push(c);
        }
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        if let Some(home) = context.home {
            return home.join(rest);
        }
    } else if text == "~"
        && let Some(home) = context.home
    {
        return home.to_path_buf();
    }
    PathBuf::from(text)
}

/// Resolves `ssh_config` (the user's file under `home/.ssh/config`) for `context.host`. An error is a refusal that
/// names the keyword.
pub(crate) fn resolve(context: &Context<'_>) -> Result<SshSettings> {
    let mut settings = SshSettings::default();
    let mut seen = Seen::default();
    if let Some(home) = context.home {
        let config = home.join(".ssh").join("config");
        if let Some(text) = context.files.read(&config) {
            apply_file(&text, context, &mut settings, &mut seen, true, 0)?;
        }
    }
    // %r and %h in IdentityFile are expanded when the identity files are read, with the final host name and user.
    let host_name = settings.host_name.clone().unwrap_or_else(|| context.host.to_string());
    let user = settings.user.clone().or_else(|| context.user.map(str::to_string)).unwrap_or_default();
    settings.identity_files = seen.identity.iter().map(|raw| expand_path(raw, context, &host_name, &user)).collect();
    Ok(settings)
}

#[derive(Default)]
struct Seen {
    host_name: bool,
    user: bool,
    port: bool,
    identities_only: bool,
    known_hosts: bool,
    proxy_jump: bool,
    proxy_command: bool,
    identity: Vec<String>,
}

fn apply_file(
    text: &str,
    context: &Context<'_>,
    settings: &mut SshSettings,
    seen: &mut Seen,
    parent_active: bool,
    depth: usize,
) -> Result<()> {
    let mut active = parent_active;
    for line in text.lines() {
        let parts = tokens(line);
        let Some(keyword) = parts.first() else { continue };
        let args = &parts[1..];
        match keyword.to_ascii_lowercase().as_str() {
            "host" => active = parent_active && pattern_list(args, context.host),
            "match" => active = parent_active && matches_block(args, context)?,
            "include" if active && depth < 8 => {
                for pattern in args {
                    for path in include_files(pattern, context) {
                        if let Some(included) = context.files.read(&path) {
                            apply_file(&included, context, settings, seen, active, depth + 1)?;
                        }
                    }
                }
            }
            _ if !active => {}
            "hostname" if !seen.host_name => {
                seen.host_name = true;
                settings.host_name = args.first().cloned();
            }
            "user" if !seen.user => {
                seen.user = true;
                settings.user = args.first().cloned();
            }
            "port" if !seen.port => {
                seen.port = true;
                settings.port = args.first().and_then(|port| port.parse().ok());
            }
            "identitiesonly" if !seen.identities_only => {
                seen.identities_only = true;
                settings.identities_only = args.first().is_some_and(|v| v.eq_ignore_ascii_case("yes"));
            }
            "userknownhostsfile" if !seen.known_hosts => {
                seen.known_hosts = true;
                let host_name = settings.host_name.clone().unwrap_or_else(|| context.host.to_string());
                settings.user_known_hosts_file = args
                    .first()
                    .filter(|value| !value.eq_ignore_ascii_case("none"))
                    .map(|value| expand_path(value, context, &host_name, context.user.unwrap_or("")));
            }
            "identityfile" => {
                if let Some(value) = args.first()
                    && !value.eq_ignore_ascii_case("none")
                {
                    seen.identity.push(value.clone());
                }
            }
            "proxyjump" if !seen.proxy_jump => {
                seen.proxy_jump = true;
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refused(
                        "ProxyJump",
                        format!(
                            "The SSH setting ProxyJump applies to {} and needs OpenSSH, which Simple Git Desktop does \
                             not start. Remove it for this host or use an address that needs no jump host.",
                            context.host
                        ),
                    ));
                }
            }
            "proxycommand" if !seen.proxy_command => {
                seen.proxy_command = true;
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refused(
                        "ProxyCommand",
                        format!(
                            "The SSH setting ProxyCommand applies to {} and needs OpenSSH, which Simple Git Desktop \
                             does not start. Remove it for this host to connect directly.",
                            context.host
                        ),
                    ));
                }
            }
            "identityagent" => {
                if let Some(value) = args.first()
                    && !value.eq_ignore_ascii_case("none")
                    && value != "SSH_AUTH_SOCK"
                    && value != "$SSH_AUTH_SOCK"
                {
                    return Err(refused(
                        "IdentityAgent",
                        format!(
                            "The SSH setting IdentityAgent applies to {} and points at an agent that cannot be \
                             reached here. Start that agent with SSH_AUTH_SOCK set to its socket, or remove the \
                             setting.",
                            context.host
                        ),
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn include_files(pattern: &str, context: &Context<'_>) -> Vec<PathBuf> {
    let host_name = context.host;
    let expanded = expand_path(pattern, context, host_name, context.user.unwrap_or(""));
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        match context.home {
            Some(home) => home.join(".ssh").join(expanded),
            None => return Vec::new(),
        }
    };
    let (Some(dir), Some(name)) = (absolute.parent(), absolute.file_name().and_then(|n| n.to_str())) else {
        return Vec::new();
    };
    if name.contains(['*', '?']) { context.files.matching(dir, name) } else { vec![absolute.clone()] }
}

/// Whether a `Match` line applies. Criteria this parser cannot decide are refused by name.
fn matches_block(criteria: &[String], context: &Context<'_>) -> Result<bool> {
    let mut applies = true;
    let mut index = 0;
    while index < criteria.len() {
        let (negated, keyword) = match criteria[index].strip_prefix('!') {
            Some(rest) => (true, rest.to_ascii_lowercase()),
            None => (false, criteria[index].to_ascii_lowercase()),
        };
        index += 1;
        let result = match keyword.as_str() {
            "all" => true,
            "host" | "originalhost" | "user" => {
                let list: Vec<String> =
                    criteria.get(index).map(|v| v.split(',').map(str::to_string).collect()).unwrap_or_default();
                index += 1;
                let subject = if keyword == "user" { context.user.unwrap_or("") } else { context.host };
                pattern_list(&list, subject)
            }
            other => {
                return Err(refused(
                    format!("Match {other}"),
                    format!(
                        "The SSH setting \"Match {other}\" in your ssh_config cannot be evaluated here (Simple Git \
                         Desktop does not run OpenSSH or its commands). Remove it, or move the settings for {} to a \
                         Host block.",
                        context.host
                    ),
                ));
            }
        };
        applies &= result != negated;
    }
    Ok(applies)
}

// ---- key files ------------------------------------------------------------------------------------------------

/// Whether the private key file is protected by a passphrase. Unreadable or unknown files are "not" (libssh2 reports
/// the real error).
pub(crate) fn key_needs_passphrase(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    if text.contains("ENCRYPTED") && (text.contains("Proc-Type") || text.contains("BEGIN ENCRYPTED PRIVATE KEY")) {
        return true;
    }
    if !text.contains("BEGIN OPENSSH PRIVATE KEY") {
        return false;
    }
    let body: String = text.lines().map(str::trim).filter(|l| !l.starts_with("-----")).collect();
    let Ok(bytes) = STANDARD.decode(body.trim()) else { return false };
    // "openssh-key-v1\0", then the cipher name as a length-prefixed string.
    let magic = b"openssh-key-v1\0";
    if !bytes.starts_with(magic) || bytes.len() < magic.len() + 4 {
        return false;
    }
    let at = magic.len();
    let length = u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
    bytes.get(at + 4..at + 4 + length).is_some_and(|cipher| cipher != b"none")
}

// ---- known_hosts ----------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    None,
    Revoked,
    CertAuthority,
}

#[derive(Debug, Clone)]
enum HostField {
    Plain(Vec<String>),
    Hashed { salt: Vec<u8>, hash: Vec<u8> },
}

#[derive(Debug, Clone)]
pub(crate) struct KnownHost {
    marker: Marker,
    hosts: HostField,
    pub key_type: String,
    pub key: Vec<u8>,
}

/// The name known_hosts files use for a host and port.
pub(crate) fn host_entry_name(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 { host } else { format!("[{host}]:{port}") }
}

pub(crate) fn parse_known_hosts(text: &str) -> Vec<KnownHost> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(mut first) = fields.next() else { continue };
        let mut marker = Marker::None;
        if first.starts_with('@') {
            marker = match first {
                "@revoked" => Marker::Revoked,
                "@cert-authority" => Marker::CertAuthority,
                _ => continue,
            };
            let Some(next) = fields.next() else { continue };
            first = next;
        }
        let (Some(key_type), Some(encoded)) = (fields.next(), fields.next()) else { continue };
        let Ok(key) = STANDARD.decode(encoded) else { continue };
        let hosts = match first.strip_prefix("|1|") {
            Some(rest) => {
                let Some((salt, hash)) = rest.split_once('|') else { continue };
                let (Ok(salt), Ok(hash)) = (STANDARD.decode(salt), STANDARD.decode(hash)) else { continue };
                HostField::Hashed { salt, hash }
            }
            None => HostField::Plain(first.split(',').map(str::to_string).collect()),
        };
        entries.push(KnownHost { marker, hosts, key_type: key_type.to_string(), key });
    }
    entries
}

impl KnownHost {
    fn matches_host(&self, name: &str) -> bool {
        match &self.hosts {
            HostField::Plain(patterns) => {
                let mut positive = false;
                for pattern in patterns {
                    match pattern.strip_prefix('!') {
                        Some(negated) if wildcard(negated, name, true) => return false,
                        Some(_) => {}
                        None => positive |= wildcard(pattern, name, true),
                    }
                }
                positive
            }
            HostField::Hashed { salt, hash } => hmac_sha1(salt, name.to_ascii_lowercase().as_bytes()) == *hash,
        }
    }
}

fn hmac_sha1(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac = <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// The answer of known_hosts for a host key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostKeyCheck {
    /// The same key is listed.
    Trusted,
    /// The key is listed with `@revoked`.
    Revoked,
    /// Another key of the same type is listed (the fingerprints of those).
    Changed(Vec<String>),
    /// Not listed; the listed types for the host (other types of key), possibly none.
    Unknown(Vec<String>),
}

pub(crate) fn check_host_key(entries: &[KnownHost], host: &str, port: u16, key_type: &str, key: &[u8]) -> HostKeyCheck {
    let name = host_entry_name(host, port);
    let for_host: Vec<&KnownHost> =
        entries.iter().filter(|entry| entry.marker != Marker::CertAuthority && entry.matches_host(&name)).collect();
    if for_host.iter().any(|entry| entry.marker == Marker::Revoked && entry.key == key) {
        return HostKeyCheck::Revoked;
    }
    let live: Vec<&&KnownHost> = for_host.iter().filter(|entry| entry.marker == Marker::None).collect();
    if live.iter().any(|entry| entry.key == key) {
        return HostKeyCheck::Trusted;
    }
    let same_type: Vec<String> =
        live.iter().filter(|entry| entry.key_type == key_type).map(|entry| fingerprint(&entry.key)).collect();
    if !same_type.is_empty() {
        return HostKeyCheck::Changed(same_type);
    }
    let mut other: Vec<String> = live.iter().map(|entry| entry.key_type.clone()).collect();
    other.sort();
    other.dedup();
    HostKeyCheck::Unknown(other)
}

/// "SHA256:" and the unpadded base64 of the SHA-256 of the key, as OpenSSH shows it.
pub(crate) fn fingerprint(key: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(key)))
}

/// The key type written at the start of a key in wire format.
pub(crate) fn key_type_of(key: &[u8]) -> Option<String> {
    let length = u32::from_be_bytes(key.get(..4)?.try_into().ok()?) as usize;
    String::from_utf8(key.get(4..4 + length)?.to_vec()).ok()
}

/// Adds a line for the key to a known_hosts file (created with its folder when missing). Only the explicit "trust this
/// key" action calls it. A line is never replaced or removed.
pub(crate) fn append_known_host(file: &Path, host: &str, port: u16, key_type: &str, key: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existing = std::fs::read_to_string(file).unwrap_or_default();
    let mut handle = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        handle.write_all(b"\n")?;
    }
    writeln!(handle, "{} {} {}", host_entry_name(host, port), key_type, STANDARD.encode(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Memory(HashMap<PathBuf, String>);

    impl FileSource for Memory {
        fn read(&self, path: &Path) -> Option<String> {
            self.0.get(path).cloned()
        }

        fn matching(&self, dir: &Path, pattern: &str) -> Vec<PathBuf> {
            let mut found: Vec<PathBuf> = self
                .0
                .keys()
                .filter(|path| {
                    path.parent() == Some(dir)
                        && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| wildcard(pattern, n, false))
                })
                .cloned()
                .collect();
            found.sort();
            found
        }
    }

    fn config(text: &str, extra: &[(&str, &str)]) -> Memory {
        let home = PathBuf::from("/home/me");
        let mut files = HashMap::new();
        files.insert(home.join(".ssh").join("config"), text.to_string());
        for (name, body) in extra {
            files.insert(home.join(".ssh").join(name), body.to_string());
        }
        Memory(files)
    }

    fn resolved(text: &str, extra: &[(&str, &str)], host: &str, user: Option<&str>) -> Result<SshSettings> {
        let files = config(text, extra);
        let home = PathBuf::from("/home/me");
        resolve(&Context { home: Some(&home), host, user, files: &files })
    }

    #[test]
    fn the_first_value_wins_and_identity_files_accumulate() {
        let text = "Host work\n  HostName git.example.com\n  User deploy\n  Port 2222\n  IdentityFile ~/.ssh/work\n  \
                    IdentitiesOnly yes\nHost *\n  User fallback\n  Port 22\n  IdentityFile ~/.ssh/other\n  \
                    UserKnownHostsFile ~/.ssh/kh\n";
        let found = resolved(text, &[], "work", None).unwrap();
        assert_eq!(found.host_name.as_deref(), Some("git.example.com"));
        assert_eq!(found.user.as_deref(), Some("deploy"));
        assert_eq!(found.port, Some(2222));
        assert!(found.identities_only);
        assert_eq!(
            found.identity_files,
            vec![PathBuf::from("/home/me/.ssh/work"), PathBuf::from("/home/me/.ssh/other")]
        );
        assert_eq!(found.user_known_hosts_file, Some(PathBuf::from("/home/me/.ssh/kh")));
        let other = resolved(text, &[], "elsewhere", None).unwrap();
        assert_eq!(other.host_name, None);
        assert_eq!(other.user.as_deref(), Some("fallback"));
    }

    #[test]
    fn host_patterns_support_wildcards_and_negation() {
        let text = "Host *.example.com !secret.example.com\n  User team\n";
        assert_eq!(resolved(text, &[], "a.example.com", None).unwrap().user.as_deref(), Some("team"));
        assert_eq!(resolved(text, &[], "secret.example.com", None).unwrap().user, None);
        assert_eq!(resolved(text, &[], "example.org", None).unwrap().user, None);
    }

    #[test]
    fn host_patterns_support_the_question_mark_and_blocks_apply_in_file_order() {
        let text = "Host web?\n  User question\nHost web1\n  User exact\n  Port 2201\nHost web*\n  Port 2200\n";
        let one = resolved(text, &[], "web1", None).unwrap();
        assert_eq!((one.user.as_deref(), one.port), (Some("question"), Some(2201)), "the first value wins");
        let ten = resolved(text, &[], "web10", None).unwrap();
        assert_eq!((ten.user, ten.port), (None, Some(2200)), "`?` is one character");
        assert_eq!(resolved(text, &[], "web", None).unwrap().port, Some(2200));
    }

    #[test]
    fn include_reads_a_file_and_a_pattern_of_files() {
        let text = "Include extra\nInclude conf.d/*.conf\nHost *\n  Port 22\n";
        let found = resolved(
            text,
            &[("extra", "Host h\n  Port 2200\n"), ("conf.d/a.conf", "Host h\n  User from-a\n")],
            "h",
            None,
        )
        .unwrap();
        assert_eq!(found.port, Some(2200));
        assert_eq!(found.user.as_deref(), Some("from-a"));
    }

    #[test]
    fn identity_file_tokens_and_quotes_are_expanded() {
        let found = resolved("Host h\n  IdentityFile \"%d/keys/%h-%r\"\n", &[], "h", Some("me")).unwrap();
        assert_eq!(found.identity_files, vec![PathBuf::from("/home/me/keys/h-me")]);
    }

    #[test]
    fn what_needs_openssh_is_refused_by_name() {
        let jump = resolved("Host h\n  ProxyJump bastion\n", &[], "h", None).unwrap_err();
        assert_eq!(crate::network_refused(&jump).unwrap().setting, "ProxyJump");
        let command = resolved("Host *\n  ProxyCommand ssh -W %h:%p x\n", &[], "h", None).unwrap_err();
        assert_eq!(crate::network_refused(&command).unwrap().setting, "ProxyCommand");
        let exec = resolved("Match exec \"true\"\n  User x\n", &[], "h", None).unwrap_err();
        assert_eq!(crate::network_refused(&exec).unwrap().setting, "Match exec");
        // `none` and blocks for other hosts are fine
        assert!(resolved("Host h\n  ProxyJump none\nHost other\n  ProxyJump x\n", &[], "h", None).is_ok());
        assert!(resolved("Match host h\n  User x\nMatch all\n  Port 1\n", &[], "h", None).is_ok());
    }

    const KEY_A: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIGFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFB";
    const KEY_B: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIEJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJC";

    fn key(text: &str) -> Vec<u8> {
        STANDARD.decode(text).unwrap()
    }

    #[test]
    fn known_hosts_answers_trusted_changed_unknown_and_revoked() {
        let salt = b"0123456789abcdefghij";
        let hash = hmac_sha1(salt, b"hashed.example.com");
        let file = format!(
            "# comment\nexample.com,192.0.2.1 ssh-ed25519 {KEY_A}\n[example.com]:2222 ssh-ed25519 {KEY_B}\n\
             |1|{}|{} ssh-ed25519 {KEY_A}\n*.wild.test ssh-ed25519 {KEY_A}\n@revoked bad.example.com ssh-ed25519 {KEY_A}\n\
             @cert-authority ca.example.com ssh-ed25519 {KEY_A}\nother.example.com ssh-rsa AAAAB3NzaC1yc2E=\n",
            STANDARD.encode(salt),
            STANDARD.encode(&hash)
        );
        let entries = parse_known_hosts(&file);
        let a = key(KEY_A);
        let b = key(KEY_B);
        let check = |host: &str, port: u16, key: &[u8]| check_host_key(&entries, host, port, "ssh-ed25519", key);
        assert_eq!(check("example.com", 22, &a), HostKeyCheck::Trusted);
        assert_eq!(check("EXAMPLE.com", 22, &a), HostKeyCheck::Trusted);
        assert!(
            matches!(check("example.com", 22, &b), HostKeyCheck::Changed(prints) if prints == vec![fingerprint(&a)])
        );
        assert_eq!(check("example.com", 2222, &b), HostKeyCheck::Trusted);
        assert!(matches!(check("example.com", 2222, &a), HostKeyCheck::Changed(_)));
        assert_eq!(check("hashed.example.com", 22, &a), HostKeyCheck::Trusted);
        assert_eq!(check("x.wild.test", 22, &a), HostKeyCheck::Trusted);
        assert_eq!(check("bad.example.com", 22, &a), HostKeyCheck::Revoked);
        // a certificate authority line does not vouch for a host key
        assert_eq!(check("ca.example.com", 22, &a), HostKeyCheck::Unknown(Vec::new()));
        assert_eq!(check("unlisted.example.com", 22, &a), HostKeyCheck::Unknown(Vec::new()));
        assert_eq!(check("other.example.com", 22, &a), HostKeyCheck::Unknown(vec!["ssh-rsa".to_string()]));
    }

    #[test]
    fn fingerprints_and_key_types_are_read_from_the_wire_format() {
        let a = key(KEY_A);
        assert_eq!(key_type_of(&a).as_deref(), Some("ssh-ed25519"));
        assert!(fingerprint(&a).starts_with("SHA256:"));
        assert_eq!(fingerprint(&a).len(), "SHA256:".len() + 43);
    }

    #[test]
    fn a_trusted_key_is_appended_and_found_again() {
        let dir = std::env::temp_dir().join(format!("simplegit-kh-{}", std::process::id()));
        let file = dir.join(".ssh").join("known_hosts");
        let a = key(KEY_A);
        append_known_host(&file, "Example.com", 2222, "ssh-ed25519", &a).unwrap();
        append_known_host(&file, "example.org", 22, "ssh-ed25519", &a).unwrap();
        let entries = parse_known_hosts(&std::fs::read_to_string(&file).unwrap());
        assert_eq!(check_host_key(&entries, "example.com", 2222, "ssh-ed25519", &a), HostKeyCheck::Trusted);
        assert_eq!(check_host_key(&entries, "example.org", 22, "ssh-ed25519", &a), HostKeyCheck::Trusted);
        assert!(std::fs::read_to_string(&file).unwrap().starts_with("[example.com]:2222 ssh-ed25519 "));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_keys_with_a_passphrase_are_recognised() {
        let dir = std::env::temp_dir().join(format!("simplegit-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // openssh-key-v1, cipher "aes256-ctr" / "none"
        let blob = |cipher: &str| {
            let mut bytes = b"openssh-key-v1\0".to_vec();
            bytes.extend((cipher.len() as u32).to_be_bytes());
            bytes.extend(cipher.as_bytes());
            bytes.extend([0u8; 16]);
            format!(
                "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n",
                STANDARD.encode(bytes)
            )
        };
        std::fs::write(dir.join("locked"), blob("aes256-ctr")).unwrap();
        std::fs::write(dir.join("open"), blob("none")).unwrap();
        // Windows' ssh-keygen writes CRLF line ends
        std::fs::write(dir.join("locked-crlf"), blob("aes256-ctr").replace('\n', "\r\n")).unwrap();
        std::fs::write(
            dir.join("pem"),
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----\n",
        )
        .unwrap();
        assert!(key_needs_passphrase(&dir.join("locked")));
        assert!(key_needs_passphrase(&dir.join("locked-crlf")));
        assert!(!key_needs_passphrase(&dir.join("open")));
        assert!(key_needs_passphrase(&dir.join("pem")));
        assert!(!key_needs_passphrase(&dir.join("missing")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wildcards_match_like_ssh_patterns() {
        assert!(wildcard("*.example.com", "a.example.com", true));
        assert!(wildcard("h?st", "host", true));
        assert!(!wildcard("h?st", "hoost", true));
        assert!(wildcard("*", "", true));
        assert!(!wildcard("a*b", "acd", true));
    }
}
