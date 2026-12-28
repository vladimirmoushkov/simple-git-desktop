//! Which of the settings `http.<key>` and `http.<url>.<key>` count for an address, as Git decides it
//! (artifacts/nogit/design/http-url-settings-behaviour.md).

use crate::config_value::Setting;

/// Those of `settings` that count for `url`, unchanged and in their order; a caller that wants one value takes the last.
///
/// `settings` are all of one key, in the order of the configuration. The part of each between the quotes is its address, and
/// `http.<key>` has none. A setting counts when its address fits `url` and none before it is closer. A setting whose address is
/// none is passed over; for a `url` that is none only `http.<key>` counts. This never fails, and never shows `url`, which may hold
/// a password.
pub(super) fn fitting(settings: Vec<Setting>, url: &str) -> Vec<Setting> {
    let asked = Address::read(url.as_bytes()).filter(|asked| !asked.host.contains(&b'*'));
    let mut closest = None;
    let mut counting = Vec::new();
    for setting in settings {
        let closeness = match &setting.middle {
            None => None,
            Some(text) => {
                let Some(asked) = &asked else { continue };
                let Some(own) = Address::read(text).filter(|own| own.fits(asked)) else { continue };
                Some(own.closeness())
            }
        };
        if closeness >= closest {
            closest = closeness;
            counting.push(setting);
        }
    }
    counting
}

/// The first of `settings` that is for every address, or for any address of the server of `origin` (`https://host[:port]`),
/// whatever its path and its user.
pub(super) fn of_server(settings: Vec<Setting>, origin: &str) -> Option<Setting> {
    let server = Address::read(origin.as_bytes());
    settings.into_iter().find(|setting| {
        let own = setting.middle.as_deref().map(Address::read);
        own.is_none_or(|own| own.zip(server.as_ref()).is_some_and(|(own, server)| own.is_at(server)))
    })
}

/// Whether a setting `credential.<pattern>.<key>` counts for `url`. A whole address fits as in `fitting`, but none is closer than
/// another: the caller goes by the order of the configuration. In a pattern that is only a part of an address (`example.com`,
/// `https://`) each piece that is there has to be the same text, with its capitals and its port, and a path the whole path.
pub(super) fn fits_a_sign_in(pattern: &[u8], url: &str) -> bool {
    if let Some(own) = Address::read(pattern) {
        return Address::read(url.as_bytes()).is_some_and(|asked| own.fits(&asked));
    }
    let Some((own, asked)) = sign_in_pieces(pattern).zip(sign_in_pieces(url.as_bytes())) else { return false };
    own.iter().zip(&asked).all(|(own, asked)| own.is_empty() || own == asked)
}

/// Scheme, user, host with its port, and path; empty where there is none.
fn sign_in_pieces(text: &[u8]) -> Option<[Vec<u8>; 4]> {
    let (scheme, rest) = cut(text, b"://").unwrap_or((b"", text));
    let (server, path) = rest.split_at(rest.iter().position(|c| *c == b'/').unwrap_or(rest.len()));
    let (login, host) = cut(server, b"@").unwrap_or((b"", server));
    let user = cut(login, b":").map_or(login, |(user, _)| user);
    let path: Vec<&[u8]> = path.split(|c| *c == b'/').collect();
    let first = path.iter().position(|piece| !piece.is_empty()).unwrap_or(path.len());
    let last = path.iter().rposition(|piece| !piece.is_empty()).map_or(first, |last| last + 1);
    Some([scheme.to_vec(), decoded(user)?, decoded(host)?, decoded(&path[first..last].join(&b'/'))?])
}

/// An address in its parts, so that every spelling of one address has the same. (No `Debug`: the user's name is in it. The
/// password is not kept, since it is never compared.)
struct Address {
    /// In small letters, like the host.
    scheme: Vec<u8>,
    user: Option<Vec<u8>>,
    /// As it was written otherwise: its length says how close a setting is.
    host: Vec<u8>,
    /// None for the one the scheme has anyway.
    port: Option<u16>,
    /// What stands between the slashes, with `.` and `..` answered. Never empty: `https://h` has one piece without a letter,
    /// as `https://h/` does.
    path: Vec<Vec<u8>>,
}

