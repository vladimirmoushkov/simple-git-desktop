//! The SSH side of the built-in network engine that is app code and not libgit2: the `ssh_config` subset, the
//! known_hosts files and the key files. libssh2 (through libgit2) does the connection; it reads neither `ssh_config` nor
//! any known_hosts file but `~/.ssh/known_hosts`, so this module decides the user, port, host name, key files and
//! whether a host key may be trusted, and refuses what needs OpenSSH before a connection is made.
//!
//! What is read, as OpenSSH reads it (`ssh -G` is the oracle in the tests): the user's `~/.ssh/config`, then the
//! system-wide file (`/etc/ssh/ssh_config`, `%ProgramData%\ssh\ssh_config`); `Host` blocks (`*`, `?`, `!`),
//! `Match all|host|originalhost|user|localuser` (evaluated against the host name and user known at that line, the user
//! falling back to the local one), `Include` (patterns in every part of the path, `~`, tokens); quotes and backslash
//! escapes; tokens (`%h %n %p %r %u %d %k %L %l %C %%`) in `HostName`, `IdentityFile`, `UserKnownHostsFile`,
//! `GlobalKnownHostsFile` and `Include`; `HostName`, `User`, `Port`, `IdentityFile`, `IdentitiesOnly`,
//! `UserKnownHostsFile`, `GlobalKnownHostsFile`, `HostKeyAlias` and `StrictHostKeyChecking`. The first value wins and
//! `IdentityFile` accumulates. What needs OpenSSH or another program is refused by name, and only when it applies to
//! the host: `ProxyJump`, `ProxyCommand`, `Match exec|canonical|final|tagged|localnetwork`, `CertificateFile`,
//! `PKCS11Provider`, `SecurityKeyProvider`, `CanonicalizeHostname`, `IdentityAgent` (`none` or a socket other than
//! `SSH_AUTH_SOCK`), `RevokedHostKeys` and `KnownHostsCommand`.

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
    /// The entries of `dir` (files and folders), by name.
    fn list(&self, dir: &Path) -> Vec<PathBuf>;
    fn is_dir(&self, path: &Path) -> bool;
}

pub(crate) struct DiskFiles;

impl FileSource for DiskFiles {
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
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
/// an argument ends the line.
fn tokens(line: &str) -> Vec<String> {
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
    out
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
            apply_file(&text, context, &mut state, true, 0, base.as_deref())?;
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

fn apply_file(
    text: &str,
    context: &Context<'_>,
    state: &mut State,
    parent_active: bool,
    depth: usize,
    base: Option<&Path>,
) -> Result<()> {
    let mut active = parent_active;
    for line in text.lines() {
        let parts = tokens(line);
        let Some(keyword) = parts.first() else { continue };
        let args = &parts[1..];
        let key = keyword.to_ascii_lowercase();
        match key.as_str() {
            "host" => active = parent_active && pattern_list(args, context.host),
            "match" => active = parent_active && matches_block(args, context, state)?,
            "include" if active && depth < 16 => {
                for pattern in args {
                    refuse_not_text("Include", pattern, context.host)?;
                    for path in include_files(pattern, context, base) {
                        if let Some(included) = context.files.read(&path) {
                            // OpenSSH resolves every relative `Include` from `~/.ssh` (user file) or `/etc/ssh` (system
                            // file), also inside an included file: the base never changes.
                            apply_file(&included, context, state, active, depth + 1, base)?;
                        }
                    }
                }
            }
            _ if !active => {}
            "hostname" if state.host_name.is_none() => state.host_name = args.first().cloned(),
            "user" if state.user.is_none() => state.user = args.first().cloned(),
            "port" if state.port.is_none() => state.port = args.first().and_then(|port| port.parse().ok()),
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
            if matches!(component, std::path::Component::Normal(_)) && part.contains(['*', '?']) {
                for entry in context.files.list(candidate) {
                    let name = entry.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if wildcard(&part, name, false) && (last || context.files.is_dir(&entry)) {
                        next.push(entry);
                    }
                }
            } else {
                next.push(candidate.join(component.as_os_str()));
            }
        }
        candidates = next;
    }
    candidates.sort();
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

    fn ssh_program() -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .flat_map(|dir| [dir.join("ssh.exe"), dir.join("ssh")])
            .find(|candidate| candidate.is_file())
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
        let Some(ssh) = ssh_program() else {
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
