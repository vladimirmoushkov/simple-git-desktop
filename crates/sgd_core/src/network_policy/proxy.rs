//! Which proxy a connection uses, read as Git reads it (`http.c`, `urlmatch.c`, `connect.c`) and libcurl's `no_proxy`.
//! libgit2 is given the answer and never looks for a proxy by itself: it reads fewer of the settings, and where it cannot
//! use a value it may connect directly.
//!
//! **A proxy that is set and cannot be used is a refusal that names the setting, never a direct connection**: that would
//! show the address, and perhaps a sign-in, to a network the person wanted to avoid.
//!
//! Differences from Git: a SOCKS proxy is refused (Git's libcurl speaks SOCKS), so is an address without a host
//! (`http://`, which Git takes for "no proxy"), a host name with characters outside `A-Z a-z 0-9 . _ -` (WinHTTP reads
//! some of them as a list of proxies and then uses none), an http address behind a proxy outside Windows (see `proxy_for`),
//! and the program of `core.gitProxy` / `GIT_PROXY_COMMAND`.

use crate::Git;
use crate::network_error::refused;
use anyhow::Result;
use git2::Config;

/// What an operation does with the proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProxyChoice {
    /// The server is contacted directly: no proxy is set for it.
    Direct,
    /// As `Direct`, for an http address, but https addresses have a proxy, from the variable named here. libcurl would use
    /// it when the server redirects to https; libgit2 cannot change the proxy on the way, so it follows no redirect.
    DirectWithoutRedirect(String),
    /// The proxy's address, complete (scheme, port) and with every special character of the sign-in encoded.
    Url(String),
}

/// A proxy setting as it was found: its name, and its value when that is text.
struct Found {
    setting: String,
    value: Option<String>,
}

/// The proxy for a connection to `url` that belongs to the remote `remote`: `remote.<name>.proxy`, else the closest
/// `http.<url>.proxy` or `http.proxy`, else the variables; `no_proxy` counts for all of them.
pub(crate) fn proxy_for(git: &Git, config: &Config, url: &str, remote: &str) -> Result<ProxyChoice> {
    let scheme = url.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase()).unwrap_or_default();
    match scheme.as_str() {
        "http" | "https" => {}
        "git" => return check_git_proxy_program(git, config, url).map(|()| ProxyChoice::Direct),
        _ => return Ok(ProxyChoice::Direct),
    }
    // (read first, as Git does: `http.proxy` without a value is an error even when the remote has a proxy of its own)
    let general = http_proxy(config, url)?;
    let found = match remote_proxy(config, remote)?.or(general) {
        Some(found) => Some(found),
        None => proxy_of_the_environment(git, scheme == "https")?,
    };
    let excepted = || excepted(git, &crate::transport::Url::parse(url).map(|parsed| parsed.host).unwrap_or_default());
    let Some(Found { setting, value }) = found else {
        if scheme == "http"
            && let Some(later) = proxy_of_the_environment(git, true)?
            && later.value.as_deref() != Some("")
            && !excepted()?
        {
            return Ok(ProxyChoice::DirectWithoutRedirect(later.setting));
        }
        return Ok(ProxyChoice::Direct);
    };
    let Some(value) = value else {
        return Err(refused(
            setting.clone(),
            format!(
                "The proxy set by {setting} can't be read: the value is not UTF-8 text. Nothing was sent. Correct the \
                 setting, or remove it."
            ),
        ));
    };
    if value.is_empty() {
        return Ok(ProxyChoice::Direct);
    }
    let refuse = |reason: &str| {
        refused(
            setting.clone(),
            format!(
                "The proxy {} (set by {setting}) can't be used: {reason}. Nothing was sent. Correct the setting, or \
                 remove it.",
                shown(&value)
            ),
        )
    };
    let parts = split(&value).map_err(refuse)?;
    if excepted()? {
        return Ok(ProxyChoice::Direct);
    }
    let address = usable(&parts).map_err(refuse)?;
    // libgit2's own HTTP client (everywhere but Windows) uses a proxy for https only. For http it connects to the server
    // itself, and writes the proxy's sign-in into that request. To be lifted with the patch of `httpclient.c`.
    if cfg!(not(windows)) && scheme == "http" {
        return Err(refuse(
            "for http addresses Simple Git Desktop can't use a proxy on this system yet, only for https",
        ));
    }
    Ok(ProxyChoice::Url(address))
}

