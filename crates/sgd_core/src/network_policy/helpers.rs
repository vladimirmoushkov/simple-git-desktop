//! The credential helpers that the Git settings name. The app starts none of them; what they say about saved sign-ins counts.

use super::url_settings;
use crate::config_value::{self, Choose as _, Setting};
use anyhow::Result;
use git2::Config;

/// Every `credential.helper` and `credential.<address>.helper`, in the order of the configuration, which decides: a closer
/// address does not win. (Shown without the values: one can be a piece of shell with a password in it.)
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Helpers(Vec<Setting>);

impl std::fmt::Debug for Helpers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Helpers({})", self.0.len())
    }
}

impl Helpers {
    pub(crate) fn of(config: &Config) -> Result<Helpers> {
        Ok(Helpers(config_value::settings(config, "credential", "helper").refused()?))
    }

    /// Those that count for `url` (with the user's name it has).
    fn at<'a>(&'a self, url: &'a str) -> impl Iterator<Item = &'a Setting> {
        let counts = |pattern: &[u8]| url_settings::fits_a_sign_in(pattern, url);
        self.0.iter().filter(move |found| found.middle.as_deref().is_none_or(counts))
    }

    /// Whether they are switched off for `url`: the last one that counts is empty. That takes back all before it, and Git then
    /// uses no saved sign-in and asks. Where none is set they are not off. Fails where one has no value, which Git says when it
    /// needs a sign-in, and no sooner.
    pub(crate) fn are_off(&self, url: &str) -> Result<bool> {
        let mut off = false;
        for found in self.at(url) {
            off = found.bytes().refused()?.is_empty();
        }
        Ok(off)
    }

    /// The sentence about a helper that is named for `url` and that is not run here; None when they name none but those whose
    /// saved sign-ins are read. The value is named only when it is one plain word: it can be a piece of shell with a password
    /// in it, which is never shown.
    pub(crate) fn not_used(&self, url: &str) -> Option<String> {
        let mut named: Vec<&[u8]> = Vec::new();
        for found in self.at(url) {
            match found.value.as_deref().unwrap_or_default() {
                b"" => named.clear(),
                value => named.push(value),
            }
        }
        let first = named.into_iter().find(|value| !is_read_here(value))?;
        let plain = (1..=40).contains(&first.len())
            && first.iter().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
        let name =
            std::str::from_utf8(first).ok().filter(|_| plain).map(|name| format!(" (\"{name}\")")).unwrap_or_default();
        Some(format!(
            "Your Git settings name a credential helper{name}. This app does not run credential helpers, so a sign-in saved \
             there is not used."
        ))
    }
}

/// Whether the app reads what the helper `value` saves: Git Credential Manager, by its short name or as a program with its
/// folder, which is how its own setup names it on macOS and Linux, and `wincred`, whose sign-ins are in Windows Credential
/// Manager under the same names.
fn is_read_here(value: &[u8]) -> bool {
    let Ok(value) = std::str::from_utf8(value) else { return false };
    let program = value.trim_start_matches('!').trim_matches(['"', '\'', ' ']);
    let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
    matches!(value, "manager" | "manager-core" | "wincred")
        || matches!(name.strip_suffix(".exe").unwrap_or(name), "git-credential-manager" | "git-credential-manager-core")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index_tests::common;
    use std::io::Write;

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
            let ours = Helpers::of(&config).unwrap().are_off(url).unwrap();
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
            match Helpers::of(&config).unwrap().are_off(URL) {
                Ok(off) => assert!(!off && !stops, "{pattern}"),
                Err(error) => assert!(stops && format!("{error:#}").contains(".helper"), "{pattern}: {error:#}"),
            }
        }
    }
}
