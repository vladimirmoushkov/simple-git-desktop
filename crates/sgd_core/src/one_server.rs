//! One check before every connection: the address names one server, whoever reads it.
//!
//! An address for http, https and git is read by the settings (`Url`: which `http.<url>.*` count, which sign-in is offered, what
//! the messages name) and by libgit2, which makes the connection. They have to mean the same scheme, host and port. Rather than
//! follow every reader into every corner, this accepts such an address only when the server's part is written so plainly that
//! there is nothing to disagree about, and refuses the rest before anything is sent.
//!
//! For ssh one reader says which server it is, `Address`: the person's ssh program, the settings, the questions and what is shown
//! all have it from there. Refused is what looks like another server than that one. libgit2 never sees the address itself: it
//! gets a new one, made from the parts (`check_built_in`).

use crate::network_error::refused;
use crate::network_ssh_address::{Address, is_ssh};
use crate::transport::Url;
use anyhow::Result;

/// The schemes that lead to a server, besides those of ssh.
const SCHEMES: [&str; 3] = ["http", "https", "git"];

/// Whether every reader finds the same server in `url`. True also for a folder and for an address no connection is made with.
pub(crate) fn names_one_server(url: &str) -> bool {
    if is_ssh(url) {
        // (one without a path, or with an option in it, is refused in Git's words where it is taken apart)
        return Address::taken_apart(url).map_or(true, |address| address.is_an_option())
            || Address::without_the_user(url).is_some();
    }
    let Some((scheme, rest)) = url.split_once("://") else { return true };
    let known = scheme.to_ascii_lowercase();
    if !SCHEMES.contains(&known.as_str()) {
        // (`host:a://b` and ` http://host` are the short kind for libgit2 and nothing for the settings; a folder and another
        // scheme are no server)
        return !scheme.contains(':') && scheme.trim() == scheme && !scheme.contains(char::is_control);
    }
    let authority = &rest[..rest.find('/').unwrap_or(rest.len())];
    if authority.contains(['?', '#', '\\']) || authority.contains(char::is_control) {
        return false;
    }
    let host_and_port = authority.rsplit_once('@').map_or(authority, |(_, behind)| behind);
    let Some((host, port)) = plain(host_and_port) else { return false };
    // the settings' reader
    Url::parse(url)
        .is_some_and(|read| read.scheme == known && read.host.eq_ignore_ascii_case(host) && read.port == port)
}

/// Refuses an address with more than one reading. The text repeats no part of it, which could be a password.
pub(crate) fn check(url: &str) -> Result<()> {
    if names_one_server(url) {
        return Ok(());
    }
    // (`https://`, `https://ann@/x`: nothing is there to be read in two ways)
    let server = url.split('/').nth(2).unwrap_or_default();
    if crate::transport::address_has_no_host(url) && !server.contains(['?', '#', '\\']) {
        return Err(crate::network_policy::no_host(url));
    }
    Err(refused(
        "remote URL",
        "An address whose server can be read in two ways is refused; nothing was sent. Look at the server's part of the address, \
         between :// and the next slash. In a user name or a password write ? as %3F, # as %23, \\ as %5C, / as %2F and @ as %40. \
         The name of the server has no % in it, and its port is at most 65535. For ssh, write host:a@b:c as ssh://host/~/a@b:c.",
    ))
}

/// Refuses an address made for libgit2's ssh connection unless it leads to this server and no other.
pub(crate) fn check_built_in(made: &str, user: Option<&str>, host: &str, port: u16) -> Result<()> {
    let is_long = made.contains("://");
    let name = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
    let is_plain = plain(&name).is_some_and(|(_, port)| port.is_none())
        // (in the short kind libgit2 ends the user at the first @)
        && (is_long || !user.is_some_and(|user| user.contains(['@', ':', '[', ']', '/'])));
    let is_read_back = || {
        Address::taken_apart(made).is_ok_and(|read| {
            let (its_user, its_host) = read.user_and_host();
            let its_port = read.port.as_deref().map_or(Some(22), |port| port.parse().ok());
            its_user == user && its_host == host.trim_matches(['[', ']']) && its_port == Some(port)
        })
    };
    if is_plain && is_read_back() {
        return Ok(());
    }
    Err(refused(
        "remote URL",
        "The built-in SSH connection can't take the user, the server or the port as this address or your ssh configuration names \
         them; nothing was sent. Your own ssh program may: set core.sshCommand to ssh.",
    ))
}