impl Address {
    /// None: the text is no address.
    fn read(text: &[u8]) -> Option<Address> {
        let (scheme, rest) = cut(text, b"://")?;
        let is_a_scheme = scheme.first()?.is_ascii_alphabetic()
            && scheme.iter().all(|c| c.is_ascii_alphanumeric() || b"+-.".contains(c));
        if !is_a_scheme {
            return None;
        }
        let scheme = scheme.to_ascii_lowercase();
        let (server, path) = rest.split_at(rest.iter().position(|c| b"/?#".contains(c)).unwrap_or(rest.len()));
        let (user, server) = match cut(server, b"@") {
            Some((login, server)) => {
                let (user, password) = cut(login, b":").unwrap_or((login, b""));
                // (a password that can't be read makes the whole address none)
                decoded(password)?;
                (Some(decoded(user)?), server)
            }
            None => (None, server),
        };
        let (host, port) = match server.iter().rposition(|c| b":]".contains(c)) {
            Some(at) if server[at] == b':' => (&server[..at], port(&server[at + 1..])?),
            _ => (server, None),
        };
        if host.is_empty() || !host.iter().all(|c| c.is_ascii_alphanumeric() || b".-_[:]*".contains(c)) {
            return None;
        }
        let usual: &[u8] = match port {
            Some(80) => b"http",
            Some(443) => b"https",
            _ => b"",
        };
        let port = port.filter(|_| scheme != usual);
        Some(Address { user, host: host.to_ascii_lowercase(), port, path: pieces(path)?, scheme })
    }

    /// The parts of the host between its dots. One dot at the end says only that nothing follows.
    fn host_parts(&self) -> impl Iterator<Item = &[u8]> {
        self.host.strip_suffix(b".").unwrap_or(&self.host).split(|c| *c == b'.')
    }

    /// The path as a setting means it: whatever begins with these pieces. One slash at the end adds nothing.
    fn folders(&self) -> &[Vec<u8>] {
        match self.path.split_last() {
            Some((last, folders)) if last.is_empty() => folders,
            _ => &self.path,
        }
    }

    /// Whether the server of a setting with this address is that of `asked`.
    fn is_at(&self, asked: &Address) -> bool {
        self.scheme == asked.scheme
            && self.port == asked.port
            && self.host_parts().count() == asked.host_parts().count()
            && self.host_parts().zip(asked.host_parts()).all(|(own, part)| own == b"*" || own == part)
    }

    /// Whether a setting with this address counts for `asked`.
    fn fits(&self, asked: &Address) -> bool {
        self.is_at(asked) && (self.user.is_none() || self.user == asked.user) && asked.path.starts_with(self.folders())
    }

    /// Of two settings that fit the same address the greater is the closer. (Both paths stand at the front of one path then,
    /// so the number of pieces says which is longer.)
    fn closeness(&self) -> (usize, usize, bool) {
        (self.host.len(), self.folders().len(), self.user.is_some())
    }
}

/// `text` before and behind the first `mark`.
fn cut<'t>(text: &'t [u8], mark: &[u8]) -> Option<(&'t [u8], &'t [u8])> {
    let at = text.windows(mark.len()).position(|part| part == mark)?;
    Some((&text[..at], &text[at + mark.len()..]))
}

/// What stands behind the colon of a host. The outer None: it is no port, and so the whole is no address.
fn port(digits: &[u8]) -> Option<Option<u16>> {
    if digits.is_empty() {
        return Some(None);
    }
    let text = std::str::from_utf8(digits).ok().filter(|text| text.bytes().all(|c| c.is_ascii_digit()))?;
    text.parse().ok().filter(|port| *port != 0).map(Some)
}

/// The pieces of a path with its query and fragment, whose slashes separate too, but whose dots mean nothing.
fn pieces(path: &[u8]) -> Option<Vec<Vec<u8>>> {
    let (folders, rest) = path.split_at(path.iter().position(|c| b"?#".contains(c)).unwrap_or(path.len()));
    let mut pieces = Vec::new();
    for piece in folders.split(|c| *c == b'/').skip(1) {
        match &decoded(piece)?[..] {
            b"." => {}
            // (above the top there is nothing)
            b".." => drop(pieces.pop()?),
            piece => pieces.push(piece.to_vec()),
        }
    }
    let mut last = pieces.pop().unwrap_or_default();
    let mut rest = rest.split(|c| *c == b'/');
    last.extend(decoded(rest.next().unwrap_or_default())?);
    pieces.push(last);
    for piece in rest {
        pieces.push(decoded(piece)?);
    }
    Some(pieces)
}