fn unreadable_configuration(error: git2::Error) -> anyhow::Error {
    crate::process::git_error(format!("fatal: the proxy settings can't be read: {}", error.message()), 128)
}

fn missing_value(name: &str) -> anyhow::Error {
    refused(
        name.to_string(),
        format!("fatal: missing value for '{name}'. Give the setting a value, or remove it from the configuration."),
    )
}

/// `remote.<name>.proxy`, the last one. (Without a value it is refused earlier, by `check_values_present`, and here.)
fn remote_proxy(config: &Config, remote: &str) -> Result<Option<Found>> {
    let wanted = format!("remote.{remote}.proxy");
    let mut found = None;
    let mut entries = config.entries(Some("^remote\\.")).map_err(unreadable_configuration)?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(unreadable_configuration)?;
        if entry.name_bytes() != wanted.as_bytes() {
            continue;
        }
        if !entry.has_value() {
            return Err(missing_value(&wanted));
        }
        let value = std::str::from_utf8(entry.value_bytes()).ok().map(String::from);
        found = Some(Found { setting: wanted.clone(), value });
    }
    Ok(found)
}

/// The `http.proxy` or `http.<url>.proxy` for `url`: the closest one, and of two that are equally close the last.
fn http_proxy(config: &Config, url: &str) -> Result<Option<Found>> {
    let target = Address::parse(url.as_bytes(), false);
    let mut best: Option<(Closeness, Found)> = None;
    let mut entries = config.entries(Some("^http\\.")).map_err(unreadable_configuration)?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(unreadable_configuration)?;
        let name = entry.name_bytes();
        let closeness = if name == b"http.proxy" {
            Closeness::default()
        } else {
            let Some(pattern) = name.strip_prefix(b"http.").and_then(|rest| rest.strip_suffix(b".proxy")) else {
                continue;
            };
            let matched = target
                .as_ref()
                .and_then(|target| Address::parse(pattern, true).and_then(|pattern| pattern.closeness(target)));
            let Some(closeness) = matched else { continue };
            closeness
        };
        if best.as_ref().is_some_and(|(known, _)| *known > closeness) {
            continue;
        }
        let setting = match String::from_utf8_lossy(name).strip_prefix("http.").and_then(|r| r.strip_suffix(".proxy")) {
            Some(pattern) => format!("http.{}.proxy", crate::network_conn::anonymize_url(pattern)),
            None => "http.proxy".to_string(),
        };
        if !entry.has_value() {
            return Err(missing_value(&setting));
        }
        let value = std::str::from_utf8(entry.value_bytes()).ok().map(String::from);
        best = Some((closeness, Found { setting, value }));
    }
    Ok(best.map(|(_, found)| found))
}

/// The variables Git reads: for https `https_proxy` before `HTTPS_PROXY`; for http only `http_proxy` (a web server sets
/// `HTTP_PROXY` from a request's header); then `all_proxy` before `ALL_PROXY`. An empty one counts: no proxy.
fn proxy_of_the_environment(git: &Git, encrypted: bool) -> Result<Option<Found>> {
    let names: &[&str] = if encrypted {
        &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
    } else {
        &["http_proxy", "all_proxy", "ALL_PROXY"]
    };
    for name in names {
        match variable(git, name) {
            Variable::Unset => {}
            Variable::Text(value) => return Ok(Some(Found { setting: name.to_string(), value: Some(value) })),
            Variable::Unreadable => return Ok(Some(Found { setting: name.to_string(), value: None })),
        }
    }
    Ok(None)
}

enum Variable {
    Unset,
    Text(String),
    Unreadable,
}

/// `Git::variable` says "not set" for a value that is not UTF-8.
fn variable(git: &Git, name: &str) -> Variable {
    match git.variable(name) {
        Some(value) => Variable::Text(value),
        None if std::env::var_os(name).is_some() => Variable::Unreadable,
        None => Variable::Unset,
    }
}

