//! What an address for ssh becomes on the command line of an ssh program: the options, the host and the command for the
//! server. What Git does was seen in runs (artifacts/nogit/design/ssh-behaviour.md, sections 1 to 4), and the twins in
//! `native_ssh_behaviour.rs` ask it again, one of them about generated addresses.
//!
//! An address is `ssh://<name>/<path>` with encoded characters, or `<name>:<path>` as it stands. The name is the host with
//! whatever goes with it: a user, a port, brackets.

use crate::network_error::refused;
use crate::network_ssh_choice::Variant;
use crate::process::git_error;
use anyhow::Result;
use std::ffi::OsString;

const SCHEMES: [&str; 3] = ["ssh", "git+ssh", "ssh+git"];

/// An address whose parts can stand on a command line.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Address {
    /// With the user, `user@host`, and without brackets: ssh takes it apart itself.
    pub(crate) host: String,
    /// As it was typed: `+22` and `0` are for ssh to judge.
    pub(crate) port: Option<String>,
    pub(crate) path: Vec<u8>,
}

/// Whether ssh is asked for `url`, and not a folder or another protocol.
pub(crate) fn is_ssh(url: &str) -> bool {
    if url.contains("://") {
        // (with these three characters anywhere it is an address of the long kind, `host:a://b` as well)
        return after_the_scheme(url).is_some();
    }
    // A folder can have a colon in its name: with a slash before it (`./a:b`) it is meant.
    let Some((before, behind)) = url.split_once(':') else { return false };
    !before.contains('/') && !is_a_drive(before, behind) && !is_a_helper(before, behind)
}

/// What follows `ssh://`, or one of its other names.
fn after_the_scheme(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    SCHEMES.iter().any(|known| known.eq_ignore_ascii_case(scheme)).then_some(rest)
}

/// `C:\a` and `C:/a` are folders of Windows, also where the address is only looked at on another system.
fn is_a_drive(before: &str, behind: &str) -> bool {
    before.len() == 1
        && before.as_bytes()[0].is_ascii_alphabetic()
        && (cfg!(windows) || behind.starts_with(['/', '\\']))
}

/// `name::address` is for the program `git-remote-<name>`.
fn is_a_helper(before: &str, behind: &str) -> bool {
    behind.starts_with(':')
        && !before.starts_with(['+', '-', '.'])
        && before.bytes().all(|c| c.is_ascii_alphanumeric() || b"+-.".contains(&c))
}

impl Address {
    pub(crate) fn read(url: &str) -> Result<Address> {
        let address = Address::taken_apart(url)?;
        address.check_characters()?;
        // Before every refusal that repeats a part of the address: the password would be shown with it.
        let (user, host) = address.user_and_host();
        if user.is_some_and(|user| user.contains(':')) {
            return Err(refused(
                "remote URL",
                "it holds a password, which every user of this computer could read on the command line of the ssh program; \
                 take the password out of the address",
            ));
        }
        address.check_options()?;
        if host.is_empty() {
            return Err(refused("remote URL", "it names no server"));
        }
        Ok(address)
    }

    /// The same for the built-in connection, which sends no password and shows none: it only leaves it out.
    pub(crate) fn read_for_the_built_in(url: &str) -> Result<Address> {
        let mut address = Address::taken_apart(url)?;
        let with_password = address.user_and_host();
        if let (Some((user, _)), host) = (with_password.0.and_then(|user| user.split_once(':')), with_password.1) {
            // (with the colon of the password the one of the port was no longer the only one)
            let (host, port) = match host.split_once(':') {
                Some((host, port)) if address.port.is_none() && is_a_port(port.as_bytes()) => (host, Some(port)),
                _ => (host, None),
            };
            let (name, port) = (format!("{user}@{host}"), port.map(str::to_string));
            address.port = address.port.or(port);
            address.host = name;
        }
        address.check_characters()?;
        if address.check_options().is_err() || address.user_and_host().1.is_empty() {
            // (in the words the person's ssh program would get)
            Address::read(url)?;
            return Err(refused("remote URL", "it names no server"));
        }
        Ok(address)
    }

    /// Whether Git takes a part of the address for an option, and refuses it.
    pub(crate) fn is_an_option(&self) -> bool {
        self.host.starts_with('-') || self.path.starts_with(b"-")
    }

