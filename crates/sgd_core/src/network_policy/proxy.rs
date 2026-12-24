//! Which proxy a connection uses, read as Git reads it (`http.c`, `urlmatch.c`, `connect.c`) and libcurl's `no_proxy`.
//! libgit2 is given the answer and never looks for a proxy by itself: it reads fewer of the settings, and where it cannot
//! use a value it may connect directly.
//!
//! **A proxy that is set and cannot be used is a refusal that names the setting, never a direct connection**: that would
//! show the address, and perhaps a sign-in, to a network the person wanted to avoid.
//!
//! Differences from Git: a SOCKS proxy is refused (Git's libcurl speaks SOCKS), so is an address without a host
//! (`http://`, which Git takes for "no proxy"), a host name with characters outside `A-Z a-z 0-9 . _ -` (WinHTTP reads
//! some of them as a list of proxies and then uses none), and the program of `core.gitProxy` / `GIT_PROXY_COMMAND`. On
//! Windows, so is any proxy for a server on this computer (see `is_this_computer`).

use super::url_settings::fitting;
use crate::Git;
use crate::config_value::{self, Choose, Read, Setting};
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

/// A proxy setting as it was found: its name, and its value (looked at only when this is the one that counts).
struct Found {
    setting: String,
    value: Read<String>,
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
            && later.value.as_deref() != Ok("")
            && !excepted()?
        {
            return Ok(ProxyChoice::DirectWithoutRedirect(later.setting));
        }
        return Ok(ProxyChoice::Direct);
    };
    let value = value.refused()?;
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
    let host = crate::transport::Url::parse(url).map(|parsed| parsed.host).unwrap_or_default();
    if cfg!(windows) && is_this_computer(&host) {
        return Err(refused(
            setting.clone(),
            format!(
                "The proxy {} (set by {setting}) can't be used for {host}: Windows contacts a server on this computer \
                 directly, without the proxy. Nothing was sent. To connect without a proxy, name the host in the \
                 variable no_proxy.",
                shown(&value)
            ),
        ));
    }
    Ok(ProxyChoice::Url(address))
}

impl Found {
    /// The last of `settings`. One without a value is an error wherever it is, as in Git.
    fn last_of(settings: Vec<Setting>) -> Read<Option<Found>> {
        for setting in &settings {
            setting.bytes()?;
        }
        Ok(settings.last().map(|last| Found { setting: last.name.clone(), value: last.text().map(String::from) }))
    }
}

/// `remote.<name>.proxy`, the last one. (Without a value it is refused earlier, by `check_values_present`, and here.)
fn remote_proxy(config: &Config, remote: &str) -> Result<Option<Found>> {
    config_value::all(config, &format!("remote.{remote}.proxy")).and_then(Found::last_of).refused()
}

/// The `http.proxy` or `http.<url>.proxy` for `url`: the closest one, and of two that are equally close the last.
fn http_proxy(config: &Config, url: &str) -> Result<Option<Found>> {
    let settings = config_value::settings(config, "http", "proxy").refused()?;
    Found::last_of(fitting(settings, url)).refused()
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
        if let Some(value) = config_value::variable(git, name).transpose() {
            return Ok(Some(Found { setting: name.to_string(), value }));
        }
    }
    Ok(None)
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

/// Whether `host` names this computer, so that WinHTTP may pass a proxy by. A fetch from `127.0.0.1` with a proxy set went
/// to the server directly. Microsoft documents that for WinINet, for `localhost`, `loopback`, `127.0.0.1` and `[::1]`; its
/// page on WinHTTP's proxies says nothing about it. So everything that is written as an address of this computer counts:
/// a refusal too many is seen, a direct connection is not.
fn is_this_computer(host: &str) -> bool {
    use std::net::{IpAddr, Ipv4Addr};
    let host = String::from_utf8_lossy(&decode(host)).to_ascii_lowercase();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let bare = bare.split('%').next().unwrap_or(bare);
    let name = bare.trim_end_matches('.');
    if matches!(name, "localhost" | "loopback") || name.ends_with(".localhost") {
        return true;
    }
    let address = name.parse::<IpAddr>().ok().or_else(|| short_address(name).map(|n| Ipv4Addr::from(n).into()));
    address.is_some_and(|address| {
        let address = address.to_canonical();
        address.is_loopback() || address.is_unspecified()
    })
}

/// An IPv4 address in the forms of `inet_aton` (`127.1`, `0x7f000001`, `0177.0.0.1`), which Windows reads too.
fn short_address(name: &str) -> Option<u32> {
    let number = |part: &str| match part.strip_prefix("0x") {
        Some("") => Some(0),
        Some(digits) => u32::from_str_radix(digits, 16).ok(),
        None if part.len() > 1 && part.starts_with('0') => u32::from_str_radix(part, 8).ok(),
        None => part.parse().ok(),
    };
    let parts = name.split('.').map(number).collect::<Option<Vec<u32>>>()?;
    let (last, first) = parts.split_last()?;
    if first.len() > 3 || first.iter().any(|part| *part > 255) || u64::from(*last) >> (32 - 8 * first.len()) != 0 {
        return None;
    }
    Some(first.iter().enumerate().fold(*last, |sum, (at, part)| sum | part << (24 - 8 * at)))
}

/// Whether `no_proxy` (before `NO_PROXY`) names `host`.
fn excepted(git: &Git, host: &str) -> Result<bool> {
    for name in ["no_proxy", "NO_PROXY"] {
        if let Some(list) = config_value::variable(git, name).refused()? {
            return Ok(named_in(&list, host));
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
    if let Some(program) = git.variable_os("GIT_PROXY_COMMAND") {
        return if program.is_empty() { Ok(()) } else { refuse("GIT_PROXY_COMMAND") };
    }
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    // Git compares with the host as the address has it, with its port
    let host = rest.split('/').next().unwrap_or("").as_bytes();
    for found in config_value::all(config, "core.gitProxy").refused()? {
        let value = found.bytes().refused()?;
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
    fn an_address_of_this_computer_is_known_however_it_is_written() {
        #[rustfmt::skip]
        let own = [
            "localhost", "LocalHost.", "loopback", "a.localhost", "127.0.0.1", "127.0.0.1.", "127.9.8.7", "[::1]", "::1", "[::]",
            "0.0.0.0", "[::ffff:127.0.0.1]", "127.1", "2130706433", "0x7f000001", "0x7F.1", "0177.0.0.1", "0", "%3127.0.0.1",
        ];
        for host in own {
            assert!(is_this_computer(host), "{host}");
        }
        for host in [
            "git.example.com",
            "localhost.example.com",
            "mylocalhost",
            "10.0.0.1",
            "128.0.0.1",
            "[2001:db8::1]",
            "127.0.0.1.example.com",
            "1.127",
            "127.256.0.1",
            "1.2.3.4.5",
            "",
            ".",
        ] {
            assert!(!is_this_computer(host), "{host}");
        }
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
}