/// `%61` as `a`. The signs that mean something in an address stay encoded, in capitals: `%2f` is no slash. None: a `%` without
/// two digits.
fn decoded(text: &[u8]) -> Option<Vec<u8>> {
    let mut parts = text.split(|c| *c == b'%');
    let mut bytes = parts.next().unwrap_or_default().to_vec();
    for part in parts {
        let (digits, behind) = part.split_at_checked(2)?;
        let digit = |c: u8| char::from(c).to_digit(16);
        let byte = u8::try_from(digit(digits[0])? * 16 + digit(digits[1])?).ok()?;
        if b"!$&'()*+,:;=@[]/?#%".contains(&byte) {
            bytes.push(b'%');
            bytes.extend(digits.to_ascii_uppercase());
        } else {
            bytes.push(byte);
        }
        bytes.extend_from_slice(behind);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common;

    #[test]
    fn an_address_pattern_fits_as_git_fits_it() {
        // Those of the settings, by the address of each ("" for the one without an address), that count for `url`.
        let counting = |patterns: &[&str], url: &str| -> Vec<String> {
            let setting = |pattern: &&str| Setting {
                name: String::new(),
                middle: (!pattern.is_empty()).then(|| pattern.as_bytes().to_vec()),
                value: None,
                file: None,
            };
            let counting = fitting(patterns.iter().map(setting).collect(), url).into_iter();
            counting.map(|setting| String::from_utf8(setting.middle.unwrap_or_default()).unwrap()).collect()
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
            assert_eq!(counting(&[pattern], url), [pattern], "{pattern} {url}");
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
            assert!(counting(&[pattern], url).is_empty(), "{pattern} {url}");
        }
        for (closer, other, why) in [
            ("https://git.example.com", "https://*.example.com/a", "the host counts before the path"),
            ("https://git.example.com/a", "https://ann@git.example.com", "the path before the user"),
            ("https://ann@git.example.com", "https://git.example.com", "a user before none"),
            ("https://*.example.com", "", "an address before none"),
        ] {
            let url = "https://ann@git.example.com/a/b";
            assert_eq!(counting(&[closer, other], url), [closer], "{why}");
            assert_eq!(counting(&[other, closer], url), [other, closer], "{why}");
        }
    }

    /// Settings and an address put together by chance from the pieces that have a rule of their own, always the same ones. Beside
    /// `git config --get-urlmatch`, which turns an address down that is none; a connection takes the setting without one then.
    #[test]
    fn of_settings_put_together_from_all_pieces_the_one_git_chooses_counts() {
        const HOSTS: [&str; 9] = [
            "ex.test",
            "EX.test",
            "ex.test.",
            "ex.test..",
            "a.ex.test",
            "b.a.ex.test",
            "[::1]",
            "localhost",
            "e_x.test",
        ];
        const STARS: [&str; 7] = ["*.ex.test", "*.test", "*", "*.*", "e*.test", "ex.*", "*.ex.test."];
        const LOGINS: [&str; 11] = ["", "", "", "bob@", "BOB@", "b%6fb@", "@", "bob:x@", "bob:%zz@", "a@b@", "b%40b@"];
        const PORTS: [&str; 12] = ["", "", "", "", ":", ":443", ":0443", ":80", ":0", ":+80", ":65536", ":x"];
        const PATHS: [&str; 32] = [
            "/a", "/a", "/b", "/ab", "/A", "/", "/", "/.", "/..", "/a/..", "/c/d", "/%61", "/%2e", "/%2E%2e", "/~",
            "/%7e", "%2f", "%2Fb", "%40", "@", "%20", " ", "%C3%A9", "\u{e9}", "\\", "\"", "%5c", "%22", "?q=1", "#f",
            "%4", "+",
        ];
        let sandbox = common::Sandbox::new("url_settings_pieces");
        let folder = sandbox.path(&["asked"]);
        std::fs::create_dir_all(&folder).unwrap();
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut below = |count: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) as usize % count
        };
        let (mut chosen, mut none, mut wrong) = (0, 0, Vec::new());
        for _ in 0..3_000 {
            let mut one = |hosts: &[&str]| {
                let scheme = ["https", "https", "https", "http", "HTTPS"][below(5)];
                let server =
                    [LOGINS[below(LOGINS.len())], hosts[below(hosts.len())], PORTS[below(PORTS.len())]].concat();
                let path: String = (0..below(5)).map(|_| PATHS[below(PATHS.len())]).collect();
                format!("{scheme}://{server}{path}")
            };
            let url = one(&HOSTS);
            let mut patterns: Vec<String> = (0..2).map(|_| one(&[&HOSTS[..], &STARS[..]].concat())).collect();
            // most addresses fit nothing by chance: so some settings are the address itself, changed a little
            for _ in 0..3 {
                patterns.push(match below(8) {
                    0 => url.rsplit_once('/').map_or("", |(front, _)| front).to_string(),
                    1 => url.replace("ex.test", "*.test"),
                    2 => url.replace("ex.test", "ex.test."),
                    3 => url.replace("bob@", ""),
                    4 => url.replace('a', "%61"),
                    5 => format!("{url}/"),
                    6 => format!("{url}/a/.."),
                    _ => url.clone(),
                });
            }
            let mut text = String::new();
            for (number, pattern) in patterns.iter().enumerate() {
                let quoted = pattern.replace('\\', "\\\\").replace('"', "\\\"");
                text += &format!("[http \"{quoted}\"]\n\tx = {number}\n");
            }
            std::fs::write(folder.join("config"), text).unwrap();
            let asked = ["config", "--file", "config", "--get-urlmatch", "http.x", &url];
            let output = common::command().current_dir(&folder).args(asked).output().unwrap();
            let theirs = match output.status.code() {
                Some(0) => String::from_utf8(output.stdout).unwrap().trim().parse().ok(),
                Some(1) => None,
                Some(128) => {
                    none += 1;
                    None
                }
                code => panic!("{patterns:?}, {url}: {code:?}"),
            };
            let settings = patterns.iter().enumerate().map(|(number, pattern)| Setting {
                name: number.to_string(),
                middle: Some(pattern.as_bytes().to_vec()),
                value: None,
                file: None,
            });
            let ours: Option<usize> = fitting(settings.collect(), &url).pop().map(|last| last.name.parse().unwrap());
            chosen += usize::from(theirs.is_some());
            if ours != theirs {
                wrong.push(format!("{url} {patterns:?}: Git {theirs:?}, ours {ours:?}"));
            }
        }
        println!("{chosen} times a setting, {none} times no address");
        assert!(chosen > 700 && none > 300, "{chosen} {none}");
        assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// The server alone decides: scheme, host with its stars, and port. Neither the path nor the user does.
    #[test]
    fn a_setting_for_any_address_of_a_server_is_found() {
        for (pattern, origin, found) in [
            ("https://h.test/a/b", "https://h.test", true),
            ("https://ann@H.TEST:443/a", "https://h.test", true),
            ("https://h.test./a", "https://h.test", true),
            ("https://*.test/a", "https://h.test", true),
            ("https://[::1]:8443/a", "https://[::1]:8443", true),
            ("https://[::1]/a", "https://[::1]:8443", false),
            ("https://h.test:8443/a", "https://h.test", false),
            ("http://h.test/a", "https://h.test", false),
            ("https://a.h.test/", "https://h.test", false),
            ("h.test", "https://h.test", false),
        ] {
            let setting = |middle: Option<&str>| Setting {
                name: String::new(),
                middle: middle.map(|middle| middle.as_bytes().to_vec()),
                value: None,
                file: None,
            };
            assert_eq!(of_server(vec![setting(Some(pattern))], origin).is_some(), found, "{pattern}, {origin}");
            assert!(of_server(vec![setting(None)], origin).is_some(), "{origin}");
        }
    }

    /// Whatever stands between the quotes, also cut in the middle or without being text.
    #[test]
    fn a_setting_that_ends_anywhere_is_passed_over_or_counts_but_never_stops() {
        let whole = b"https://b%6fb:p%77@[::1].*.ex:0443/a%2f/%2e%2e/..//./\xff?q=%41/..#f%";
        for from in 0..whole.len() {
            for to in from..=whole.len() {
                let setting =
                    Setting { name: String::new(), middle: Some(whole[from..to].to_vec()), value: None, file: None };
                let general = Setting { name: "general".to_string(), middle: None, value: None, file: None };
                let text = String::from_utf8_lossy(&whole[from..to]).to_string();
                assert_eq!(fitting(vec![general, setting], &text)[0].name, "general");
            }
        }
    }
}
