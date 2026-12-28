//! Settings by which people protect themselves, and which libgit2 does not know: a push only with a signature
//! (`push.gpgSign`), a server only with a certain key (`http.pinnedPubkey`), no older version of TLS (`http.sslVersion`), no
//! password in an address (`transfer.credentialsInUrl`), no redirect (`http.followRedirects`). Each is followed, or refused
//! by its name before anything is sent.

use super::{http_settings, is_http, url_settings};
use crate::Git;
use crate::config_value::{self, Choose, Setting};
use crate::network_error::refused;
use anyhow::Result;
use git2::Config;

/// `push.gpgSign`: a push with a signature is not made here. With `if-asked` Git signs only where the server offers to take
/// it; libgit2 does not say whether it does, so that push goes without (docs/ARCHITECTURE.md).
pub(super) fn check_signed_push(config: &Config) -> Result<()> {
    const NAME: &str = "push.gpgSign";
    let mut signs = false;
    for found in config_value::all(config, NAME).refused()? {
        let if_asked = found.value.as_deref().is_some_and(|value| value.eq_ignore_ascii_case(b"if-asked"));
        signs = !if_asked && found.flag().refused()?;
    }
    if !signs {
        return Ok(());
    }
    Err(refused(
        NAME,
        "push.gpgSign is on: a push has to be signed. Simple Git Desktop does not sign a push yet (it signs commits), so \
         nothing was sent. Turn the setting off, set it to if-asked, or push with Git.",
    ))
}

/// `http.pinnedPubkey`: only a server with that public key is the right one. libgit2 can't look at the key, so no server is
/// asked. An address without encryption is refused as well, where Git goes on: the server may lead to its https address.
pub(super) fn check_pinned_key(config: &Config, url: &str) -> Result<()> {
    refuse_pin(http_settings(config, url, "pinnedPubkey")?.pop())
}

/// The same for a server that large files are asked of, by its `origin`: a pin for any part of its addresses counts, as an
/// answer can lead to each of them.
pub(crate) fn check_pins_of_server(config: &Config, origin: &str) -> Result<()> {
    refuse_pin(url_settings::of_server(config_value::settings(config, "http", "pinnedPubkey").refused()?, origin))
}

fn refuse_pin(found: Option<Setting>) -> Result<()> {
    let Some(found) = found else { return Ok(()) };
    found.bytes().refused()?;
    let setting = found.name;
    Err(refused(
        setting.clone(),
        format!(
            "{setting} allows only a server with a certain public key. Simple Git Desktop can't check that key yet, so \
             nothing was sent. Use Git for this remote, or remove the setting."
        ),
    ))
}

/// The oldest version of TLS that a connection may have, as the person set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeastTls {
    /// `GIT_SSL_VERSION`, `http.sslVersion` or the one for an address.
    pub setting: String,
    /// The version is 1.`minor`.
    pub minor: u8,
}

/// What is said of a server that has no version of TLS which is allowed: the setting is named where it asks for more than
/// 1.2, which is the oldest for everybody.
pub(crate) fn no_common_tls(least: Option<&LeastTls>) -> String {
    match least.filter(|least| least.minor > 2) {
        Some(least) => format!(
            "{} allows no version of TLS before 1.{}, and the server may have none that is allowed",
            least.setting, least.minor
        ),
        None => "The server and this computer seem to have no version of TLS in common: Simple Git Desktop takes 1.2 and later"
            .to_string(),
    }
}

impl LeastTls {
    /// None for a word that Git does not know. (Its words have small letters.)
    fn read(setting: String, value: &[u8]) -> Option<LeastTls> {
        let minor = match value {
            b"sslv2" | b"sslv3" | b"tlsv1" | b"tlsv1.0" => 0,
            b"tlsv1.1" => 1,
            b"tlsv1.2" => 2,
            b"tlsv1.3" => 3,
            _ => return None,
        };
        Some(LeastTls { setting, minor })
    }
}

/// `GIT_SSL_VERSION`, or else `http.sslVersion` for `url`. With a word that Git does not know it warns and sets no limit; that is
/// the second part of the answer, a sentence for the person.
pub(super) fn least_tls(git: &Git, config: &Config, url: &str) -> Result<(Option<LeastTls>, Option<String>)> {
    const VARIABLE: &str = "GIT_SSL_VERSION";
    let mut counts: Option<(String, Vec<u8>)> = None;
    // (one without a value stops Git, also where another one counts)
    for found in http_settings(config, url, "sslVersion")? {
        counts = Some((found.name.clone(), found.bytes().refused()?.to_vec()));
    }
    if let Some(value) = git.variable_os(VARIABLE) {
        counts = Some((VARIABLE.to_string(), value.as_encoded_bytes().to_vec()));
    }
    let Some((setting, value)) = counts.filter(|(_, value)| !value.is_empty()) else { return Ok((None, None)) };
    // (the value is not shown: it may be something that came to the wrong line)
    let unknown = format!(
        "{setting} has a value that Git does not know, so it sets no limit. Git knows tlsv1.0, tlsv1.1, tlsv1.2 and tlsv1.3, in \
         small letters"
    );
    let least = LeastTls::read(setting, &value);
    let notice = least.is_none().then_some(unknown);
    Ok((least, notice))
}