    /// `url` without its user and password, beginning with the server that ssh is asked for. None for an address that is not for
    /// ssh or has no path, and where the last `@` before the first slash stands further on: Git's messages, and everybody who
    /// reads the address, find another server behind it than the one ssh goes to (`host:x@other:y`).
    pub(crate) fn without_the_user(url: &str) -> Option<String> {
        if !is_ssh(url) {
            return None;
        }
        let long = after_the_scheme(url);
        let rest = long.unwrap_or(url);
        let text = long.map_or_else(|| url.bytes().zip(0..).collect(), decoded_with_places);
        let (bytes, places): (Vec<u8>, Vec<usize>) = text.into_iter().unzip();
        let last_at = |part: &[u8]| part.iter().rposition(|c| *c == b'@');
        let (begin, bracket) = match Bracket::find(&bytes) {
            Some(found) => match last_at(found.inside) {
                Some(at) => (found.start + at + 2, "["),
                None => (found.start, ""),
            },
            None => {
                let end = bytes.iter().position(|c| *c == if long.is_some() { b'/' } else { b':' })?;
                (last_at(&bytes[..end]).map_or(0, |at| at + 1), "")
            }
        };
        let begin = places.get(begin).copied().unwrap_or(rest.len());
        let before_the_slash = &rest[..rest.find('/').unwrap_or(rest.len())];
        let usual = before_the_slash.rfind('@').map_or(0, |at| at + 1);
        // (in the short kind it is a server only with a colon behind it: `host:a@v2` is a path)
        let is_seen = long.is_some() || before_the_slash[usual..].contains(':');
        if usual > begin && is_seen {
            return None;
        }
        Some(format!("{}{bracket}{}", &url[..url.len() - rest.len()], &rest[begin..]))
    }

    fn check_options(&self) -> Result<()> {
        let address = self;
        // (to Git these are options that somebody hides in an address)
        if address.host.starts_with('-') {
            // (`-ann%3Asecret@host:x`: in the short kind an encoded colon stays as it is)
            let name = match address.host.contains('@') && address.host.contains('%') {
                true => String::new(),
                false => format!(" '{}'", address.host),
            };
            return Err(git_error(format!("fatal: strange hostname{name} blocked"), 128));
        }
        if address.path.starts_with(b"-") {
            // (`ann:-secret@host:x` has its password here, since the name ends at the first colon)
            let path = match address.path.contains(&b'@') {
                true => String::new(),
                false => format!(" '{}'", String::from_utf8_lossy(&address.path)),
            };
            return Err(git_error(format!("fatal: strange pathname{path} blocked"), 128));
        }
        Ok(())
    }

    /// Git hands control characters on. The address can come from a .gitmodules that somebody else wrote, and the name goes
    /// into commands of the ssh configuration (`%h`) and into questions, where a line break looks like a line of ours.
    fn check_characters(&self) -> Result<()> {
        let port = self.port.as_deref().unwrap_or_default();
        if self.host.contains(char::is_control) || port.contains(char::is_control) {
            return Err(refused(
                "remote URL",
                "the name of its server holds a line break or another control character",
            ));
        }
        if self.path.contains(&0) {
            return Err(refused("remote URL", "its path holds a NUL character, which no program can be given"));
        }
        Ok(())
    }

    /// The address for a program of the person's, whatever its kind. A name that a stranger wrote (in a .gitmodules) can end
    /// in a command that a shell reads, by `%h` or `%r` in the ssh configuration. A current OpenSSH refuses the characters
    /// that mean something there; an older one runs the command.
    pub(crate) fn for_a_program(self) -> Result<Address> {
        const IN_A_USER: &str = "\"$&'();<>\\`{|}";
        let (user, host) = self.user_and_host();
        let in_the_user = user.and_then(|user| user.chars().find(|c| IN_A_USER.contains(*c)));
        let in_the_host = host.chars().find(|c| IN_A_USER.contains(*c) || " ,".contains(*c));
        let what = match (in_the_user, in_the_host) {
            (Some('\\'), _) => {
                return Err(refused(
                    "remote URL",
                    "the name of its user holds \\, which a current OpenSSH does not allow either; put it into your ssh \
                     configuration as User",
                ));
            }
            (Some(found), _) => format!("user holds {found}"),
            (None, Some(' ')) => "server holds a blank".to_string(),
            (None, Some(found)) => format!("server holds {found}"),
            (None, None) if host.starts_with('-') => "server begins with -".to_string(),
            (None, None) => return Ok(self),
        };
        Err(refused("remote URL", format!("the name of its {what}, which a current OpenSSH does not allow either")))
    }

    /// The user, when there is one, and the host alone.
    pub(crate) fn user_and_host(&self) -> (Option<&str>, &str) {
        self.host.rsplit_once('@').map_or((None, &*self.host), |(user, host)| (Some(user), host))
    }