/// A proxy's address in parts, as Git splits it (`credential_from_url`).
struct Parts<'a> {
    scheme: &'a str,
    /// The user name and the password, decoded.
    sign_in: Option<(Vec<u8>, Option<Vec<u8>>)>,
    /// As written.
    host_and_port: &'a str,
}

/// Splits a value; an error for what Git does not accept either.
fn split(value: &str) -> std::result::Result<Parts<'_>, &'static str> {
    let (scheme, rest) = value.split_once("://").unwrap_or(("http", value));
    let known = ["http", "https", "socks", "socks4", "socks4a", "socks5", "socks5h"];
    if !known.contains(&scheme) {
        return Err("Simple Git Desktop supports http and https proxies");
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if rest[end..].contains(|c| c != '/') {
        return Err("the address of a proxy has no path");
    }
    let authority = &rest[..end];
    let (sign_in, host_and_port) = match authority.split_once('@') {
        Some((sign_in, host)) => {
            let (user, password) = match sign_in.split_once(':') {
                Some((user, password)) => (user, Some(password)),
                None => (sign_in, None),
            };
            (Some((decode(user), password.map(decode))), host)
        }
        None => (None, authority),
    };
    if host_and_port.contains('@') {
        return Err("write an @ in the user name or the password as %40");
    }
    Ok(Parts { scheme, sign_in, host_and_port })
}

/// The complete address for libgit2, or why the engine cannot use this proxy.
fn usable(parts: &Parts<'_>) -> std::result::Result<String, &'static str> {
    if parts.scheme.starts_with("socks") {
        return Err("Simple Git Desktop supports http and https proxies, not SOCKS");
    }
    // Not tested on Windows. WinHTTP's documentation has no proxy that is itself reached over TLS, and what it does with
    // such an address was never seen, so nothing is sent.
    if cfg!(windows) && parts.scheme == "https" {
        return Err("a proxy that is reached over https is not supported on Windows");
    }
    let decoded = String::from_utf8(decode(parts.host_and_port)).map_err(|_| "its host name is not valid")?;
    let (host, port) = match decoded.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once(']').ok_or("its host name is not valid")?;
            host.parse::<std::net::Ipv6Addr>().map_err(|_| "its host name is not valid")?;
            let port =
                if port.is_empty() { None } else { Some(port.strip_prefix(':').ok_or("its port is not valid")?) };
            (format!("[{host}]"), port)
        }
        None => {
            let (host, port) = match decoded.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (decoded.as_str(), None),
            };
            if host.is_empty() {
                return Err("it has no host name");
            }
            if !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
                return Err("its host name is not valid");
            }
            (host.to_string(), port)
        }
    };
    let port = match port {
        // libcurl's defaults, not those of a web server
        None if parts.scheme == "https" => 443,
        None => 1080,
        Some(port) if port.bytes().all(|b| b.is_ascii_digit()) => {
            port.parse::<u16>().ok().filter(|port| *port != 0).ok_or("its port is not valid")?
        }
        Some(_) => return Err("its port is not valid"),
    };
    let sign_in = match &parts.sign_in {
        Some((user, password)) => {
            if user.iter().chain(password.iter().flatten()).any(|byte| byte.is_ascii_control()) {
                return Err("its user name or password has a control character");
            }
            match password {
                Some(password) => format!("{}:{}@", encode(user), encode(password)),
                None => format!("{}@", encode(user)),
            }
        }
        None => String::new(),
    };
    Ok(format!("{}://{sign_in}{host}:{port}", parts.scheme))
}

/// A proxy's address for a message: without the sign-in, and with nothing that could change the line.
fn shown(value: &str) -> String {
    let scheme = value.find("://").map_or(0, |at| at + 3);
    let from = value.rfind('@').map_or(scheme, |at| at + 1).max(scheme);
    format!("{}{}", &value[..scheme], &value[from..]).escape_debug().to_string()
}