/// The same for a server that large files are asked of, by its `origin`: `least`, or a stricter one that is set for any address
/// of the server. One connection is for all of them.
pub(crate) fn least_tls_of_server(
    git: &Git,
    config: &Config,
    origin: &str,
    least: Option<LeastTls>,
) -> Result<Option<LeastTls>> {
    if git.variable_os("GIT_SSL_VERSION").is_some() {
        return Ok(least);
    }
    let all = config_value::settings(config, "http", "sslVersion").refused()?;
    let own = all.into_iter().filter(|found| found.middle.is_some()).filter_map(|found| {
        let own = LeastTls::read(found.name.clone(), found.value.as_deref().unwrap_or_default());
        own.filter(|_| url_settings::of_server(vec![found], origin).is_some())
    });
    Ok(own.chain(least).max_by_key(|least| least.minor))
}

/// The name of the setting by which no redirect is followed from `url` (`http.followRedirects`, or the one for the address).
/// None: the first request may be sent on within the same server, which is also all that `true` allows here.
pub(crate) fn no_redirects(config: &Config, url: &str) -> Result<Option<String>> {
    let mut forbids = None;
    if is_http(url) {
        for found in http_settings(config, url, "followRedirects")? {
            let follows = found.value.as_deref() == Some(b"initial") || found.flag().refused()?;
            forbids = (!follows).then_some(found.name);
        }
    }
    Ok(forbids)
}

/// Whether the credential helpers are switched off for `url` (with the user's name it has): one of `credential.helper` and
/// `credential.<address>.helper` counts for it, and the last that does is empty. That takes back all before it, and Git then
/// uses no saved sign-in and asks. Where none is set they are not off. The order of the configuration decides, not the closer
/// address.
#[cfg_attr(not(test), expect(dead_code, reason = "the sign-ins do not ask yet"))]
pub(crate) fn are_helpers_off(config: &Config, url: &str) -> Result<bool> {
    let mut off = false;
    for found in config_value::settings(config, "credential", "helper").refused()? {
        if found.middle.as_deref().is_none_or(|pattern| url_settings::fits_a_sign_in(pattern, url)) {
            off = found.bytes().refused()?.is_empty();
        }
    }
    Ok(off)
}

/// Whether an address has a password in it, also an empty one.
pub(crate) fn has_password(address: &str) -> bool {
    let Some((_, rest)) = address.split_once("://") else { return false };
    let server = rest.split(['/', '?', '#']).next().unwrap_or_default();
    server.rsplit_once('@').is_some_and(|(sign_in, _)| sign_in.contains(':'))
}

