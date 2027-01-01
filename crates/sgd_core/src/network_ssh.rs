//! The SSH side of the built-in network engine that is app code and not libgit2: the `ssh_config` subset, the
//! known_hosts files and the key files. libssh2 (through libgit2) does the connection; it reads neither `ssh_config` nor
//! any known_hosts file but `~/.ssh/known_hosts`, so this module decides the user, port, host name, key files and
//! whether a host key may be trusted, and refuses what needs OpenSSH before a connection is made.
//!
//! What is read, as OpenSSH reads it (`ssh -G` is the oracle in the tests): the user's `~/.ssh/config`, then the
//! system-wide file (`/etc/ssh/ssh_config`, `%ProgramData%\ssh\ssh_config`); `Host` blocks (`*`, `?`, `!`),
//! `Match all|host|originalhost|user|localuser` (evaluated against the host name and user known at that line, the user
//! falling back to the local one), `Include` (patterns in every part of the path, `~`, tokens; where OpenSSH ends at one, it
//! is refused); quotes and backslash
//! escapes; tokens (`%h %n %p %r %u %d %k %L %l %C %%`) in `HostName`, `IdentityFile`, `UserKnownHostsFile`,
//! `GlobalKnownHostsFile` and `Include`; `HostName`, `User`, `Port`, `IdentityFile`, `IdentitiesOnly`,
//! `UserKnownHostsFile`, `GlobalKnownHostsFile`, `HostKeyAlias` and `StrictHostKeyChecking`. The first value wins and
//! `IdentityFile` accumulates. What needs OpenSSH or another program is refused by name, and only when it applies to
//! the host: `ProxyJump`, `ProxyCommand`, `Match exec|canonical|final|tagged|localnetwork`, `CertificateFile`,
//! `PKCS11Provider`, `SecurityKeyProvider`, `CanonicalizeHostname`, `IdentityAgent` (`none` or a socket other than
//! `SSH_AUTH_SOCK`), `RevokedHostKeys` and `KnownHostsCommand`.
//! A setting that is read here with a value that OpenSSH ends at is refused by name too, also in a line for another host.
//! `network_ssh_program` takes such a refusal as its reason to use the person's own ssh program, when there is one.

use crate::network_error::refused;
use anyhow::Result;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use std::path::{Path, PathBuf};

/// `StrictHostKeyChecking`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Strict {
    /// Not set, `ask`, `accept-new`, `no`, `off`: an unknown key is offered to the person (the app never adds to
    /// known_hosts without that explicit decision, whatever the setting says).
    #[default]
    Ask,
    /// `yes` (and `true`): an unknown key is not offered at all.
    Yes,
}

/// What `ssh_config` says about one host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SshSettings {
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// The `IdentityFile` lines, tokens expanded.
    pub identity_files: Vec<PathBuf>,
    /// An `IdentityFile` line applied: OpenSSH then tries no default key, whether the files exist or not.
    pub identity_configured: bool,
    pub identities_only: bool,
    /// `UserKnownHostsFile`: None is the default (`~/.ssh/known_hosts` and `known_hosts2`), an empty list is `none`.
    pub user_known_hosts_files: Option<Vec<PathBuf>>,
    pub global_known_hosts_files: Option<Vec<PathBuf>>,
    pub host_key_alias: Option<String>,
    pub strict: Strict,
}

/// Reads files for the parser (a seam for the tests).
pub(crate) trait FileSource {
    fn read(&self, path: &Path) -> Option<String>;
    /// [`FileSource::read`] for a file that another one includes: `Ok(None)` when it is not there, or is a folder. An
    /// error is one that OpenSSH ends with.
    fn read_included(&self, path: &Path) -> std::io::Result<Option<String>> {
        Ok(self.read(path))
    }
    /// The entries of `dir` (files and folders), by name.
    fn list(&self, dir: &Path) -> Vec<PathBuf>;
    fn is_dir(&self, path: &Path) -> bool;
}

pub(crate) struct DiskFiles;

impl FileSource for DiskFiles {
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    fn read_included(&self, path: &Path) -> std::io::Result<Option<String>> {
        // (what is in a folder that cannot be entered is not found, and is passed over)
        if std::fs::symlink_metadata(path).is_err() || path.is_dir() {
            return Ok(None);
        }
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn list(&self, dir: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> =
            std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        found.sort();
        found
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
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

/// Whether a part of a path has a `*`, a `?` or a whole `[...]`: another `[` is only a letter.
fn is_glob(part: &str) -> bool {
    let mut rest = part;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '*' | '?' => return true,
            '[' if set(rest, ' ').is_some() => return true,
            '\\' if cfg!(not(windows)) => rest = rest.chars().next().map_or("", |next| &rest[next.len_utf8()..]),
            _ => {}
        }
    }
    false
}

/// `part` without the backslashes that take a letter's meaning away. (On Windows a backslash separates folders.)
fn unescaped(part: &str) -> String {
    let mut out = String::new();
    let mut chars = part.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if cfg!(not(windows)) => out.push(chars.next().unwrap_or('\\')),
            _ => out.push(c),
        }
    }
    out
}

/// Whether `name` is one that `pattern` names, as in the patterns of files of OpenSSH: `*`, `?`, `[...]`, and a dot at the
/// start only where the pattern has it too (`tests::include_follows_what_openssh_follows`).
fn glob(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !unescaped(pattern).starts_with('.') {
        return false;
    }
    let (mut pattern, mut name) = (pattern, name);
    // (where the last `*` ends, and the name from where it was tried)
    let mut star: Option<(&str, &str)> = None;
    loop {
        if let Some(after) = pattern.strip_prefix('*') {
            pattern = after;
            star = Some((after, name));
            continue;
        }
        let matched = match (pattern.chars().next(), name.chars().next()) {
            (None, None) => return true,
            (Some(first), Some(c)) => {
                let after = &pattern[first.len_utf8()..];
                let after = match first {
                    '?' => Some(after),
                    '[' => match set(after, c) {
                        Some((holds, after)) => holds.then_some(after),
                        None => (c == '[').then_some(after),
                    },
                    '\\' if cfg!(not(windows)) => match after.chars().next() {
                        Some(next) => (c == next).then(|| &after[next.len_utf8()..]),
                        None => (c == '\\').then_some(after),
                    },
                    _ => (c == first).then_some(after),
                };
                after.map(|after| (after, &name[c.len_utf8()..]))
            }
            _ => None,
        };
        if let Some(next) = matched {
            (pattern, name) = next;
            continue;
        }
        let Some((after, tried)) = star else { return false };
        let Some(skipped) = tried.chars().next() else { return false };
        star = Some((after, &tried[skipped.len_utf8()..]));
        (pattern, name) = (after, &tried[skipped.len_utf8()..]);
    }
}

/// Whether the set that begins after its `[` holds `c`, and what follows it. `None`: it has no end, so it is none.
fn set(text: &str, c: char) -> Option<(bool, &str)> {
    let (is_not, mut rest) = text.strip_prefix('!').map_or((false, text), |rest| (true, rest));
    let mut holds = false;
    let mut is_first = true;
    let next = |rest: &mut &str| -> Option<char> {
        let mut one = rest.chars().next()?;
        *rest = &rest[one.len_utf8()..];
        if one == '\\' && cfg!(not(windows)) {
            one = rest.chars().next()?;
            *rest = &rest[one.len_utf8()..];
        }
        Some(one)
    };
    loop {
        if let Some(after) = rest.strip_prefix(']').filter(|_| !is_first) {
            return Some((holds != is_not, after));
        }
        is_first = false;
        if let Some((class, after)) = rest.strip_prefix("[:").and_then(|class| class.split_once(":]")) {
            holds |= match class {
                "alnum" => c.is_ascii_alphanumeric(),
                "alpha" => c.is_ascii_alphabetic(),
                "blank" => matches!(c, ' ' | '\t'),
                "cntrl" => c.is_ascii_control(),
                "digit" => c.is_ascii_digit(),
                "graph" => c.is_ascii_graphic(),
                "lower" => c.is_ascii_lowercase(),
                "print" => c.is_ascii_graphic() || c == ' ',
                "punct" => c.is_ascii_punctuation(),
                "space" => c.is_ascii_whitespace() || c == '\u{b}',
                "upper" => c.is_ascii_uppercase(),
                "xdigit" => c.is_ascii_hexdigit(),
                _ => false,
            };
            rest = after;
            continue;
        }
        let low = next(&mut rest)?;
        let mut high = low;
        if let Some(mut after) = rest.strip_prefix('-').filter(|after| !after.starts_with(']')) {
            high = next(&mut after)?;
            rest = after;
        }
        holds |= (low..=high).contains(&c);
    }
}