fn encode(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            text.push(*byte as char);
        } else {
            text.push_str(&format!("%{byte:02X}"));
        }
    }
    text
}

fn hex_pair(bytes: &[u8]) -> Option<u8> {
    let digit = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    Some(digit(*bytes.first()?)? * 16 + digit(*bytes.get(1)?)?)
}

fn decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match (bytes[at], hex_pair(&bytes[at + 1..])) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

/// Whether `no_proxy` (before `NO_PROXY`) names `host`.
fn excepted(git: &Git, host: &str) -> Result<bool> {
    for name in ["no_proxy", "NO_PROXY"] {
        match variable(git, name) {
            Variable::Unset => {}
            Variable::Text(list) => return Ok(named_in(&list, host)),
            Variable::Unreadable => {
                return Err(refused(
                    name,
                    format!(
                        "The variable {name} can't be read: it is not UTF-8 text, so it is not known whether this \
                         address uses the proxy. Nothing was sent. Correct the variable, or unset it."
                    ),
                ));
            }
        }
    }
    Ok(false)
}

/// libcurl's `no_proxy` (8.x): `*` alone, or a list with commas. A name stands for itself and the names below it, with or
/// without a dot before it; a number address only for itself or, as `10.0.0.0/8`, for a range. A port matches nothing.
fn named_in(list: &str, host: &str) -> bool {
    if list == "*" {
        return true;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let address = bare.parse::<std::net::IpAddr>().ok();
    let host = bare.strip_suffix('.').unwrap_or(bare).to_ascii_lowercase();
    list.split(',').map(|name| name.trim_matches([' ', '\t'])).filter(|name| !name.is_empty()).any(|name| match address
    {
        Some(address) => holds(name, address),
        None => {
            let name = name.strip_suffix('.').unwrap_or(name);
            let name = name.strip_prefix('.').unwrap_or(name).to_ascii_lowercase();
            !name.is_empty()
                && host.strip_suffix(&name).is_some_and(|before| before.is_empty() || before.ends_with('.'))
        }
    })
}

/// Whether the address or range `name` holds `address`.
fn holds(name: &str, address: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    let (network, bits) = match name.split_once('/') {
        Some((network, bits)) => match bits.parse::<u32>() {
            Ok(bits) => (network, Some(bits)),
            Err(_) => return false,
        },
        // (a dot before a number address is not left out for it)
        None => (name, None),
    };
    let same = |left: u128, right: u128, width: u32| {
        let bits = bits.unwrap_or(width);
        bits <= width && (bits == 0 || (left ^ right) >> (width - bits) == 0)
    };
    match (network.parse::<IpAddr>(), address) {
        (Ok(IpAddr::V4(network)), IpAddr::V4(address)) => {
            same(u32::from(network).into(), u32::from(address).into(), 32)
        }
        (Ok(IpAddr::V6(network)), IpAddr::V6(address)) => same(network.into(), address.into(), 128),
        _ => false,
    }
}

/// How well an `http.<url>` fits, in Git's order: the length of the host as written, then of the path, then whether it
/// names the user. The plain `http.proxy` fits least.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Closeness {
    host: usize,
    path: usize,
    user: bool,
}

/// An address in the normal form of Git's `url_normalize`.
struct Address {
    scheme: Vec<u8>,
    user: Option<Vec<u8>>,
    host: Vec<u8>,
    /// Without zeros in front; None for the scheme's own.
    port: Option<Vec<u8>>,
    /// Always with a `/` in front; the query is part of it.
    path: Vec<u8>,
}