/// What `transfer.credentialsInUrl` says about addresses that have a password in them. `place` says where the first one
/// stands ("The address in remote.origin.url"), never what it is; None: there is none, and the setting is only read. The
/// answer is a sentence for the person, or a refusal before anything is sent.
pub(crate) fn check_passwords(config: &Config, place: Option<String>) -> Result<Option<String>> {
    const NAME: &str = "transfer.credentialsInUrl";
    const ADVICE: &str = "Take the password out of the address; Simple Git Desktop asks for it when the server wants it, and can save it";
    let wish = config_value::bytes(config, NAME).refused()?;
    match (wish.as_deref().unwrap_or(b"allow"), place) {
        (b"die", Some(place)) => Err(refused(
            NAME,
            format!(
                "{place} has a password in it, and {NAME} is die, which does not allow that. Nothing was sent. {ADVICE}."
            ),
        )),
        (b"warn", Some(place)) => Ok(Some(format!("{place} has a password in it. {ADVICE}"))),
        (b"allow" | b"warn" | b"die", _) => Ok(None),
        // (the value is not shown: it may be an address that came to the wrong line)
        _ => Err(refused(
            NAME,
            format!("fatal: {NAME} has a value that is not known. It can be allow, warn or die. Nothing was sent."),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common;
    use std::io::Write;

    /// (Beside Git: `an_older_tls_that_is_not_allowed_is_not_used` in `native_http_settings`.) One connection is for all the
    /// large files of a server, so the strictest limit for any of its addresses counts there.
    #[test]
    fn the_strictest_limit_for_a_server_counts_for_its_large_files() {
        const URL: &str = "https://h.test/o/r.git/info/lfs";
        let rows = [
            ("[http]\n\tsslVersion = tlsv1.2\n", None, Some(("http.sslVersion", 2))),
            ("[http]\n\tsslVersion = tlsv1.2\n", Some("tlsv1.3"), Some(("GIT_SSL_VERSION", 3))),
            ("[http \"https://h.test/x\"]\n\tsslVersion = tlsv1.3\n", Some("tlsv1"), Some(("GIT_SSL_VERSION", 0))),
            (
                "[http \"https://h.test/x\"]\n\tsslVersion = tlsv1.3\n",
                None,
                Some(("http.https://h.test/x.sslVersion", 3)),
            ),
            ("[http \"https://h.test/x\"]\n\tsslVersion\n", None, None),
            ("[http \"https://x.test/\"]\n\tsslVersion = tlsv1.3\n", None, None),
            ("[http \"https://h.test:8443/\"]\n\tsslVersion = tlsv1.3\n", None, None),
            (
                "[http]\n\tsslVersion = tlsv1.3\n[http \"https://h.test\"]\n\tsslVersion = tlsv1.1\n",
                None,
                Some(("http.https://h.test.sslVersion", 1)),
            ),
        ];
        let sandbox = common::Sandbox::new("least_tls");
        let repo = sandbox.init("repo");
        let settings = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        for (text, variable, expected) in rows {
            std::fs::write(repo.join(".git/config"), format!("{settings}{text}")).unwrap();
            let config = git2::Repository::open(&repo).unwrap().config().unwrap().snapshot().unwrap();
            let git = Git::native(variable.map(|value| ("GIT_SSL_VERSION".to_string(), value.to_string())));
            let (least, notice) = least_tls(&git, &config, URL).unwrap();
            let found = least_tls_of_server(&git, &config, "https://h.test", least).unwrap();
            let found = found.as_ref().map(|least| (least.setting.as_str(), least.minor));
            assert_eq!((found, notice), (expected, None), "{text}{variable:?}");
        }
    }

    /// Each row beside Git: a made-up helper answers when Git asks it, and with no helper Git has nobody to ask.
    #[test]
    fn the_helpers_are_off_where_git_asks_none() {
        const HELPER: &str = "\thelper = \"!f() { cat > /dev/null; echo username=ann; echo password=x; }; f\"\n";
        const OFF: &str = "\thelper =\n";
        const URL: &str = "https://h.test/o/r.git";
        let sandbox = common::Sandbox::new("helpers_off");
        let repo = sandbox.init("repo");
        // (a section of the configuration, by its address)
        let at = |pattern: &str, lines: &str| match pattern {
            "" => format!("[credential]\n{lines}"),
            _ => format!("[credential \"{pattern}\"]\n{lines}"),
        };
        let mut rows: Vec<(String, &str)> = [
            String::new(),
            at("", HELPER),
            at("", OFF),
            at("", &[HELPER, OFF].concat()),
            at("", &[OFF, HELPER].concat()),
            at("", &[HELPER, OFF, HELPER].concat()),
            at("", &[HELPER, "\thelper = \"\"\n"].concat()),
            at("", &[HELPER, "\thelper = # none\n"].concat()),
            at("", &[HELPER, "\thelper = \" \"\n"].concat()),
            at("https://h.test", OFF),
            at("https://h.test", OFF) + &at("", HELPER),
            at("https://h.test", HELPER) + &at("", OFF),
            at("", OFF) + &at("https://h.test", HELPER),
            // (the closer address does not win)
            at("https://h.test/o", OFF) + &at("https://h.test", HELPER),
            at("https://h.test/o", HELPER) + &at("https://h.test", OFF),
            at("", &["\tuseHttpPath = true\n", HELPER].concat()) + &at("https://h.test/o/x", OFF),
            at("", &["\tuseHttpPath = true\n", HELPER].concat()) + &at("https://h.test/o/r.git", OFF),
            format!("{}[credential \"\"]\n{OFF}", at("", HELPER)),
        ]
        .into_iter()
        .map(|text| (text, URL))
        .collect();
        // (a helper for everybody, and none for the pattern)
        let patterns: [(&str, &[&str]); 7] = [
            (
                URL,
                &[
                    "https://h.test/",
                    "https://h.test/o",
                    "https://h.test/o/",
                    "https://h.test/o/r.git",
                    "https://h.test/o/r.git/",
                    "https://h.test/o/r",
                    "https://h.test/o/x",
                    "https://h.test/O/r.git",
                    "https://h.test/o/r.git/info",
                    "https://h.test/%6f",
                    "https://h.test/o//r.git",
                    "https://h.test/o/../o",
                    "https://h.test?x",
                    "https://h.test/o?x",
                    "https://ann@h.test",
                    "https://h.test:443",
                    "https://h.test:8443",
                    "http://h.test",
                    "https://*.test",
                    "https://*.h.test",
                    "HTTPS://H.TEST",
                    "https://h.te%73t",
                    "https://ann:pw@h.test",
                    "h.test",
                    "H.TEST",
                    "h.test/",
                    "h.test/o",
                    "h.test/o/",
                    "h.test/o/r.git",
                    "h.test/o/r.git/",
                    "h.test:443",
                    "h.test:8443",
                    "ann@h.test",
                    "ann:pw@h.test",
                    "*.test",
                    "*",
                    "x.test",
                    "https://",
                    "HTTPS://",
                    "http://",
                    "https:///",
                    "https:///o",
                    "https:///o/r.git",
                    "https:///x",
                    "https://ann@",
                    "https://:443",
                    "//h.test",
                    "//",
                    "/",
                    "/o",
                    "/o/r.git",
                    "o/r.git",
                    ":443",
                    "::",
                    "https:",
                    "https:h.test",
                    "https:/h.test",
                    "h.test?x",
                    "h.test#x",
                    "h.test/%6f/r.git",
                    "h.te%73t",
                    "h.te%7",
                ],
            ),
            (
                "https://h.test:8443/o/r.git",
                &[
                    "https://h.test",
                    "https://h.test:8443",
                    "https://h.test:8443/o",
                    "h.test",
                    "h.test:8443",
                    "h.test:443",
                    "https://",
                    "*:8443",
                    "https://*:8443",
                ],
            ),
            (
                "https://ann@h.test/o/r.git",
                &[
                    "https://h.test",
                    "https://ann@h.test",
                    "https://bob@h.test",
                    "ann@h.test",
                    "bob@h.test",
                    "ann:pw@h.test",
                    "https://ann:pw@h.test",
                    "ann@",
                    "https://ann@",
                    "https://ann@/o",
                ],
            ),
            (
                "https://bob%40corp@h.test/o/r.git",
                &["https://bob%40corp@h.test", "https://bob@corp@h.test", "bob%40corp@h.test", "https://corp@h.test"],
            ),
            ("https://h.test", &["h.test", "h.test/", "h.test/o", "https://h.test/", "https://h.test/o"]),
            ("http://h.test/o/r.git", &["http://", "h.test", "h.test:80", "http://h.test:80", "https://h.test"]),
            (
                "https://[::1]:8443/o/r.git",
                &["[::1]", "[::1]:8443", "https://[::1]:8443", "https://[0:0:0:0:0:0:0:1]:8443"],
            ),
        ];
        for (url, patterns) in patterns {
            rows.extend(patterns.iter().map(|pattern| (at("", HELPER) + &at(pattern, OFF), url)));
        }
        let settings = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        let (mut switched_off, mut wrong) = (0, Vec::new());
        for (text, url) in &rows {
            std::fs::write(repo.join(".git/config"), format!("{settings}{text}")).unwrap();
            let mut asked = common::command()
                .current_dir(&repo)
                .args(["credential", "fill"])
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_ASKPASS", "")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            write!(asked.stdin.take().unwrap(), "url={url}\n\n").unwrap();
            let output = asked.wait_with_output().unwrap();
            let answered = String::from_utf8(output.stdout).unwrap().contains("password=x");
            assert_eq!(answered, output.status.success(), "{url}\n{text}");
            // (with none set Git asks nobody either: here that is not off)
            let theirs = !answered && !text.is_empty();
            let config = git2::Repository::open(&repo).unwrap().config().unwrap().snapshot().unwrap();
            let ours = are_helpers_off(&config, url).unwrap();
            switched_off += usize::from(theirs);
            if ours != theirs {
                wrong.push(format!("{url}, Git {theirs}, ours {ours}:\n{text}"));
            }
        }
        assert!(switched_off > 40 && rows.len() - switched_off > 40, "{switched_off} of {}", rows.len());
        assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
        // A line without a value stops Git where it would ask a helper, and here too, by its name. One that does not count
        // stops nothing.
        for (pattern, stops) in [("", true), ("https://h.test", true), ("https://x.test", false)] {
            let text = at("", HELPER) + &at(pattern, "\thelper\n");
            std::fs::write(repo.join(".git/config"), format!("{settings}{text}")).unwrap();
            let config = git2::Repository::open(&repo).unwrap().config().unwrap().snapshot().unwrap();
            match are_helpers_off(&config, URL) {
                Ok(off) => assert!(!off && !stops, "{pattern}"),
                Err(error) => assert!(stops && format!("{error:#}").contains(".helper"), "{pattern}: {error:#}"),
            }
        }
    }
}