/// `host`, `host:22`, `[::1]` and `[::1]:22` with nothing but the characters of a name; None for anything else.
fn plain(text: &str) -> Option<(&str, Option<u16>)> {
    let (host, behind) = match text.starts_with('[') {
        true => text.split_at(text.find(']')? + 1),
        false => text.split_at(text.find(':').unwrap_or(text.len())),
    };
    let fits = match host.strip_prefix('[').and_then(|inner| inner.strip_suffix(']')) {
        Some(inner) => inner.contains(':') && inner.chars().all(|c| c.is_ascii_hexdigit() || ":.".contains(c)),
        None => !host.is_empty() && host.chars().all(in_a_name),
    };
    let port = match behind.strip_prefix(':') {
        None if behind.is_empty() => None,
        Some("") => None,
        Some(digits) if digits.bytes().all(|c| c.is_ascii_digit()) => Some(digits.parse().ok()?),
        _ => return None,
    };
    fits.then_some((host, port))
}

/// ASCII as DNS and Windows have it. Of the rest everything that writes a language, marks included, but not the blocks with signs
/// that look like, or are turned into, a dot, a slash and the others that end a name (`\u{3002}`, `\u{ff0f}`, `\u{2100}`).
fn in_a_name(c: char) -> bool {
    match c {
        '\0'..='\x7f' => c.is_ascii_alphanumeric() || "-._".contains(c),
        '\u{80}'..='\u{bf}' | '\u{d7}' | '\u{f7}' => false,
        '\u{2000}'..='\u{2bff}' | '\u{3000}'..='\u{3004}' => false,
        '\u{e000}'..='\u{f8ff}' | '\u{fe10}'..='\u{fe6f}' | '\u{ff00}'..='\u{ffff}' => false,
        '\u{1f100}'..='\u{1f10a}' => false,
        _ => !c.is_whitespace() && !c.is_control(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn plain_addresses_name_one_server() {
        for fine in [
            "https://example.com/a/b.git",
            "https://example.com",
            "HTTPS://Example.com:443/a?b#c",
            "https://ann@example.com/a@b:c.git",
            "https://ann%40corp:p%3Fw%2F%23@example.com:8443/a",
            "https://my_host-1.example.com:/a",
            "https://b\u{fc}cher.example/a",
            "http://[::1]:8080/a",
            "http://[::1]/a",
            "https://EXAMPLE.Com./a",
            "https://xn--bcher-kva.example/a",
            "https://\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}.example/a",
            "http://192.0.2.7/a",
            "http://localhost:3000/a",
            "https://example.com:0443/a",
            "https://@example.com/a",
            "https://ann:@example.com/a",
            "https://:p@example.com/a",
            "https://ann:p:q+r@example.com/a",
            "https://ann smith@example.com/a",
            "https://example.com/~ann/my work/b\u{fc}cher?a@b.test#c@d.test",
            "ssh+git://ann@example.com/a",
            "git+ssh://example.com:/a",
            "ssh://ann@[::1]:22/a",
            "ssh://a%2etest/x",
            "ssh://x#@a.test/x",
            "ssh://a.test:99999/x",
            "ssh://[a.test:22]/x",
            "ssh://[ann@a.test]:22/x",
            "[ann@::1]:x",
            "ssh://[fe80::1%eth0]/x",
            "a!b:x",
            "a@b@c.test:x",
            "ann@example.com:my work/b\u{fc}cher",
            "example.com:~ann/a",
            "\\\\server\\share\\a",
            "C:/a",
            "file://server/share",
            "~/a",
            "./a:b",
            "git://example.com/a",
            "ssh://ann@example.com:2222/~/a",
            "ssh://ann%40corp@example.com/a",
            "ssh://ann@corp@example.com/a",
            "git@example.com:a/b.git",
            "git@example.com:a@v2",
            "example.com:/srv/a:b@c:d",
            "[::1]:a",
            "ann@[::1]:a",
            "[example.com:22]:a",
            "file:///srv/a?b#c",
            "/srv/a",
            "../a",
            "C:\\a",
            "ftp://example.com/a",
        ] {
            assert!(names_one_server(fine), "{fine}");
        }
    }

    #[test]
    fn other_addresses_are_refused() {
        for bad in [
            "https://a.test?@b.test/x",
            "https://a.test#@b.test/x",
            "https://a.test\\@b.test/x",
            "https://a.test?x",
            "https://a.test%2f.b.test/x",
            "https://a.test%23.b.test/x",
            "https://a.test%3f.b.test/x",
            "https://a%2etest/x",
            "https://a.test:65536/x",
            "https://a.test:+80/x",
            "https://a.test:80:81/x",
            "https://a .test/x",
            "https://a.test\t/x",
            "https://a.test\n@b.test/x",
            "https://a\u{3002}test/x",
            "https://a.test\u{ff0f}b.test/x",
            "https://a\u{1f101}b.test/x",
            "https://[fe80::1%25eth0]/x",
            "https://[a.test]/x",
            "https://[::1]b.test/x",
            "https:///x",
            "git://a.test#@b.test/x",
            "ssh://ann@a.test%2f@b.test/x",
            "ssh://ann@a.test%2f@b.test",
            "ssh://a.test%2f:1@a.test:2/x",
            "ssh://%5ba.test%5d@b.test/x",
            " https://a.test/x",
            "a.test:b://x",
            // (on Windows this is a file on drive a:)
            #[cfg(not(windows))]
            "a:b@c.test:x",
            "a.test:x@b.test:y",
        ] {
            assert!(!names_one_server(bad), "{bad}");
            let said = check(bad).unwrap_err().to_string();
            assert!(!said.contains(".test") && !said.contains("ann"), "{said}");
        }
    }

    /// Two servers with everything between and around them that could end a name. Whatever is let through goes to the server the
    /// settings are read for. libgit2 is asked through a proxy, which it tells the name, so that no name is looked up.
    /// `SGD_READINGS=<file>` writes down the refused ones that libgit2 reads in another way than the settings.
    #[test]
    fn what_is_let_through_goes_where_the_settings_say() {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", proxy.local_addr().unwrap());
        let (send, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in proxy.incoming() {
                let Ok(mut stream) = stream else { return };
                let (mut head, mut part) = (Vec::new(), [0u8; 4096]);
                while !head.windows(4).any(|four| four == b"\r\n\r\n") {
                    match stream.read(&mut part) {
                        Ok(read) if read > 0 => head.extend_from_slice(&part[..read]),
                        _ => break,
                    }
                }
                let _ = send.send(String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_string());
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let folder = std::env::temp_dir().join(format!("sgd-one-server-{}", std::process::id()));
        let repo = git2::Repository::init_bare(&folder).unwrap();
        // the server libgit2 goes to, None when it refuses the address
        let asked = |url: &str| -> Option<String> {
            let mut remote = repo.remote_anonymous_exact(url).ok()?;
            let mut options = git2::ProxyOptions::new();
            let _ = options.url(&address);
            let _ = remote.connect_auth(git2::Direction::Fetch, None, Some(options)).map(drop);
            let line = requests.try_recv().ok()?;
            let server = line.split_once("://")?.1.split_once("/x")?.0.to_string();
            Some(server)
        };
        let parts = ["/", "?", "#", "@", ":", "\\", "%40", "%2f", "%23", "[", "]", " ", "\t", "\r", "\u{1}", "\u{7f}"];
        let around: Vec<&str> = std::iter::once("").chain(parts).collect();
        let between: Vec<String> = parts.iter().flat_map(|a| around.iter().map(move |b| format!("{a}{b}"))).collect();
        let mut finds = Vec::new();
        let list = std::env::var_os("SGD_READINGS");
        let (mut through, mut refusals) = (0, 0);
        for before in &around {
            for middle in &between {
                for behind in &around {
                    let url = format!("http://{before}127.0.0.1:1001{middle}127.0.0.1:1002{behind}/x");
                    let ours = Url::parse(&url).map(|read| match read.port {
                        Some(port) => format!("{}:{port}", read.host),
                        None => read.host,
                    });
                    if names_one_server(&url) {
                        through += 1;
                        // (a connection takes seconds there)
                        if cfg!(windows) && through % 10 != 0 {
                            continue;
                        }
                        let theirs = asked(&url);
                        let theirs = theirs.as_deref().map(|name| name.split('/').next().unwrap_or_default());
                        assert!(theirs.is_none() || theirs == ours.as_deref(), "{url:?}: {theirs:?}, {ours:?}");
                    } else {
                        refusals += 1;
                        if list.is_some()
                            && let Some(theirs) = asked(&url)
                            && Some(&theirs) != ours.as_ref()
                        {
                            finds.push(format!("{url:?}\tlibgit2 {theirs:?}\tsettings {ours:?}"));
                        }
                    }
                }
            }
        }
        drop(repo);
        let _ = std::fs::remove_dir_all(&folder);
        if let Some(file) = list {
            std::fs::write(file, finds.join("\n") + "\n").unwrap();
        }
        println!("{through} let through, {refusals} refused, {} read in two ways", finds.len());
        assert!(through > 100 && refusals > 10_000, "{through} {refusals}");
    }
}