/// A pattern list (`a,b,!c` or `a b !c`): true when a positive pattern matches and no negated one does.
fn pattern_list(patterns: &[String], host: &str) -> bool {
    let mut positive = false;
    for pattern in patterns.iter().flat_map(|p| p.split(',')) {
        match pattern.strip_prefix('!') {
            Some(negated) if wildcard(negated, host, true) => return false,
            Some(_) => {}
            None => positive |= wildcard(pattern, host, true),
        }
    }
    positive
}

/// Splits a line into its keyword and arguments as OpenSSH's `argv_split` does: blanks (and one `=` after the keyword)
/// separate; single and double quotes group; a backslash escapes a quote, a blank or a backslash; `#` at the start of
/// an argument ends the line. And whether a quote was left open.
fn tokens(line: &str) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = line.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some('\'' | '"' | '\\'))
                || (quote.is_none() && chars.peek() == Some(&' ')) =>
            {
                current.push(chars.next().unwrap_or('\\'));
                started = true;
            }
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                started = true;
            }
            c if quote == Some(c) => quote = None,
            '#' if quote.is_none() && !started => break,
            ' ' | '\t' if quote.is_none() => {
                if started {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            // `Keyword=value` and `Keyword = value`: only the first `=` after the keyword separates.
            '=' if quote.is_none() && ((out.is_empty() && started) || (out.len() == 1 && !started)) => {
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
    (out, quote.is_some())
}

pub(crate) struct Context<'a> {
    pub home: Option<&'a Path>,
    /// The host as typed in the address (`Host` blocks, `%n`, `Match originalhost`).
    pub host: &'a str,
    /// The user typed in the address, if any (it counts as set before the first line).
    pub user: Option<&'a str>,
    /// The signed-in user of this computer (`%u`, `Match localuser`, and `Match user` while no `User` is known).
    pub local_user: &'a str,
    /// The user's file (normally `home/.ssh/config`) and the system-wide one.
    pub user_config: Option<PathBuf>,
    pub system_config: Option<PathBuf>,
    pub files: &'a dyn FileSource,
}

/// The values the tokens stand for, known once the whole configuration was read.
struct Tokens<'a> {
    context: &'a Context<'a>,
    host_name: String,
    user: String,
    port: u16,
    key_name: String,
}

impl Tokens<'_> {
    /// `value` with `%` tokens replaced; the error is the token that is not supported.
    fn expand(&self, value: &str) -> std::result::Result<String, char> {
        let mut text = String::new();
        let mut chars = value.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                text.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => text.push('%'),
                // (what is not text would name another file or account)
                Some(token @ 'd') => {
                    if let Some(home) = self.context.home {
                        text.push_str(home.to_str().ok_or(token)?);
                    }
                }
                Some(token @ ('r' | 'C')) if self.user.contains(char::REPLACEMENT_CHARACTER) => return Err(token),
                Some(token @ 'u') if self.context.local_user.contains(char::REPLACEMENT_CHARACTER) => {
                    return Err(token);
                }
                Some('h') => text.push_str(&self.host_name),
                Some('n') => text.push_str(self.context.host),
                Some('p') => text.push_str(&self.port.to_string()),
                Some('r') => text.push_str(&self.user),
                Some('u') => text.push_str(self.context.local_user),
                Some('k') => text.push_str(&self.key_name),
                Some('L') => text.push_str(local_host_name().split('.').next().unwrap_or("")),
                Some('l') => text.push_str(&local_host_name()),
                Some('C') => {
                    use sha1::{Digest, Sha1};
                    let input = format!("{}{}{}{}", local_host_name(), self.host_name, self.port, self.user);
                    text.push_str(
                        &Sha1::digest(input.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>(),
                    );
                }
                Some(other) => return Err(other),
                None => return Err('%'),
            }
        }
        Ok(text)
    }

    fn path(&self, keyword: &str, value: &str) -> Result<PathBuf> {
        refuse_not_text(keyword, value, self.context.host)?;
        let text = self.expand(value).map_err(|token| unsupported_token(keyword, token, self.context.host))?;
        Ok(expand_home(&text, self.context.home))
    }
}

/// The files are read with a replacement character for what is not UTF-8. In a value that counts it would name another
/// file, host or account: OpenSSH uses the bytes.
fn refuse_not_text(keyword: &str, value: &str, host: &str) -> Result<()> {
    if !value.contains(char::REPLACEMENT_CHARACTER) {
        return Ok(());
    }
    Err(refused(
        keyword.to_string(),
        format!(
            "The SSH setting {keyword} applies to {host} and its value is not UTF-8 text, which Simple Git Desktop can't \
             use. Nothing was sent. Write the value in UTF-8, or remove it."
        ),
    ))
}

fn unsupported_token(keyword: &str, token: char, host: &str) -> anyhow::Error {
    refused(
        keyword.to_string(),
        format!(
            "The SSH setting {keyword} applies to {host} and uses the token %{token}, which Simple Git Desktop does not \
             support. Write the value without it."
        ),
    )
}

fn local_host_name() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default()
}

fn expand_home(text: &str, home: Option<&Path>) -> PathBuf {
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        if let Some(home) = home {
            return home.join(rest);
        }
    } else if text == "~"
        && let Some(home) = home
    {
        return home.to_path_buf();
    }
    PathBuf::from(text)
}

/// What the lines read so far set (`%` tokens still in them).
#[derive(Default)]
struct State {
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity: Vec<String>,
    identity_configured: bool,
    identities_only: Option<bool>,
    user_known_hosts: Option<Vec<String>>,
    global_known_hosts: Option<Vec<String>>,
    host_key_alias: Option<String>,
    strict: Option<Strict>,
    proxy_jump: bool,
    proxy_command: bool,
    pkcs11: bool,
    security_key_provider: bool,
    canonicalize: bool,
    identity_agent: bool,
    revoked_host_keys: bool,
    known_hosts_command: bool,
}

impl State {
    /// The host name `Match host` sees: the `HostName` so far, else the one typed.
    fn current_host(&self, context: &Context<'_>) -> String {
        match &self.host_name {
            Some(name) => name.replace("%h", context.host).replace("%%", "%"),
            None => context.host.to_string(),
        }
    }

    fn current_user(&self, context: &Context<'_>) -> String {
        self.user.clone().or_else(|| context.user.map(str::to_string)).unwrap_or_else(|| context.local_user.to_string())
    }
}

/// Resolves `ssh_config` for `context.host`. An error is a refusal that names the keyword.
pub(crate) fn resolve(context: &Context<'_>) -> Result<SshSettings> {
    // the user typed in the address is set before the first line is read: it beats every `User` line
    let mut state = State { user: context.user.map(str::to_string), ..State::default() };
    for config in [&context.user_config, &context.system_config].into_iter().flatten() {
        if let Some(text) = context.files.read(config) {
            let base = config.parent().map(Path::to_path_buf);
            apply_file(config, &text, context, &mut state, true, 0, base.as_deref())?;
        }
    }
    for (keyword, value) in
        [("HostName", &state.host_name), ("User", &state.user), ("HostKeyAlias", &state.host_key_alias)]
    {
        refuse_not_text(keyword, value.as_deref().unwrap_or_default(), context.host)?;
    }
    let host_name = state
        .host_name
        .as_deref()
        .map_or_else(|| context.host.to_string(), |name| name.replace("%h", context.host).replace("%%", "%"));
    let user = state
        .user
        .clone()
        .or_else(|| context.user.map(str::to_string))
        .unwrap_or_else(|| context.local_user.to_string());
    let port = state.port.unwrap_or(22);
    let tokens = Tokens {
        context,
        host_name: host_name.clone(),
        user,
        port,
        key_name: state.host_key_alias.clone().unwrap_or_else(|| host_name.clone()),
    };
    let paths = |keyword: &str, values: &[String]| -> Result<Vec<PathBuf>> {
        values.iter().map(|value| tokens.path(keyword, value)).collect()
    };
    let mut settings = SshSettings {
        host_name: state.host_name.as_ref().map(|_| host_name.clone()),
        user: state.user.clone(),
        port: state.port,
        identity_files: paths("IdentityFile", &state.identity)?,
        identity_configured: state.identity_configured,
        identities_only: state.identities_only.unwrap_or(false),
        user_known_hosts_files: None,
        global_known_hosts_files: None,
        host_key_alias: state.host_key_alias.clone(),
        strict: state.strict.unwrap_or_default(),
    };
    if let Some(values) = &state.user_known_hosts {
        settings.user_known_hosts_files = Some(paths("UserKnownHostsFile", values)?);
    }
    if let Some(values) = &state.global_known_hosts {
        settings.global_known_hosts_files = Some(paths("GlobalKnownHostsFile", values)?);
    }
    Ok(settings)
}

fn refuse_keyword(keyword: &str, host: &str, hint: &str) -> anyhow::Error {
    refused(
        keyword.to_string(),
        format!(
            "The SSH setting {keyword} applies to {host} and needs OpenSSH or another program, which Simple Git Desktop \
             does not start. {hint}"
        ),
    )
}