impl Address {
    /// None for what Git does not take for an address: such a setting is never used.
    fn parse(text: &[u8], pattern: bool) -> Option<Address> {
        let at = text.windows(3).position(|part| part == b"://")?;
        let scheme = text[..at].to_ascii_lowercase();
        if !scheme.first()?.is_ascii_alphabetic()
            || !scheme.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
        {
            return None;
        }
        let rest = &text[at + 3..];
        let end = rest.iter().position(|c| matches!(c, b'/' | b'?' | b'#')).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        let (user, host_and_port) = match authority.iter().position(|c| *c == b'@') {
            Some(at) => {
                let user = authority[..at].split(|c| *c == b':').next().unwrap_or_default();
                (Some(normal_escapes(user, b"")?), &authority[at + 1..])
            }
            None => (None, authority),
        };
        let colon =
            host_and_port.iter().rposition(|c| matches!(c, b':' | b']')).filter(|at| host_and_port[*at] == b':');
        let (host, port) = match colon {
            Some(at) => (&host_and_port[..at], Some(&host_and_port[at + 1..])),
            None => (host_and_port, None),
        };
        let allowed = |c: &u8| {
            c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'[' | b':' | b']') || (pattern && *c == b'*')
        };
        if host.is_empty() || !host.iter().all(allowed) {
            return None;
        }
        let port = match port {
            None | Some(b"") => None,
            Some(digits) => {
                let number = std::str::from_utf8(digits).ok()?;
                if !number.bytes().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                let number: u16 = number.parse().ok().filter(|number| *number != 0)?;
                let default = match scheme.as_slice() {
                    b"http" => 80,
                    b"https" => 443,
                    _ => 0,
                };
                (number != default).then(|| number.to_string().into_bytes())
            }
        };
        Some(Address { scheme, user, host: host.to_ascii_lowercase(), port, path: normal_path(path)? })
    }

    /// How well this pattern fits `target`; None when it does not.
    fn closeness(&self, target: &Address) -> Option<Closeness> {
        if self.scheme != target.scheme || self.port != target.port {
            return None;
        }
        if self.user.is_some() && self.user != target.user {
            return None;
        }
        let labels = |host: &[u8]| host.split(|c| *c == b'.').map(<[u8]>::to_vec).collect::<Vec<_>>();
        let (wanted, given) = (labels(&self.host), labels(&target.host));
        if wanted.len() != given.len() || !wanted.iter().zip(&given).all(|(w, g)| w == b"*" || w == g) {
            return None;
        }
        // a path fits as whole folders
        let prefix = self.path.strip_suffix(b"/").unwrap_or(&self.path);
        let rest = target.path.strip_prefix(prefix)?;
        if !rest.is_empty() && rest[0] != b'/' {
            return None;
        }
        Some(Closeness { host: self.host.len(), path: prefix.len() + 1, user: self.user.is_some() })
    }
}

/// Percent escapes in one form: only where they are needed, in capitals. None for a broken one.
fn normal_escapes(text: &[u8], keep: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let mut byte = text[at];
        let mut escaped = false;
        at += 1;
        if byte == b'%' {
            byte = hex_pair(&text[at..])?;
            at += 2;
            escaped = true;
        }
        let plain = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        let reserved = b":/?#[]@!$&'()*+,;=".contains(&byte);
        if plain || (!escaped && reserved) || (!escaped && keep.contains(&byte)) {
            out.push(byte);
        } else {
            out.extend_from_slice(format!("%{byte:02X}").as_bytes());
        }
    }
    Some(out)
}

/// The path with `.` and `..` resolved. None for a `#`, a broken escape, or a `..` above the top.
fn normal_path(text: &[u8]) -> Option<Vec<u8>> {
    if text.contains(&b'#') {
        return None;
    }
    let (path, query) = match text.iter().position(|c| *c == b'?') {
        Some(at) => text.split_at(at),
        None => (text, &b""[..]),
    };
    let path = path.strip_prefix(b"/").unwrap_or(path);
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut parts = path.split(|c| *c == b'/').peekable();
    while let Some(part) = parts.next() {
        let last = parts.peek().is_none();
        let part = normal_escapes(part, b"")?;
        match part.as_slice() {
            b"." | b".." => {
                if part.len() == 2 {
                    out.pop()?;
                }
                if last {
                    out.push(Vec::new());
                }
            }
            _ => out.push(part),
        }
    }
    let mut whole = vec![b'/'];
    whole.extend_from_slice(&out.join(&b'/'));
    whole.extend_from_slice(&normal_escapes(query, b"")?);
    Some(whole)
}