    pub(crate) fn taken_apart(url: &str) -> Result<Address> {
        let long = after_the_scheme(url);
        let text = match long {
            // (the slash that ends the name, a bracket and the colon of a port can be encoded too)
            Some(rest) => decoded(rest),
            None => url.as_bytes().to_vec(),
        };
        let bracket = Bracket::find(&text);
        // What stands in brackets has colons of its own, so the search for the end begins behind them.
        let from = bracket.as_ref().map_or(0, |bracket| bracket.end);
        let end = text[from..].iter().position(|c| *c == if long.is_some() { b'/' } else { b':' });
        let Some(end) = end.map(|end| from + end) else {
            return Err(git_error("fatal: no path specified; see 'git help pull' for valid url syntax", 128));
        };
        let (name, port) = match &bracket {
            Some(bracket) => {
                let name = [&text[..bracket.start], bracket.inside].concat();
                // `[host]:22`, and otherwise `[host:22]`
                let behind = text[from..end].splitn(2, |c| *c == b':').nth(1).filter(|_| long.is_some());
                match behind.filter(|behind| is_a_port(behind)) {
                    Some(port) => (name, Some(port.to_vec())),
                    None => with_its_port(&name),
                }
            }
            None if long.is_some() => match text[..end].strip_suffix(b":") {
                Some(name) if !name.contains(&b':') => (name.to_vec(), None),
                _ => with_its_port(&text[..end]),
            },
            None => (text[..end].to_vec(), None),
        };
        let mut path = if long.is_some() { &text[end..] } else { &text[end + 1..] };
        // `/~ann` is a home folder to the server without the slash. (Git drops the character before a tilde in the second
        // place whatever it is, so `host:a~b` asks for `~b`: another path here would be another repository than Git's.)
        if path.get(1) == Some(&b'~') {
            path = &path[1..];
        }
        let as_text = |bytes: Vec<u8>| {
            String::from_utf8(bytes).map_err(|_| refused("remote URL", "the name of the server is not valid text"))
        };
        Ok(Address { host: as_text(name)?, port: port.map(as_text).transpose()?, path: path.to_vec() })
    }
}

/// The part of a name in square brackets, which keep the colons of an IPv6 address apart from the others.
struct Bracket<'t> {
    start: usize,
    inside: &'t [u8],
    /// Behind the closing one.
    end: usize,
}

impl Bracket<'_> {
    /// They count behind a user, and else at the very beginning.
    fn find(text: &[u8]) -> Option<Bracket<'_>> {
        let start = match text.windows(2).position(|two| two == b"@[") {
            Some(at) => at + 1,
            None if text.starts_with(b"[") => 0,
            None => return None,
        };
        let length = text[start..].iter().position(|c| *c == b']')?;
        Some(Bracket { start, inside: &text[start + 1..start + length], end: start + length + 1 })
    }
}

/// `host:22` as its two parts. With a second colon it is an IPv6 address, and with something else than a port behind the
/// colon it stays a name, which ssh will not find.
fn with_its_port(name: &[u8]) -> (Vec<u8>, Option<Vec<u8>>) {
    let mut parts = name.split(|c| *c == b':');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(host), Some(port), None) if is_a_port(port) => (host.to_vec(), Some(port.to_vec())),
        _ => (name.to_vec(), None),
    }
}

/// A number up to 65535, in the ways C's functions read one: blanks and a sign may come first.
fn is_a_port(text: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(text) else { return false };
    let number = text.trim_start_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r']);
    let (digits, is_negative) = match number.strip_prefix('-') {
        Some(digits) => (digits, true),
        None => (number.strip_prefix('+').unwrap_or(number), false),
    };
    let significant = digits.trim_start_matches('0');
    !digits.is_empty()
        && digits.bytes().all(|c| c.is_ascii_digit())
        && (significant.is_empty() || (!is_negative && significant.parse::<u16>().is_ok()))
}

/// `%2F` and the like as the bytes they stand for. `%00` stays, since no argument can hold that byte.
fn decoded(text: &str) -> Vec<u8> {
    decoded_with_places(text).into_iter().map(|(byte, _)| byte).collect()
}

/// Each byte with the place in `text` where it is written.
fn decoded_with_places(text: &str) -> Vec<(u8, usize)> {
    let digit = |c: Option<&u8>| c.and_then(|c| char::from(*c).to_digit(16));
    let mut rest = text.as_bytes();
    let mut bytes = Vec::with_capacity(rest.len());
    while let Some((first, behind)) = rest.split_first() {
        let value = match (digit(behind.first()), digit(behind.get(1))) {
            (Some(high), Some(low)) if *first == b'%' => u8::try_from(high * 16 + low).unwrap_or(0),
            _ => 0,
        };
        bytes.push((if value == 0 { *first } else { value }, text.len() - rest.len()));
        rest = if value == 0 { behind } else { &behind[2..] };
    }
    bytes
}