/// Why OpenSSH ends at a line with a setting that is read here. `None`: it takes the line, or the setting is not known here.
/// (What only some versions of OpenSSH refuse is taken as before. The commands of `ProxyCommand` and `KnownHostsCommand`
/// are not looked into.)
fn refused_value(key: &str, args: &[String], has_open_quote: bool) -> Option<&'static str> {
    const NO_VALUE: &str = "has no value";
    let is_one_of = |words: &[&str]| words.iter().any(|word| args[0].eq_ignore_ascii_case(word));
    match key {
        "proxycommand" | "knownhostscommand" => return args.is_empty().then_some(NO_VALUE),
        "host"
        | "match"
        | "proxyjump"
        | "userknownhostsfile"
        | "globalknownhostsfile"
        | "hostname"
        | "user"
        | "port"
        | "hostkeyalias"
        | "identityfile"
        | "identitiesonly"
        | "stricthostkeychecking"
        | "canonicalizehostname"
        | "identityagent"
        | "certificatefile"
        | "revokedhostkeys"
        | "pkcs11provider"
        | "securitykeyprovider" => {}
        _ => return None,
    }
    if has_open_quote {
        return Some("has a quote with no end");
    }
    if args.is_empty() {
        return Some(NO_VALUE);
    }
    match key {
        "match" => return (!is_whole_match(args)).then_some("has a condition that is not whole"),
        "host" | "proxyjump" | "userknownhostsfile" | "globalknownhostsfile" => return None,
        _ if args[0].is_empty() => return Some(NO_VALUE),
        _ if args.len() > 1 => return Some("has more than one value"),
        _ => {}
    }
    let is_taken = match key {
        "port" => port_of(&args[0]).is_some(),
        "identitiesonly" => is_one_of(&["yes", "true", "no", "false"]),
        "stricthostkeychecking" => is_one_of(&["yes", "true", "no", "false", "off", "ask", "accept-new"]),
        "canonicalizehostname" => is_one_of(&["yes", "true", "no", "false", "always"]),
        _ => true,
    };
    (!is_taken).then_some("has a value that it can't have")
}

/// Whether each condition of a `Match` line that takes a value has one, and `all` stands alone (or after `canonical` or
/// `final`).
fn is_whole_match(criteria: &[String]) -> bool {
    let mut left = criteria.iter().map(|word| word.trim_start_matches('!').to_ascii_lowercase());
    let mut before: Option<String> = None;
    while let Some(word) = left.next() {
        match word.as_str() {
            "all" => return left.next().is_none() && before.is_none_or(|word| word == "canonical" || word == "final"),
            "canonical" | "final" => {}
            "host" | "originalhost" | "user" | "localuser" | "exec" => {
                if left.next().is_none_or(|value| value.is_empty()) {
                    return false;
                }
            }
            // (one that is not known here: refused by its name)
            _ => return true,
        }
        before = Some(word);
    }
    true
}

/// A port as a number, or as the name of a service that the system knows.
fn port_of(text: &str) -> Option<u16> {
    match text.parse::<i64>() {
        Ok(number) => u16::try_from(number).ok().filter(|port| *port != 0),
        Err(_) => port_of_service(text),
    }
}

#[cfg(unix)]
fn port_of_service(name: &str) -> Option<u16> {
    let name = std::ffi::CString::new(name).ok()?;
    // SAFETY: all fields may be zero.
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    (hints.ai_family, hints.ai_socktype) = (libc::AF_INET, libc::SOCK_STREAM);
    let mut found = std::ptr::null_mut();
    // SAFETY: the name ends with a zero, and what is found is given back below.
    if unsafe { libc::getaddrinfo(std::ptr::null(), name.as_ptr(), &hints, &mut found) } != 0 || found.is_null() {
        return None;
    }
    // SAFETY: for this family each address is of this kind.
    let port = unsafe { (*(*found).ai_addr.cast::<libc::sockaddr_in>()).sin_port };
    // SAFETY: as above, once.
    unsafe { libc::freeaddrinfo(found) };
    Some(u16::from_be(port)).filter(|port| *port != 0)
}

/// (Names need more than what is linked here: they are refused.)
#[cfg(not(unix))]
fn port_of_service(_: &str) -> Option<u16> {
    None
}

/// The most files that include each other, as in OpenSSH.
const MOST_INCLUDES: usize = 16;

#[allow(clippy::too_many_arguments)]
fn apply_file(
    file: &Path,
    text: &str,
    context: &Context<'_>,
    state: &mut State,
    parent_active: bool,
    depth: usize,
    base: Option<&Path>,
) -> Result<()> {
    let mut active = parent_active;
    for (number, line) in (1..).zip(text.lines()) {
        let (parts, is_open) = tokens(line);
        let Some(keyword) = parts.first() else { continue };
        let args = &parts[1..];
        let key = keyword.to_ascii_lowercase();
        // (OpenSSH ends there for a line of another host too; the value is not told, it could be a secret)
        if let Some(why) = refused_value(&key, args, is_open) {
            return Err(refused(
                keyword.clone(),
                format!(
                    "Line {number} of {}: the SSH setting {keyword} {why}. OpenSSH stops there as well. Nothing was sent. \
                     Correct the line, or remove it.",
                    file.display()
                ),
            ));
        }
        match key.as_str() {
            "host" => active = parent_active && pattern_list(args, context.host),
            "match" => active = parent_active && matches_block(args, context, state)?,
            // (OpenSSH looks at what is included for another host too, and ends there; none of it applies)
            "include" => {
                let refused = |why: &str| {
                    refused(
                        "Include",
                        format!(
                            "Line {number} of {} includes other SSH settings, and {why}. OpenSSH stops there as well. \
                             Nothing was sent. Correct the line, or remove it.",
                            file.display()
                        ),
                    )
                };
                if is_open {
                    return Err(refused("a quote in it has no end"));
                }
                if args.is_empty() || args.iter().any(String::is_empty) {
                    return Err(refused("it names no file, or an empty one"));
                }
                for pattern in args {
                    if active {
                        refuse_not_text("Include", pattern, context.host)?;
                    }
                    for path in include_files(pattern, context, base) {
                        let included = context.files.read_included(&path);
                        let included = included
                            .map_err(|error| refused(&format!("{} cannot be read: {error}", path.display())))?;
                        let Some(included) = included else { continue };
                        if depth == MOST_INCLUDES {
                            return Err(refused(&format!(
                                "this is more than {MOST_INCLUDES} files that include each other"
                            )));
                        }
                        // OpenSSH resolves every relative `Include` from `~/.ssh` (user file) or `/etc/ssh` (system file),
                        // also inside an included file: the base never changes.
                        apply_file(&path, &included, context, state, active, depth + 1, base)?;
                    }
                }
            }
            _ if !active => {}
            "hostname" if state.host_name.is_none() => state.host_name = args.first().cloned(),
            "user" if state.user.is_none() => state.user = args.first().cloned(),
            "port" if state.port.is_none() => state.port = args.first().and_then(|port| port_of(port)),
            "identitiesonly" if state.identities_only.is_none() => {
                state.identities_only =
                    Some(args.first().is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "yes" | "true")));
            }
            "userknownhostsfile" if state.user_known_hosts.is_none() => {
                state.user_known_hosts = Some(file_list(args));
            }
            "globalknownhostsfile" if state.global_known_hosts.is_none() => {
                state.global_known_hosts = Some(file_list(args));
            }
            "hostkeyalias" if state.host_key_alias.is_none() => state.host_key_alias = args.first().cloned(),
            "stricthostkeychecking" if state.strict.is_none() => {
                state.strict = Some(match args.first().map(|v| v.to_ascii_lowercase()).as_deref() {
                    Some("yes" | "true") => Strict::Yes,
                    _ => Strict::Ask,
                });
            }
            "identityfile" => {
                state.identity_configured = true;
                if let Some(value) = args.first()
                    && !value.eq_ignore_ascii_case("none")
                {
                    state.identity.push(value.clone());
                }
            }
            "proxyjump" if !state.proxy_jump => {
                state.proxy_jump = true;
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refuse_keyword(
                        "ProxyJump",
                        context.host,
                        "Remove it for this host or use an address that needs no jump host.",
                    ));
                }
            }
            "proxycommand" if !state.proxy_command => {
                state.proxy_command = true;
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refuse_keyword(
                        "ProxyCommand",
                        context.host,
                        "Remove it for this host to connect directly.",
                    ));
                }
            }
            "certificatefile" => {
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refuse_keyword(
                        "CertificateFile",
                        context.host,
                        "Certificates are not offered by this engine; remove it, or use a plain key.",
                    ));
                }
            }
            "pkcs11provider" if !state.pkcs11 => {
                state.pkcs11 = true;
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refuse_keyword("PKCS11Provider", context.host, "Smart cards are not supported here."));
                }
            }
            "securitykeyprovider" if !state.security_key_provider => {
                state.security_key_provider = true;
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refuse_keyword(
                        "SecurityKeyProvider",
                        context.host,
                        "Security keys are not supported here.",
                    ));
                }
            }
            "revokedhostkeys" if !state.revoked_host_keys => {
                state.revoked_host_keys = true;
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refuse_keyword(
                        "RevokedHostKeys",
                        context.host,
                        "Revoked keys are read from known_hosts (@revoked lines) only; remove the setting, or move the \
                         keys there.",
                    ));
                }
            }
            "knownhostscommand" if !state.known_hosts_command => {
                state.known_hosts_command = true;
                if args.first().is_some_and(|value| !value.eq_ignore_ascii_case("none")) {
                    return Err(refuse_keyword(
                        "KnownHostsCommand",
                        context.host,
                        "This engine starts no program to look up host keys; remove the setting for this host.",
                    ));
                }
            }
            "canonicalizehostname" if !state.canonicalize => {
                state.canonicalize = true;
                if args
                    .first()
                    .is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "yes" | "true" | "always"))
                {
                    return Err(refuse_keyword(
                        "CanonicalizeHostname",
                        context.host,
                        "The host name is used as written; remove the setting for this host.",
                    ));
                }
            }
            "identityagent" if !state.identity_agent => {
                state.identity_agent = true;
                if let Some(value) = args.first()
                    && value.eq_ignore_ascii_case("none")
                {
                    return Err(refused(
                        "IdentityAgent",
                        format!(
                            "The SSH setting IdentityAgent none applies to {} and turns the SSH agent off, which this \
                             engine always tries. Remove the setting for this host, or choose an SSH key file for the \
                             remote.",
                            context.host
                        ),
                    ));
                }
                if let Some(value) = args.first()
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

/// The arguments of `UserKnownHostsFile` / `GlobalKnownHostsFile`: `none` alone means no file.
fn file_list(args: &[String]) -> Vec<String> {
    if args.len() == 1 && args[0].eq_ignore_ascii_case("none") { Vec::new() } else { args.to_vec() }
}

/// The files an `Include` argument names: a path or a pattern in any part of it, relative paths from `base` (the folder
/// of the file that includes: `~/.ssh` for the user's file, `/etc/ssh` for the system's).
fn include_files(pattern: &str, context: &Context<'_>, base: Option<&Path>) -> Vec<PathBuf> {
    let tokens = Tokens {
        context,
        host_name: context.host.to_string(),
        user: context.user.unwrap_or(context.local_user).to_string(),
        port: 22,
        key_name: context.host.to_string(),
    };
    let Ok(text) = tokens.expand(pattern) else { return Vec::new() };
    let expanded = expand_home(&text, context.home);
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        match base {
            Some(base) => base.join(expanded),
            None => return Vec::new(),
        }
    };
    // walk the components, expanding a pattern in any of them
    let mut candidates: Vec<PathBuf> = vec![PathBuf::new()];
    let components: Vec<std::path::Component<'_>> = absolute.components().collect();
    for (index, component) in components.iter().enumerate() {
        let part = component.as_os_str().to_string_lossy().into_owned();
        let last = index + 1 == components.len();
        let mut next = Vec::new();
        for candidate in &candidates {
            if matches!(component, std::path::Component::Normal(_)) && is_glob(&part) {
                for entry in context.files.list(candidate) {
                    // (a byte that is no text is some letter, which only a `*` or a `?` can mean)
                    let name = entry.file_name().unwrap_or_default().to_string_lossy();
                    if glob(&part, &name) && (last || context.files.is_dir(&entry)) {
                        next.push(entry);
                    }
                }
            } else if cfg!(not(windows)) && part.contains('\\') {
                next.push(candidate.join(unescaped(&part)));
            } else {
                next.push(candidate.join(component.as_os_str()));
            }
        }
        candidates = next;
    }
    // (by the bytes of the whole path, in every language of the system)
    candidates.sort_by_cached_key(|path| {
        let slash = |byte: &u8| if cfg!(windows) && *byte == b'\\' { b'/' } else { *byte };
        path.as_os_str().as_encoded_bytes().iter().map(slash).collect::<Vec<u8>>()
    });
    candidates.retain(|path| !context.files.is_dir(path));
    candidates
}