/// `git://` goes through the program of `GIT_PROXY_COMMAND`, else of the first `core.gitProxy` that fits the address. The
/// engine starts no program, so the setting is refused instead of passed by.
fn check_git_proxy_program(git: &Git, config: &Config, url: &str) -> Result<()> {
    let refuse = |setting: &str| {
        Err(refused(
            setting,
            format!(
                "{setting} names a program that connects to git:// addresses through a proxy. Simple Git Desktop starts \
                 no such program. Nothing was sent. Remove the setting, or use an https or SSH address."
            ),
        ))
    };
    match variable(git, "GIT_PROXY_COMMAND") {
        Variable::Unset => {}
        Variable::Text(program) if program.is_empty() => return Ok(()),
        Variable::Text(_) | Variable::Unreadable => return refuse("GIT_PROXY_COMMAND"),
    }
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    // Git compares with the host as the address has it, with its port
    let host = rest.split('/').next().unwrap_or("").as_bytes();
    let mut entries = config.entries(Some("^core\\.gitproxy$")).map_err(unreadable_configuration)?;
    while let Some(entry) = entries.next() {
        let entry = entry.map_err(unreadable_configuration)?;
        if !entry.has_value() {
            return Err(missing_value("core.gitProxy"));
        }
        let value = entry.value_bytes();
        let (program, domain) = match value.windows(5).position(|part| part == b" for ") {
            Some(at) => (&value[..at], Some(&value[at + 5..])),
            None => (value, None),
        };
        let fits = domain.is_none_or(|domain| {
            host.strip_suffix(domain).is_some_and(|before| before.is_empty() || before.ends_with(b"."))
        });
        if fits {
            return if program.is_empty() || program == b"none" { Ok(()) } else { refuse("core.gitProxy") };
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(value: &str) -> std::result::Result<String, &'static str> {
        split(value).and_then(|parts| usable(&parts))
    }

    #[test]
    fn a_proxy_address_is_completed_as_libcurl_completes_it() {
        assert_eq!(address("proxy.example.com").unwrap(), "http://proxy.example.com:1080");
        assert_eq!(address("http://proxy.example.com/").unwrap(), "http://proxy.example.com:1080");
        assert_eq!(address("http://proxy.example.com:080").unwrap(), "http://proxy.example.com:80");
        assert_eq!(address("http://[::1]:3128").unwrap(), "http://[::1]:3128");
        // the first colon ends the user name, and a sign-in reaches libgit2 with every special character encoded
        assert_eq!(address("http://ann:a:b%2Fc%40d@p:3128").unwrap(), "http://ann:a%3Ab%2Fc%40d@p:3128");
        assert_eq!(address("http://ann@p:3128").unwrap(), "http://ann@p:3128");
        if cfg!(windows) {
            assert!(address("https://proxy.example.com").is_err());
        } else {
            assert_eq!(address("https://proxy.example.com").unwrap(), "https://proxy.example.com:443");
        }
    }

    #[test]
    fn a_proxy_address_nobody_can_use_is_an_error() {
        #[rustfmt::skip]
        let values = [
            " http://p:1", "http://p:1 ", "  ", "HTTP://p:1", "ftp://p:1", "://p:1", "//p:1", "http://", "http://:1", "http://p:",
            "http://p:0", "http://p:65536", "http://p:+1", "http://p:1/x", "http://p:1?x", "http://p:1#x", "http://a@b@p:1",
            "http=p:1", "http:p:1", "http://a=b:1", "http://a;b:1", "http://a,b:1", "http://a b:1", "http://<local>:1",
            "http://*:1", "http://a%00b:1", "http://a%3Bb:1", "http://::1:1", "http://[::1", "http://[::1]x:1", "http://[x]:1",
            "http://u%0Ax:p@h:1", "http://u:p%0D@h:1", "http://pr\u{f8}xy:1", "socks5://p:1", "socks://p:1",
        ];
        for bad in values {
            assert!(address(bad).is_err(), "{bad:?}: {:?}", address(bad));
        }
    }

    #[test]
    fn a_message_never_shows_the_sign_in_of_a_proxy() {
        assert_eq!(shown("foo://ann:secret@p:1"), "foo://p:1");
        assert_eq!(shown("ann:sec@ret/@p:1"), "p:1");
        assert_eq!(shown("http://p\n:1"), "http://p\\n:1");
        assert_eq!(shown("a@b://c"), "a@b://c", "an @ before the scheme is not a sign-in");
        assert_eq!(shown(""), "");
    }

    #[test]
    fn no_proxy_names_hosts_as_libcurl_does() {
        for (list, host, expected) in [
            ("*", "example.com", true),
            ("x,*", "example.com", false),
            ("example.com", "example.com", true),
            ("example.com", "git.example.com", true),
            (".example.com", "git.example.com", true),
            (".example.com", "example.com", true),
            ("example.com", "badexample.com", false),
            ("git.example.com", "example.com", false),
            ("EXAMPLE.com", "Git.Example.Com", true),
            (" a , example.com ,,", "example.com", true),
            ("example.com.", "example.com", true),
            ("example.com", "example.com.", true),
            ("example.com:443", "example.com", false),
            (".", "example.com", false),
            ("", "example.com", false),
            ("10.0.0.0/8", "10.1.2.3", true),
            ("10.0.0.0/8", "11.1.2.3", false),
            ("10.0.0.0/33", "10.0.0.0", false),
            ("0.0.0.0/0", "10.0.0.0", true),
            ("1.2.3", "10.1.2.3", false),
            ("10.1.2.3", "10.1.2.3", true),
            ("::1", "[::1]", true),
            ("fe80::/10", "fe81::1", true),
            ("fe80::/10", "10.1.2.3", false),
        ] {
            assert_eq!(named_in(list, host), expected, "{list:?} {host}");
        }
    }

    #[test]
    fn an_address_pattern_fits_as_git_fits_it() {
        let fits = |pattern: &str, url: &str| {
            let target = Address::parse(url.as_bytes(), false).unwrap();
            Address::parse(pattern.as_bytes(), true).and_then(|pattern| pattern.closeness(&target))
        };
        for (pattern, url) in [
            ("https://example.com", "https://example.com/a/b.git"),
            ("https://example.com:443/", "https://EXAMPLE.com/a"),
            ("HTTPS://Example.com", "https://example.com:443"),
            ("https://example.com/a", "https://example.com/a"),
            ("https://example.com/a/", "https://example.com/a"),
            ("https://example.com/./b/../a", "https://ann:pw@example.com/a/x"),
            ("https://ann@example.com", "https://ann:pw@example.com/a"),
            ("https://*.example.com", "https://git.example.com/a"),
            ("https://[::1]:8443", "https://[::1]:8443/a"),
        ] {
            assert!(fits(pattern, url).is_some(), "{pattern} {url}");
        }
        for (pattern, url) in [
            ("http://example.com", "https://example.com/a"),
            ("https://example.com:8443", "https://example.com/a"),
            ("https://example.com/a", "https://example.com/ab"),
            ("https://example.com/A", "https://example.com/a"),
            ("https://bob@example.com", "https://ann@example.com/a"),
            ("https://*.example.com", "https://a.b.example.com/a"),
            ("https://*.example.com", "https://example.com/a"),
            ("https://example.com/../a", "https://example.com/a"),
            ("https://example.com/%zz", "https://example.com/%zz"),
            ("https://example.com/#a", "https://example.com/"),
            ("example.com", "https://example.com/"),
            ("https://", "https://example.com/"),
        ] {
            // (a target that is no address fits nothing)
            let fitted = Address::parse(url.as_bytes(), false).is_some().then(|| fits(pattern, url)).flatten();
            assert!(fitted.is_none(), "{pattern} {url}");
        }
        let of = |pattern: &str| fits(pattern, "https://ann@git.example.com/a/b").unwrap();
        assert!(of("https://git.example.com") > of("https://*.example.com/a"), "the host counts before the path");
        assert!(of("https://git.example.com/a") > of("https://ann@git.example.com"), "the path before the user");
        assert!(of("https://ann@git.example.com") > of("https://git.example.com"));
        assert!(of("https://*.example.com") > Closeness::default());
    }
}