/// The one argument that the server's shell reads. Quotes keep everything in the path as it is; an exclamation mark
/// stands outside of them, since some shells take it for a command from their history even there.
pub(crate) fn remote_command(service: &str, path: &[u8]) -> Result<OsString> {
    let mut command = format!("{service} '").into_bytes();
    for c in path {
        match c {
            b'\'' | b'!' => command.extend([b'\'', b'\\', *c, b'\'']),
            _ => command.push(*c),
        }
    }
    command.push(b'\'');
    #[cfg(unix)]
    return Ok(std::os::unix::ffi::OsStringExt::from_vec(command));
    #[cfg(not(unix))]
    String::from_utf8(command)
        .map(OsString::from)
        .map_err(|_| refused("remote URL", "its path is not valid text, which this system cannot hand to a program"))
}

/// What a program of this kind is told before the host.
pub(crate) fn options(variant: Variant, port: Option<&str>) -> Result<Vec<String>> {
    let (always, before_a_port): (&[&str], _) = match variant {
        Variant::Ssh => (&[], "-p"),
        Variant::Plink | Variant::Putty => (&[], "-P"),
        Variant::TortoisePlink => (&["-batch"], "-P"),
        Variant::Simple if port.is_some() => {
            return Err(git_error("fatal: ssh variant 'simple' does not support setting port", 128));
        }
        Variant::Simple => (&[], ""),
    };
    let port = port.into_iter().flat_map(|port| [before_a_port, port]);
    Ok(always.iter().copied().chain(port).map(str::to_string).collect())
}

/// Whether a shell has to read the command line. Without one the whole line is the name of a program, so that a path
/// works as it is; these are the characters that Git does not take for a part of such a name.
pub(crate) fn needs_a_shell(line: &str) -> bool {
    line.contains([
        ' ', '\t', '\n', '"', '#', '$', '%', '&', '\'', '(', ')', '*', ';', '<', '=', '>', '?', '[', '\\', '`', '|',
        '~',
    ])
}

/// The arguments an OpenSSH gets for a fetch from `url`, for the comparison with Git; None when nothing is started.
#[doc(hidden)]
pub fn arguments_for_ssh(url: &str) -> Option<Vec<OsString>> {
    let address = Some(url).filter(|url| is_ssh(url)).and_then(|url| Address::read(url).ok())?;
    let mut arguments: Vec<OsString> =
        options(Variant::Ssh, address.port.as_deref()).ok()?.into_iter().map(OsString::from).collect();
    arguments.push(address.host.into());
    arguments.push(remote_command("git-upload-pack", &address.path).ok()?);
    Some(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_refusal_repeats_a_password() {
        let (mut refusals, mut others) = (0, 0);
        for before in ["", "ssh://", "git+ssh://"] {
            for user in ["ann", "-ann", "", "a;b", "a\\b", "a\nb", "-", "a@b", "%2Dann", "[ann"] {
                for colon in [":", "%3A", "::", ":-"] {
                    for host in ["h.invalid", "-h", "", "h;x", "[::1]", "[h]:22", "h:22", "h\0", "h,x", "@h"] {
                        for path in ["/a", ":a", ":-a", "/-a", "", ":a@b", "/~a"] {
                            for secret in ["s3cret", "s3cret;x", "-s3cret", "s3cret%40"] {
                                let url = format!("{before}{user}{colon}{secret}@{host}{path}");
                                let Err(error) = Address::read(&url).and_then(Address::for_a_program) else {
                                    others += 1;
                                    continue;
                                };
                                refusals += 1;
                                assert!(!format!("{error:#} {error:?}").contains("s3cret"), "{url:?}: {error:#}");
                                if let Err(error) = Address::read_for_the_built_in(&url) {
                                    assert!(!format!("{error:#}").contains("s3cret"), "{url:?}: {error:#}");
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(refusals > 10_000 && others > 100, "{refusals} refused, {others} not");
        let error = Address::read("ssh://-x:s3cret@h/a").unwrap_err();
        assert!(format!("{error:#}").contains("password"), "{error:#}");
    }

    #[test]
    fn a_windows_account_is_told_where_it_belongs() {
        let error = Address::read("ssh://DOMAIN%5Cann@h/a").and_then(Address::for_a_program).unwrap_err();
        assert!(format!("{error:#}").contains("configuration as User"), "{error:#}");
    }

    #[test]
    fn a_nul_is_refused_by_name() {
        for url in ["h\0:a", "ssh://h\0/a", "h:a\0b", "ssh://h/a\0b", "ssh://u\0@h/a"] {
            for result in [Address::read(url).map(|_| ()), Address::read_for_the_built_in(url).map(|_| ())] {
                let error = result.expect_err(url);
                let refusal = error.downcast_ref::<crate::network_error::NetworkRefused>().expect(url);
                assert_eq!(refusal.setting, "remote URL", "{url:?}");
                assert!(!format!("{error:#}").contains('\0'), "{url:?}: {error:#}");
            }
        }
        // (an encoded one stays as it was typed, as in Git)
        assert_eq!(Address::read("ssh://h/a%00b").unwrap().path, b"/a%00b");
    }
}