/// Whether a `Match` line applies. `exec` and the criteria that need a second pass or a command are refused by name,
/// but only when everything before them matched (OpenSSH does not look at them otherwise).
fn matches_block(criteria: &[String], context: &Context<'_>, state: &State) -> Result<bool> {
    let mut applies = true;
    let mut index = 0;
    while index < criteria.len() {
        let (negated, keyword) = match criteria[index].strip_prefix('!') {
            Some(rest) => (true, rest.to_ascii_lowercase()),
            None => (false, criteria[index].to_ascii_lowercase()),
        };
        index += 1;
        let mut take = || {
            let value: Vec<String> = criteria.get(index).map(|v| vec![v.clone()]).unwrap_or_default();
            index += 1;
            value
        };
        let result = match keyword.as_str() {
            "all" => true,
            "host" => pattern_list(&take(), &state.current_host(context)),
            "originalhost" => pattern_list(&take(), context.host),
            "user" => pattern_list(&take(), &state.current_user(context)),
            "localuser" => pattern_list(&take(), context.local_user),
            "exec" | "canonical" | "final" | "tagged" | "localnetwork" | "address" | "localaddress" | "localport"
            | "rdomain" | "version" | "sessiontype" => {
                if keyword != "canonical" && keyword != "final" {
                    let _ = take();
                }
                if !applies {
                    // an earlier criterion did not match: OpenSSH does not evaluate this one
                    continue;
                }
                let name = if keyword == "exec" { "exec".to_string() } else { keyword.clone() };
                return Err(refused(
                    format!("Match {name}"),
                    format!(
                        "The SSH setting \"Match {name}\" in your ssh_config applies to {} and cannot be evaluated \
                         here (Simple Git Desktop does not run OpenSSH or its commands). Remove it, or move the \
                         settings for {} to a Host block.",
                        context.host, context.host
                    ),
                ));
            }
            other => {
                return Err(refused(
                    format!("Match {other}"),
                    format!(
                        "The SSH setting \"Match {other}\" in your ssh_config cannot be understood here. Remove it, or \
                         move the settings for {} to a Host block.",
                        context.host
                    ),
                ));
            }
        };
        applies &= result != negated;
    }
    Ok(applies)
}

/// The folder of the system-wide OpenSSH files: `%ProgramData%\ssh` on Windows, `/etc/ssh` elsewhere.
pub(crate) fn system_ssh_directory(program_data: Option<&str>) -> Option<PathBuf> {
    if cfg!(windows) {
        program_data.map(|base| PathBuf::from(base).join("ssh"))
    } else {
        Some(PathBuf::from("/etc/ssh"))
    }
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

/// The key type written in a private key file or its `.pub` (`ssh-ed25519`, `sk-ssh-ed25519@openssh.com`, ...).
pub(crate) fn key_type_of_file(path: &Path) -> Option<String> {
    let mut public = path.as_os_str().to_os_string();
    public.push(".pub");
    // (the comment behind the key can be of any bytes)
    if let Ok(bytes) = std::fs::read(PathBuf::from(public))
        && let Some(kind) = bytes.split(u8::is_ascii_whitespace).find(|word| !word.is_empty())
        && let Ok(kind) = std::str::from_utf8(kind)
    {
        return Some(kind.to_string());
    }
    let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned();
    if !text.contains("BEGIN OPENSSH PRIVATE KEY") {
        return None;
    }
    let body: String = text.lines().map(str::trim).filter(|l| !l.starts_with("-----")).collect();
    let bytes = STANDARD.decode(body.trim()).ok()?;
    // "openssh-key-v1\0", cipher, kdf, kdf options (strings), the number of keys, then the first public key blob
    let magic = b"openssh-key-v1\0";
    let mut at = magic.len();
    if !bytes.starts_with(magic) {
        return None;
    }
    let string = |at: &mut usize| -> Option<Vec<u8>> {
        let length = u32::from_be_bytes(bytes.get(*at..*at + 4)?.try_into().ok()?) as usize;
        let value = bytes.get(*at + 4..*at + 4 + length)?.to_vec();
        *at += 4 + length;
        Some(value)
    };
    for _ in 0..3 {
        string(&mut at)?;
    }
    at += 4; // the number of keys
    key_type_of(&string(&mut at)?)
}

/// A security key (`sk-...`): its signing needs a provider this engine does not have.
pub(crate) fn is_security_key(path: &Path) -> bool {
    key_type_of_file(path).is_some_and(|kind| kind.starts_with("sk-"))
}

/// The certificate OpenSSH offers with a key without being told: `<key>-cert.pub` next to it.
pub(crate) fn certificate_next_to(path: &Path) -> Option<PathBuf> {
    let mut certificate = path.as_os_str().to_os_string();
    certificate.push("-cert.pub");
    let certificate = PathBuf::from(certificate);
    certificate.is_file().then_some(certificate)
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

/// The entries of known_hosts files, in order. A file that does not exist is empty; one that exists and cannot be read is
/// an error (never "unknown host": that would offer to trust a key that the file may well vouch against). Bytes that
/// are not UTF-8 are read as they are (OpenSSH does not care about them in comments).
pub(crate) fn read_known_hosts(files: &[PathBuf]) -> std::result::Result<Vec<KnownHost>, (PathBuf, std::io::Error)> {
    let mut entries = Vec::new();
    for file in files {
        match std::fs::read(file) {
            Ok(bytes) => entries.extend(parse_known_hosts(&String::from_utf8_lossy(&bytes))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err((file.clone(), error)),
        }
    }
    Ok(entries)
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

/// The SHA-256 in what [`fingerprint`] has made.
// id-lint: the digest of a key or a certificate
pub(crate) fn hash_in(fingerprint: &str) -> Option<[u8; 32]> {
    STANDARD_NO_PAD.decode(fingerprint.strip_prefix("SHA256:")?).ok()?.try_into().ok()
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
    let existing = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    let mut handle = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    if !existing.is_empty() && !existing.ends_with(b"\n") {
        handle.write_all(b"\n")?;
    }
    writeln!(handle, "{} {} {}", host_entry_name(host, port), key_type, STANDARD.encode(key))?;
    crate::written::close(handle, file)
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

        fn list(&self, dir: &Path) -> Vec<PathBuf> {
            let mut found: Vec<PathBuf> = Vec::new();
            for path in self.0.keys() {
                for candidate in path.ancestors() {
                    if candidate.parent() == Some(dir) && !found.contains(&candidate.to_path_buf()) {
                        found.push(candidate.to_path_buf());
                    }
                }
            }
            found.sort();
            found
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.0.keys().any(|file| file != path && file.starts_with(path))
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
        resolve(&Context {
            home: Some(&home),
            host,
            user,
            local_user: "localuser",
            user_config: Some(home.join(".ssh").join("config")),
            system_config: Some(PathBuf::from("/etc/ssh/ssh_config")),
            files: &files,
        })
    }

    #[test]
    fn a_value_that_is_not_text_is_refused_where_it_counts() {
        let bad = String::from_utf8_lossy(b"caf\xe9").into_owned();
        for keyword in [
            "IdentityFile",
            "UserKnownHostsFile",
            "GlobalKnownHostsFile",
            "HostName",
            "User",
            "HostKeyAlias",
            "Include",
        ] {
            let text = format!("Host work\n  {keyword} {bad}\nHost {bad}\n  Port 1\n");
            let error = resolved(&text, &[], "work", None).unwrap_err();
            assert_eq!(crate::network_refused(&error).unwrap().setting, keyword);
            assert!(resolved(&text, &[], "elsewhere", None).is_ok(), "{keyword} of another host");
        }
        // the address's own user is the one used
        assert!(resolved(&format!("User {bad}\n"), &[], "work", Some("me")).is_ok());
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
        assert!(found.identities_only && found.identity_configured);
        assert_eq!(
            found.identity_files,
            vec![PathBuf::from("/home/me/.ssh/work"), PathBuf::from("/home/me/.ssh/other")]
        );
        assert_eq!(found.user_known_hosts_files, Some(vec![PathBuf::from("/home/me/.ssh/kh")]));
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
    fn include_reads_a_file_and_patterns_in_any_part_of_the_path() {
        let text = "Include extra\nInclude conf.d/*.conf\nInclude d?r/*/z.conf\nHost *\n  Port 22\n";
        let found = resolved(
            text,
            &[
                ("extra", "Host h\n  Port 2200\n"),
                ("conf.d/a.conf", "Host h\n  User from-a\n"),
                ("dir/sub/z.conf", "Host h\n  IdentityFile /keys/z\n"),
            ],
            "h",
            None,
        )
        .unwrap();
        assert_eq!(found.port, Some(2200));
        assert_eq!(found.user.as_deref(), Some("from-a"));
        assert_eq!(found.identity_files, vec![PathBuf::from("/keys/z")]);
    }

    #[test]
    fn tokens_quotes_and_escapes_are_expanded_like_openssh() {
        let found = resolved(
            "Host h\n  HostName real-%h.test\n  Port 2200\n  IdentityFile \"%d/keys/%n-%h-%p-%r-%u\"\n  \
             IdentityFile '/with space/%%x'\n  UserKnownHostsFile /a/known\\ hosts /b/%k\n  HostKeyAlias alias.test\n",
            &[],
            "h",
            Some("me"),
        )
        .unwrap();
        assert_eq!(found.host_name.as_deref(), Some("real-h.test"));
        assert_eq!(
            found.identity_files,
            vec![PathBuf::from("/home/me/keys/h-real-h.test-2200-me-localuser"), PathBuf::from("/with space/%x")]
        );
        assert_eq!(
            found.user_known_hosts_files,
            Some(vec![PathBuf::from("/a/known hosts"), PathBuf::from("/b/alias.test")])
        );
        assert_eq!(found.host_key_alias.as_deref(), Some("alias.test"));
        let bad = resolved("Host h\n  IdentityFile /k/%Z\n", &[], "h", None).unwrap_err();
        assert_eq!(crate::network_refused(&bad).unwrap().setting, "IdentityFile");
    }

    #[test]
    fn match_sees_the_host_name_and_user_known_at_its_line() {
        let text = "Host alias\n  HostName real.example.com\n  User deploy\n\
                    Match host real.example.com user deploy\n  Port 2201\n\
                    Match host alias\n  Port 9999\n\
                    Match originalhost alias\n  IdentityFile /keys/orig\n\
                    Match user localuser\n  HostKeyAlias fell-back-to-the-local-user\n\
                    Host plain\n  Port 1\n";
        let found = resolved(text, &[], "alias", None).unwrap();
        assert_eq!(found.port, Some(2201), "Match host uses HostName; the first value wins");
        assert_eq!(found.identity_files, vec![PathBuf::from("/keys/orig")]);
        assert_eq!(found.host_key_alias, None, "the user is deploy here, not the local one");
        let plain = resolved("Match user localuser\n  Port 7\n", &[], "plain", None).unwrap();
        assert_eq!(plain.port, Some(7), "without User the local user counts");
        let typed = resolved("Match user localuser\n  Port 7\n", &[], "plain", Some("typed")).unwrap();
        assert_eq!(typed.port, None, "the user typed in the address counts as set");
    }

    /// A home folder whose name is no text. (`ssh -G` cannot be asked: ssh takes the home folder from the system's list of
    /// accounts, not from what it is told. macOS has no such names.)
    #[cfg(target_os = "linux")]
    #[test]
    fn include_finds_files_below_a_home_folder_whose_name_is_no_text() {
        use std::os::unix::ffi::OsStrExt;
        let top = std::env::temp_dir().join(format!("simplegit-include-home-{}", crate::revisions::unique_name()));
        let home = top.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
        let ssh = home.join(".ssh");
        std::fs::create_dir_all(ssh.join("conf.d")).unwrap();
        std::fs::write(ssh.join("conf.d/a.conf"), "User from-a\n").unwrap();
        for line in [
            "~/.ssh/conf.d/a.conf",
            "~/.ssh/conf.d/*.conf",
            "~/.ssh/c*/a.conf",
            "conf.d/a.conf",
            "conf.d/*.conf",
            r"conf.d/\\a.conf",
        ] {
            std::fs::write(ssh.join("config"), format!("Include {line}\n")).unwrap();
            let found = resolve(&Context {
                home: Some(&home),
                host: "h.invalid",
                user: None,
                local_user: "nobody-named",
                user_config: Some(ssh.join("config")),
                system_config: None,
                files: &DiskFiles,
            });
            assert_eq!(found.unwrap().user.as_deref(), Some("from-a"), "{line}");
        }
        std::fs::remove_dir_all(top).unwrap();
    }

    /// Every row is asked of OpenSSH too: the settings are the same, or both end there.
    #[cfg(unix)]
    #[test]
    fn include_follows_what_openssh_follows() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let Some(ssh) = crate::index_tests::common::no_ssh::real_ssh() else {
            println!("SKIPPED: no ssh program");
            return;
        };
        let folder = std::env::temp_dir().join(format!("simplegit-include-{}", crate::revisions::unique_name()));
        let write = |name: &str, text: &str| {
            let path = folder.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text.replace("%BASE%", folder.to_str().unwrap())).unwrap();
        };
        for (first, count) in [("a", 16), ("b", 17)] {
            for n in 1..count {
                write(&format!("{first}{n}"), &format!("Include %BASE%/{first}{}\n", n + 1));
            }
            write(&format!("{first}{count}"), "User deep\n");
        }
        for n in 1..17 {
            write(&format!("m{n}"), &format!("Include %BASE%/m{}\n", n + 1));
        }
        for name in
            ["good", "go[od", "d/.x.conf", "d/x.conf", "o/a/z", "o/a-b/z", "r/B", "r/a", "s/[x]", "s/]", "s/^", "s/-"]
        {
            write(name, &format!("User {}\n", name.replace(['/', '[', ']', '^'], "_")));
        }
        write("s/x", "User x\n");
        // (macOS has no such names)
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            write("n/a", "");
            let name = std::ffi::OsStr::from_bytes(b"caf\xe9.conf");
            std::fs::write(folder.join("n").join(name), "User bytes\n").unwrap();
        }
        write("unreadable", "User nobody\n");
        write("closed/x", "User nobody\n");
        symlink("nowhere", folder.join("dangling")).unwrap();
        symlink("loop", folder.join("loop")).unwrap();
        let mode =
            |name: &str, mode| std::fs::set_permissions(folder.join(name), PermissionsExt::from_mode(mode)).unwrap();
        mode("unreadable", 0o000);
        mode("closed", 0o000);
        // (nothing is closed to the system's administrator)
        let is_closed = std::fs::read(folder.join("unreadable")).is_err();
        let local = "nobody-named";
        let (mut same, mut ended) = (0, 0);
        for (line, ends) in [
            ("Include %BASE%/a1", false),
            ("Include %BASE%/b1", true),
            ("Include %BASE%/m1", false),
            ("Include %BASE%/case", true),
            ("Include %BASE%/none", false),
            ("Include %BASE%/none %BASE%/good", false),
            ("Include %BASE%/d", false),
            ("Include %BASE%/dangling", false),
            ("Include %BASE%/good/x", false),
            ("Include %BASE%/unreadable", is_closed),
            ("Include %BASE%/unread*", is_closed),
            ("Include %BASE%/closed/x", false),
            ("Include %BASE%/clo*/x", false),
            ("Include %BASE%/loop", true),
            ("Include \"%BASE%/good", true),
            ("Include '%BASE%/good", true),
            ("Include", true),
            ("Include \"\"", true),
            ("Include %BASE%/good \"\"", true),
            ("Include \"%BASE%/good\"", false),
            ("Include=%BASE%/good", false),
            ("Include %BASE%/d/*", false),
            ("Include %BASE%/d/.*.conf", false),
            ("Include %BASE%/d/?x.conf", false),
            ("Include %BASE%/d/[.]x.conf", false),
            ("Include %BASE%/o/a*/z", false),
            ("Include %BASE%/r/*", false),
            ("Include %BASE%/n/*.conf", false),
            ("Include %BASE%/go[od", false),
            ("Include %BASE%/go[o]d", false),
            ("Include %BASE%/goo\\\\d", false),
            ("Include %BASE%/s/[x]", false),
            ("Include %BASE%/s/\\\\[x]", false),
            ("Include %BASE%/s/[!x]", false),
            ("Include %BASE%/s/[^x]", false),
            ("Include %BASE%/s/[]]", false),
            ("Include %BASE%/s/[w-y]", false),
            ("Include %BASE%/s/[y-w]", false),
            ("Include %BASE%/s/[z-]", false),
            ("Include %BASE%/s/[]", false),
            ("Include %BASE%/s/[[:alpha:]]", false),
            ("Include %BASE%/s/[[:digit:]]", false),
        ] {
            for before in ["", "Host other\n", "Match host other\n"] {
                write("case", &format!("Port 7\n{before}{line}\nHost *\n  User last\n"));
                let (case, number) = (folder.join("case"), 2 + before.lines().count());
                let ours = resolve(&Context {
                    home: Some(&folder),
                    host: "h.invalid",
                    user: None,
                    local_user: local,
                    user_config: Some(case.clone()),
                    system_config: None,
                    files: &DiskFiles,
                });
                let theirs =
                    std::process::Command::new(&ssh).args(["-G", "-F"]).arg(&case).arg("h.invalid").output().unwrap();
                let said = String::from_utf8_lossy(&theirs.stdout).into_owned();
                let what = format!("{before:?} {line}");
                assert_eq!(!theirs.status.success(), ends, "{what}: {}", String::from_utf8_lossy(&theirs.stderr));
                match ours {
                    Ok(ours) => {
                        assert!(!ends, "{what}: OpenSSH ends here");
                        let user = said.lines().find_map(|line| line.strip_prefix("user ")).unwrap();
                        assert_eq!(ours.user.as_deref(), Some(user), "{what}");
                        assert_eq!(ours.port, Some(7), "{what}");
                        same += 1;
                    }
                    Err(error) => {
                        assert!(ends, "{what}: OpenSSH goes on, and we say {error:#}");
                        let refusal = crate::network_refused(&error).unwrap();
                        assert_eq!(refusal.setting, "Include", "{what}");
                        // (the line that counts is in the file where it ends: for the 17th, in the one before)
                        let text = format!("{error:#}");
                        assert!(text.contains(folder.to_str().unwrap()), "{what}: {text}");
                        let is_deeper = line.ends_with("/b1") || line.ends_with("/case");
                        assert!(
                            is_deeper || text.contains(&format!("Line {} of {}", number, case.display())),
                            "{what}: {text}"
                        );
                        ended += 1;
                    }
                }
            }
        }
        mode("closed", 0o700);
        std::fs::remove_dir_all(&folder).unwrap();
        println!("EVIDENCE|{same} times the same settings|{ended} times both end");
        assert!(same > 0 && ended > 0);
    }

    /// Every row is asked of OpenSSH too, for our host and for lines that are for another.
    #[test]
    fn a_value_that_openssh_refuses_is_refused_by_the_name_of_its_setting() {
        let Some(ssh) = crate::index_tests::common::no_ssh::real_ssh() else {
            println!("SKIPPED: no ssh program");
            return;
        };
        let folder = std::env::temp_dir().join(format!("simplegit-values-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&folder).unwrap();
        let config = folder.join("config");
        let (mut same, mut ended) = (0, 0);
        for (line, ends) in [
            ("Port abc", true),
            ("Port 0", true),
            ("Port 65535", false),
            ("Port 65536", true),
            ("Port 22x", true),
            ("Port -1", true),
            ("Port 5 6", true),
            ("Port", true),
            ("Port \"\"", true),
            ("Port 5 # don't", false),
            #[cfg(unix)]
            ("Port ssh", false),
            ("Port no-such-service", true),
            ("IdentitiesOnly YES", false),
            ("IdentitiesOnly true", false),
            ("IdentitiesOnly false", false),
            ("IdentitiesOnly on", true),
            ("IdentitiesOnly 1", true),
            ("IdentitiesOnly maybe", true),
            ("IdentitiesOnly", true),
            ("IdentitiesOnly yes no", true),
            ("StrictHostKeyChecking yes", false),
            ("StrictHostKeyChecking ask", false),
            ("StrictHostKeyChecking no", false),
            ("StrictHostKeyChecking off", false),
            ("StrictHostKeyChecking accept-new", false),
            ("StrictHostKeyChecking on", true),
            ("StrictHostKeyChecking 1", true),
            ("StrictHostKeyChecking maybe", true),
            ("StrictHostKeyChecking", true),
            ("CanonicalizeHostname no", false),
            ("CanonicalizeHostname maybe", true),
            ("User a b", true),
            ("User", true),
            ("User \"\"", true),
            ("User \"a", true),
            ("User \"a\"", false),
            ("HostName a b", true),
            ("HostName", true),
            ("HostKeyAlias", true),
            ("IdentityFile a b", true),
            ("IdentityFile", true),
            ("UserKnownHostsFile", true),
            ("UserKnownHostsFile a b", false),
            ("GlobalKnownHostsFile", true),
            ("ProxyJump", true),
            ("ProxyCommand", true),
            ("IdentityAgent", true),
            ("CertificateFile", true),
            ("RevokedHostKeys", true),
            ("PKCS11Provider", true),
            ("SecurityKeyProvider", true),
            ("KnownHostsCommand", true),
            ("Host", true),
            ("Host \"a", true),
            ("Match", true),
            ("Match host", true),
            ("Match host a user", true),
            ("Match all host a", true),
            ("Match all", false),
        ] {
            for before in ["", "Host other\n", "Match host other\n"] {
                std::fs::write(&config, format!("{before}{line}\nHost *\n  Port 99\n  User last\n")).unwrap();
                let ours = resolve(&Context {
                    home: Some(&folder),
                    host: "h.invalid",
                    user: None,
                    local_user: "nobody-named",
                    user_config: Some(config.clone()),
                    system_config: None,
                    files: &DiskFiles,
                });
                let theirs =
                    std::process::Command::new(&ssh).args(["-G", "-F"]).arg(&config).arg("h.invalid").output().unwrap();
                let what = format!("{before:?} {line}");
                let said = String::from_utf8_lossy(&theirs.stderr);
                if theirs.status.success() == ends && said.contains("ad configuration option") {
                    println!("SKIPPED: this ssh does not know {line}");
                    continue;
                }
                assert_eq!(!theirs.status.success(), ends, "{what}: {said}");
                match ours {
                    Ok(ours) => {
                        assert!(!ends, "{what}: OpenSSH ends here");
                        let theirs = String::from_utf8_lossy(&theirs.stdout).into_owned();
                        let one = |key: &str| {
                            theirs.lines().find_map(|line| line.strip_prefix(key)).unwrap_or("").to_string()
                        };
                        assert_eq!(ours.port.unwrap().to_string(), one("port "), "{what}");
                        assert_eq!(ours.user.unwrap(), one("user "), "{what}");
                        assert_eq!(ours.identities_only, one("identitiesonly ") == "yes", "{what}");
                        assert_eq!(ours.strict == Strict::Yes, one("stricthostkeychecking ") == "true", "{what}");
                        same += 1;
                    }
                    Err(error) => {
                        assert!(ends, "{what}: OpenSSH goes on, and we say {error:#}");
                        let keyword = line.split(' ').next().unwrap();
                        assert_eq!(crate::network_refused(&error).unwrap().setting, keyword, "{what}");
                        let place = format!("Line {} of {}", 1 + before.lines().count(), config.display());
                        assert!(format!("{error:#}").contains(&place), "{what}: {error:#}");
                        ended += 1;
                    }
                }
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
        println!("EVIDENCE|{same} times the same settings|{ended} times both end");
        assert!(same > 0 && ended > 0);
    }

    /// The command of a setting is not told, and a quote in it is not looked at.
    #[test]
    fn a_refused_value_is_not_shown() {
        for line in
            ["User secret-1 secret-2", "HostName \"secret-1", "Port secret-1", "ProxyCommand x --token secret-1 'y"]
        {
            let error = resolved(&format!("Host *\n{line}\n"), &[], "h", None).unwrap_err();
            assert!(!format!("{error:#}").contains("secret-1"), "{error:#}");
        }
    }

    /// (what Windows adds to it; no ssh is needed)
    #[cfg(windows)]
    #[test]
    fn include_takes_the_paths_of_windows() {
        let files = Memory(
            [
                (r"C:\Users\me\.ssh\conf.d\a.conf", "User from-a\n"),
                (r"C:\Users\me\.ssh\conf.d\.b.conf", "Port 1\n"),
                (r"D:\ssh\x-y\z", "Port 2\n"),
                (r"D:\ssh\x\z", "Port 3\n"),
            ]
            .map(|(path, text)| (PathBuf::from(path), text.to_string()))
            .into(),
        );
        let home = PathBuf::from(r"C:\Users\me");
        let context = Context {
            home: Some(&home),
            host: "h",
            user: None,
            local_user: "me",
            user_config: None,
            system_config: None,
            files: &files,
        };
        let base = home.join(".ssh");
        let found = |pattern: &str| include_files(pattern, &context, Some(&base));
        for pattern in [
            r"conf.d\*.conf",
            "conf.d/*.conf",
            r"~\.ssh\conf.d\*.conf",
            "~/.ssh/conf.d/*.conf",
            r"C:\Users\me\.ssh\conf.d\[a-c].conf",
            "C:/Users/me/.ssh/conf.d/a.conf",
        ] {
            assert_eq!(found(pattern), [home.join(r".ssh\conf.d\a.conf")], "{pattern}");
        }
        assert_eq!(found("D:/ssh/x*/z"), [PathBuf::from(r"D:\ssh\x-y\z"), PathBuf::from(r"D:\ssh\x\z")]);
    }

    /// OpenSSH resolves every relative `Include` from `~/.ssh` (or `/etc/ssh`), also in a file that is included itself.
    #[test]
    fn a_nested_include_is_relative_to_the_ssh_folder_and_not_to_the_file_that_includes() {
        let found = resolved(
            "Include conf.d/first.conf\n",
            &[
                ("conf.d/first.conf", "Include second.conf\nHost h\n  Port 2200\n"),
                ("second.conf", "Host h\n  User from-the-ssh-folder\n"),
                ("conf.d/second.conf", "Host h\n  User from-the-included-folder\n"),
            ],
            "h",
            None,
        )
        .unwrap();
        assert_eq!(found.user.as_deref(), Some("from-the-ssh-folder"));
        assert_eq!(found.port, Some(2200));
    }

    #[test]
    fn settings_that_cannot_be_honoured_are_refused_by_name_the_agent_hosts_and_command_ones_too() {
        for (text, name) in [
            ("Host h\n  IdentityAgent none\n", "IdentityAgent"),
            ("Host h\n  IdentityAgent /run/other-agent.sock\n", "IdentityAgent"),
            ("Host h\n  RevokedHostKeys /etc/ssh/revoked\n", "RevokedHostKeys"),
            ("Host h\n  KnownHostsCommand /usr/bin/lookup %H\n", "KnownHostsCommand"),
        ] {
            let error = resolved(text, &[], "h", None).unwrap_err();
            assert_eq!(crate::network_refused(&error).unwrap().setting, name, "{text}");
        }
        // only when they apply to the host, and `none` of the last two is the default
        assert!(resolved("Host other\n  IdentityAgent none\n", &[], "h", None).is_ok());
        assert!(resolved("Host h\n  RevokedHostKeys none\n  KnownHostsCommand none\n", &[], "h", None).is_ok());
        assert!(resolved("Host h\n  IdentityAgent SSH_AUTH_SOCK\n", &[], "h", None).is_ok());
    }

    #[test]
    fn what_needs_openssh_is_refused_by_name_and_only_when_it_applies() {
        let jump = resolved("Host h\n  ProxyJump bastion\n", &[], "h", None).unwrap_err();
        assert_eq!(crate::network_refused(&jump).unwrap().setting, "ProxyJump");
        let command = resolved("Host *\n  ProxyCommand ssh -W %h:%p x\n", &[], "h", None).unwrap_err();
        assert_eq!(crate::network_refused(&command).unwrap().setting, "ProxyCommand");
        let exec = resolved("Match exec \"true\"\n  User x\n", &[], "h", None).unwrap_err();
        assert_eq!(crate::network_refused(&exec).unwrap().setting, "Match exec");
        for (text, name) in [
            ("Host h\n  CertificateFile ~/k-cert.pub\n", "CertificateFile"),
            ("Host h\n  PKCS11Provider /lib/x.so\n", "PKCS11Provider"),
            ("Host h\n  SecurityKeyProvider /lib/sk.so\n", "SecurityKeyProvider"),
            ("Host h\n  CanonicalizeHostname yes\n", "CanonicalizeHostname"),
            ("Match canonical\n  User x\n", "Match canonical"),
            ("Match final host h\n  User x\n", "Match final"),
        ] {
            let error = resolved(text, &[], "h", None).unwrap_err();
            assert_eq!(crate::network_refused(&error).unwrap().setting, name, "{text}");
        }
        // `none`, blocks for other hosts, and a criterion after one that did not match are fine
        assert!(resolved("Host h\n  ProxyJump none\nHost other\n  ProxyJump x\n", &[], "h", None).is_ok());
        assert!(resolved("Host other\n  CertificateFile x\n  PKCS11Provider y\n", &[], "h", None).is_ok());
        assert!(resolved("Match host h\n  User x\nMatch all\n  Port 1\n", &[], "h", None).is_ok());
        assert!(resolved("Match host other exec \"false\"\n  User x\n", &[], "h", None).is_ok());
    }

    #[test]
    fn strict_host_key_checking_and_the_system_file() {
        let found = resolved("Host h\n  StrictHostKeyChecking yes\n", &[], "h", None).unwrap();
        assert_eq!(found.strict, Strict::Yes);
        assert_eq!(
            resolved("Host h\n  StrictHostKeyChecking accept-new\n", &[], "h", None).unwrap().strict,
            Strict::Ask
        );
        let mut files = HashMap::new();
        files.insert(PathBuf::from("/etc/ssh/ssh_config"), "Host *\n  Port 2022\n  User sys\n".to_string());
        files.insert(PathBuf::from("/home/me/.ssh/config"), "Host h\n  User mine\n".to_string());
        let files = Memory(files);
        let home = PathBuf::from("/home/me");
        let found = resolve(&Context {
            home: Some(&home),
            host: "h",
            user: None,
            local_user: "x",
            user_config: Some(home.join(".ssh").join("config")),
            system_config: Some(PathBuf::from("/etc/ssh/ssh_config")),
            files: &files,
        })
        .unwrap();
        assert_eq!((found.user.as_deref(), found.port), (Some("mine"), Some(2022)), "the user's file first");
    }

    fn temp_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("simplegit-ssh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn known_hosts_files_are_read_as_bytes_and_a_failure_to_read_is_not_an_unknown_host() {
        let folder = temp_folder("known");
        let good = folder.join("one");
        // a comment with bytes that are not UTF-8 must not hide the entries around it
        let mut bytes = format!("h.example.com ssh-ed25519 {KEY_A}\n# ").into_bytes();
        bytes.extend([0xff, 0xfe, b'\n']);
        bytes.extend(format!("h.example.com ssh-ed25519 {KEY_B}\n").into_bytes());
        std::fs::write(&good, bytes).unwrap();
        let entries = read_known_hosts(&[folder.join("missing"), good.clone()]).unwrap();
        assert_eq!(entries.len(), 2, "a missing file is empty, the rest is read");
        // a folder where a file should be: reading fails, and that is an error, never "unknown"
        let failure = read_known_hosts(&[good, folder.clone()]).unwrap_err();
        assert_eq!(failure.0, folder);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_revoked_key_in_any_file_and_a_match_in_any_file_decide_together() {
        let entries = parse_known_hosts(&format!(
            "h.example.com ssh-ed25519 {KEY_A}\n@revoked h.example.com ssh-ed25519 {KEY_B}\nother ssh-ed25519 {KEY_B}\n"
        ));
        assert_eq!(check_host_key(&entries, "h.example.com", 22, "ssh-ed25519", &key(KEY_A)), HostKeyCheck::Trusted);
        assert_eq!(check_host_key(&entries, "h.example.com", 22, "ssh-ed25519", &key(KEY_B)), HostKeyCheck::Revoked);
    }

    #[test]
    fn security_keys_and_certificates_are_recognised() {
        let folder = temp_folder("keys");
        // the public file names the type
        let sk = folder.join("id_sk");
        std::fs::write(&sk, "private").unwrap();
        std::fs::write(folder.join("id_sk.pub"), "sk-ssh-ed25519@openssh.com AAAA comment\n").unwrap();
        assert!(is_security_key(&sk));
        let plain = folder.join("id_plain");
        std::fs::write(&plain, "private").unwrap();
        std::fs::write(folder.join("id_plain.pub"), "ssh-ed25519 AAAA comment\n").unwrap();
        // a comment of other bytes hides nothing
        std::fs::write(folder.join("id_odd.pub"), b"sk-ssh-ed25519@openssh.com AAAA j\xf6rg\n").unwrap();
        assert!(is_security_key(&folder.join("id_odd")));
        assert!(!is_security_key(&plain));
        // without a .pub file the type is read from the private file's own public part
        let mut blob = Vec::new();
        let mut put = |bytes: &[u8]| {
            blob.extend((bytes.len() as u32).to_be_bytes());
            blob.extend(bytes);
        };
        let mut public = Vec::new();
        public.extend(("sk-ssh-ed25519@openssh.com".len() as u32).to_be_bytes());
        public.extend(b"sk-ssh-ed25519@openssh.com");
        let mut file = b"openssh-key-v1\0".to_vec();
        put(b"none");
        put(b"none");
        put(b"");
        file.extend(&blob);
        file.extend(1u32.to_be_bytes());
        file.extend((public.len() as u32).to_be_bytes());
        file.extend(&public);
        let text = format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n",
            STANDARD.encode(&file)
        );
        let bare = folder.join("id_bare");
        std::fs::write(&bare, text).unwrap();
        assert_eq!(key_type_of_file(&bare).as_deref(), Some("sk-ssh-ed25519@openssh.com"));
        assert!(is_security_key(&bare));
        // a certificate next to a key
        assert!(certificate_next_to(&plain).is_none());
        std::fs::write(folder.join("id_plain-cert.pub"), "x").unwrap();
        assert_eq!(certificate_next_to(&plain), Some(folder.join("id_plain-cert.pub")));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// `ssh -G -F <file> <host>` as a map from the lower-case keyword to its lines. Nothing but the given file is read
    /// (`-F` skips the system file) and nothing is connected to.
    fn ssh_g(ssh: &Path, file: &Path, destination: &str) -> HashMap<String, Vec<String>> {
        let output =
            std::process::Command::new(ssh).args(["-G", "-F"]).arg(file).arg(destination).output().expect("run ssh -G");
        assert!(output.status.success(), "ssh -G: {}", String::from_utf8_lossy(&output.stderr));
        let mut found: HashMap<String, Vec<String>> = HashMap::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if let Some((key, value)) = line.split_once(' ') {
                found.entry(key.to_string()).or_default().push(value.trim().to_string());
            }
        }
        found
    }

    /// Compares what the parser resolves with what OpenSSH itself resolves for the same file (the oracle). Skipped where
    /// there is no `ssh` program. Only values the file sets explicitly are compared (the defaults depend on the machine).
    #[test]
    fn the_resolution_matches_ssh_dash_g() {
        let Some(ssh) = crate::index_tests::common::no_ssh::real_ssh() else {
            println!("SKIPPED: no ssh program");
            return;
        };
        let folder = std::env::temp_dir().join(format!("simplegit-sshg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let slash = |path: &Path| path.to_string_lossy().replace('\\', "/");
        let base = slash(&folder);
        // (Include is covered by the in-memory tests: Windows' OpenSSH refuses an included file whose ACL it does not
        // like, and Git's ssh does not understand drive paths in Include.)
        let text = "Host web1\n  User fromfirst\nHost web*\n  IdentityFile \"%BASE%/keys/web-%h\"\n\
                    Host alias\n  HostName real-%h.example.com\n  User deploy\n  Port 2222\n  HostKeyAlias key-of-%n\n  \
                    StrictHostKeyChecking yes\n  UserKnownHostsFile \"%BASE%/kh dir/known\" %BASE%/%h.hosts\n\
                    Match host real-alias.example.com user deploy\n  IdentityFile '%BASE%/keys/m-%r'\n\
                    Match originalhost alias\n  IdentitiesOnly yes\n\
                    Host web?\n  Port 2201\nHost web*\n  Port 2200\n  User webuser\n\
                    Host *.example.com !secret.example.com\n  User team\n  IdentityFile %BASE%/keys/team\n\
                    Host *\n  IdentityFile %BASE%/keys/all-%p\n"
            .replace("%BASE%", &base);
        let config = folder.join("config");
        std::fs::write(&config, &text).unwrap();
        std::fs::write(folder.join("empty"), "").unwrap();
        let local = ssh_g(&ssh, &folder.join("empty"), "anyhost").get("user").and_then(|v| v.first().cloned()).unwrap();

        let files = DiskFiles;
        for destination in ["alias", "me@alias", "web1", "web22", "plain", "a.example.com", "secret.example.com"] {
            let (typed_user, host) = match destination.split_once('@') {
                Some((user, host)) => (Some(user), host),
                None => (None, destination),
            };
            let ours = resolve(&Context {
                home: Some(&folder),
                host,
                user: typed_user,
                local_user: &local,
                user_config: Some(config.clone()),
                system_config: None,
                files: &files,
            })
            .unwrap();
            let theirs = ssh_g(&ssh, &config, destination);
            let one = |key: &str| theirs.get(key).and_then(|v| v.first()).cloned().unwrap_or_default();
            let same = |text: &str| text.replace('\\', "/");
            let who = format!("{destination}: ");
            assert_eq!(ours.host_name.clone().unwrap_or_else(|| host.to_string()), one("hostname"), "{who}hostname");
            assert_eq!(
                ours.user.clone().or_else(|| typed_user.map(str::to_string)).unwrap_or_else(|| local.clone()),
                one("user"),
                "{who}user"
            );
            assert_eq!(ours.port.unwrap_or(22).to_string(), one("port"), "{who}port");
            if ours.host_key_alias.is_some() {
                assert_eq!(ours.host_key_alias.clone().unwrap(), one("hostkeyalias"), "{who}hostkeyalias");
            }
            assert_eq!(ours.identities_only, one("identitiesonly") == "yes", "{who}identitiesonly");
            if ours.identity_configured {
                let ours_files: Vec<String> = ours.identity_files.iter().map(|p| same(&p.to_string_lossy())).collect();
                // `ssh -G` prints the tokens of IdentityFile as written: expand them as ssh does when it connects
                let expand = |text: &str| {
                    text.replace("%h", &one("hostname"))
                        .replace("%r", &one("user"))
                        .replace("%p", &one("port"))
                        .replace("%n", host)
                };
                let their_files: Vec<String> =
                    theirs.get("identityfile").cloned().unwrap_or_default().iter().map(|p| same(&expand(p))).collect();
                assert_eq!(ours_files, their_files, "{who}identityfile");
            }
            if let Some(files) = &ours.user_known_hosts_files {
                let joined: Vec<String> = files.iter().map(|p| same(&p.to_string_lossy())).collect();
                assert_eq!(same(&joined.join(" ")), same(&one("userknownhostsfile")), "{who}userknownhostsfile");
            }
            if ours.strict == Strict::Yes {
                assert_eq!(one("stricthostkeychecking"), "true", "{who}stricthostkeychecking");
            }
        }
        let _ = std::fs::remove_dir_all(&folder);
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
