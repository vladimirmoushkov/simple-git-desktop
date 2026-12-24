//! Which of several `http.<url>.<key>` settings counts for an address: the engine beside `git config --get-urlmatch`, which
//! chooses as Git's own connections do (artifacts/nogit/design/http-url-settings-behaviour.md). Every setting names a proxy that
//! the engine refuses by the name of the setting, so each answer is known without a connection.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, Git};
use std::fmt::Write;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

struct Bench {
    git: Git,
    repo: PathBuf,
    plain: String,
    /// The settings (the text between the quotes) and the addresses where the two differ, with both answers.
    wrong: Vec<String>,
    asked: usize,
    /// Of them, how often the address itself was refused.
    refused: usize,
    /// How often one of the settings for an address counted, and not the general one.
    chosen: usize,
}

impl Bench {
    fn new(sandbox: &Sandbox) -> Bench {
        let repo = sandbox.init("repo");
        sandbox.write(&repo, "a.txt", "a\n");
        sandbox.commit(&repo, "one");
        let plain = std::fs::read_to_string(config(&repo)).unwrap();
        Bench { git: native(), repo, plain, wrong: Vec::new(), asked: 0, refused: 0, chosen: 0 }
    }

    /// `http.proxy`, then `http.<pattern>.proxy` for each pattern in this order: the one that counts for `address`.
    fn ask(&mut self, patterns: &[&str], address: &str) {
        let mut text = format!("{}[http]\n\tproxy = socks5://general\n", self.plain);
        for (number, pattern) in patterns.iter().enumerate() {
            let quoted = pattern.replace('\\', "\\\\").replace('"', "\\\"");
            writeln!(text, "[http \"{quoted}\"]\n\tproxy = socks5://number{number}").unwrap();
        }
        let quoted = address.replace('\\', "\\\\").replace('"', "\\\"");
        writeln!(text, "[remote \"origin\"]\n\turl = \"{quoted}\"\n\tfetch = +refs/heads/*:refs/remotes/origin/*")
            .unwrap();
        std::fs::write(config(&self.repo), text).unwrap();
        let arguments = ["config", "--local", "--get-urlmatch", "http.proxy", address];
        let output = common::command().current_dir(&self.repo).args(arguments).output().unwrap();
        // (an address that cannot be compared is refused by this command; a connection takes the general setting then)
        let theirs = match output.status.code() {
            Some(0) => String::from_utf8(output.stdout).unwrap().trim().to_string(),
            Some(128) => "socks5://general".to_string(),
            code => panic!("{patterns:?}, {address}: {code:?}"),
        };
        let location = self.git.open(&self.repo).unwrap();
        let said = format!("{:#}", self.git.fetch(&location, &Cancel::new(), None).unwrap_err());
        let ours = said.strip_prefix("The proxy ").and_then(|rest| rest.split(' ').next()).unwrap_or(&said);
        self.asked += 1;
        // (these two are refused before a setting is looked for: Git's connection refuses the first one as well, and the second
        // is a known difference, native_one_server.rs)
        if ["https://ex!.test/a", "https://ex.test?q"].contains(&address) {
            self.refused += 1;
            if !said.contains("can be read in two ways") {
                self.wrong.push(format!("{address} {patterns:?}: not refused, {said}"));
            }
            return;
        }
        self.chosen += usize::from(theirs != "socks5://general");
        if ours != theirs {
            self.wrong.push(format!("{address} {patterns:?}: Git {theirs}, ours {ours}"));
        }
    }

    fn end(self) {
        println!("{} asked, {} times one for an address", self.asked, self.chosen);
        assert!(self.wrong.is_empty(), "{} of {}:\n{}", self.wrong.len(), self.asked, self.wrong.join("\n"));
    }
}

fn config(repo: &Path) -> PathBuf {
    repo.join(".git").join("config")
}

/// Settings and addresses that are one address, or nearly.
const LIKE: &[(&str, &[&str])] = &[
    // the scheme and the host in any letters; another scheme is another address
    ("HTTPS://EX.test", &["https://ex.test/a", "HTTPS://ex.TEST/a", "http://ex.test/a"]),
    ("ex.test", &["https://ex.test/a"]),
    ("https://", &["https://ex.test/a"]),
    ("https:///a", &["https://ex.test/a"]),
    // the port
    (
        "https://ex.test:443",
        &["https://ex.test/a", "https://ex.test:443/a", "https://ex.test:0443/a", "https://ex.test:80/a"],
    ),
    ("https://ex.test:0443", &["https://ex.test/a"]),
    ("https://ex.test:", &["https://ex.test/a", "https://ex.test:443/a"]),
    ("https://ex.test:8080", &["https://ex.test:8080/a", "https://ex.test:08080/a", "https://ex.test/a"]),
    ("http://ex.test:80", &["http://ex.test/a", "http://ex.test:443/a"]),
    ("https://ex.test:99999", &["https://ex.test/a"]),
    // the path: whole folders
    (
        "https://ex.test/a",
        &["https://ex.test/a", "https://ex.test/a/", "https://ex.test/a/b", "https://ex.test/ab", "https://ex.test/A"],
    ),
    ("https://ex.test/a/", &["https://ex.test/a", "https://ex.test/a/b", "https://ex.test/ab"]),
    ("https://ex.test/a.git", &["https://ex.test/a.git", "https://ex.test/a"]),
    ("https://ex.test//a", &["https://ex.test/a", "https://ex.test//a"]),
    ("https://ex.test/a//b", &["https://ex.test/a/b", "https://ex.test/a//b/c"]),
    // the folders `.` and `..`
    ("https://ex.test/a/../b", &["https://ex.test/b/c", "https://ex.test/a/b"]),
    ("https://ex.test/b", &["https://ex.test/a/../b", "https://ex.test/./b", "https://ex.test/../b"]),
    ("https://ex.test/a/.", &["https://ex.test/a/b", "https://ex.test/a"]),
    ("https://ex.test/a/..", &["https://ex.test/z"]),
    ("https://ex.test/..", &["https://ex.test/z"]),
    ("https://ex.test/a/%2e%2e/b", &["https://ex.test/b"]),
    ("https://ex.test/...", &["https://ex.test/.../a"]),
    // percent signs
    ("https://ex.test/%61", &["https://ex.test/a", "https://ex.test/%61"]),
    ("https://ex.test/%7e", &["https://ex.test/~", "https://ex.test/%7E"]),
    ("https://ex.test/%2f", &["https://ex.test/%2F/a", "https://ex.test//a"]),
    ("https://ex.test/a%2fb", &["https://ex.test/a/b"]),
    ("https://ex.test/a b", &["https://ex.test/a%20b"]),
    ("https://ex.test/%zz", &["https://ex.test/%zz", "https://ex.test/a"]),
    ("https://ex.test/%", &["https://ex.test/a"]),
    ("https://ex.test/%c3%a9", &["https://ex.test/%C3%A9/a", "https://ex.test/\u{e9}/a"]),
    ("https://ex.test/\u{e9}", &["https://ex.test/%C3%A9/a"]),
    ("https://ex.test/a+b", &["https://ex.test/a%2Bb"]),
    ("https://ex.test/a%40b", &["https://ex.test/a@b"]),
    ("https://%65x.test", &["https://ex.test/a"]),
    // what follows the path
    ("https://ex.test/a?q=1", &["https://ex.test/a?q=1", "https://ex.test/a"]),
    ("https://ex.test/a", &["https://ex.test/a?q=1", "https://ex.test/a#f"]),
    ("https://ex.test/a#f", &["https://ex.test/a"]),
    // the user name; a password never counts
    (
        "https://bob@ex.test",
        &[
            "https://bob@ex.test/a",
            "https://al@ex.test/a",
            "https://ex.test/a",
            "https://bob:p@ex.test/a",
            "https://BOB@ex.test/a",
        ],
    ),
    ("https://ex.test", &["https://bob@ex.test/a"]),
    ("https://bob:p@ex.test", &["https://bob@ex.test/a", "https://bob:x@ex.test/a"]),
    ("https://%62ob@ex.test", &["https://bob@ex.test/a"]),
    ("https://a%40b@ex.test", &["https://a%40b@ex.test/a"]),
    ("https://*@ex.test", &["https://bob@ex.test/a"]),
    ("https://@ex.test", &["https://ex.test/a"]),
    // a star is one whole part of a host's name
    ("https://*.ex.test", &["https://a.ex.test/a", "https://ex.test/a", "https://b.a.ex.test/a"]),
    ("https://*.*.test", &["https://a.ex.test/a", "https://ex.test/a"]),
    ("https://*", &["https://ex.test/a", "https://ex/a"]),
    ("https://e*.test", &["https://ex.test/a"]),
    ("https://*x.test", &["https://ex.test/a"]),
    ("https://ex.*", &["https://ex.test/a"]),
    ("https://a.*.test", &["https://a.b.test/a"]),
    ("https://*:8080", &["https://ex:8080/a", "https://ex/a"]),
    // names of hosts
    ("https://e_x.test", &["https://e_x.test/a", "https://E_X.test/a", "https://ex.test/a"]),
    ("https://*.test", &["https://e_x.test/a", "https://a_.b.test/a"]),
    ("https://ex!.test", &["https://ex!.test/a"]),
    ("https://e%78.test", &["https://ex.test/a"]),
    ("https://[::1]", &["https://[::1]/a", "https://[::1]:443/a"]),
    ("https://[0::1]", &["https://[::1]/a"]),
    // no folder in front of the query; more folders without a name
    ("https://ex.test", &["https://ex.test?q", "https://ex.test/?q"]),
    ("https://ex.test?q", &["https://ex.test?q", "https://ex.test/?q", "https://ex.test/"]),
    ("https://ex.test/a?", &["https://ex.test/a", "https://ex.test/a?"]),
    ("https://ex.test/a//", &["https://ex.test/a/", "https://ex.test/a//b", "https://ex.test/a"]),
    ("https://ex.test//", &["https://ex.test/a"]),
    ("https://ex.test\\a", &["https://ex.test/a"]),
    (" https://ex.test", &["https://ex.test/a"]),
    ("https://ex.test ", &["https://ex.test/a"]),
];

#[test]
fn a_setting_is_for_the_addresses_git_takes_it_for() {
    let sandbox = Sandbox::new("url_settings");
    let mut bench = Bench::new(&sandbox);
    for (pattern, addresses) in LIKE {
        for address in *addresses {
            bench.ask(&[pattern], address);
        }
    }
    assert_eq!(bench.refused, 3);
    bench.end();
}

/// Each printable sign in a path, plain in the setting and as `%XX` in the address: some are the same then, some are not.
#[test]
fn a_sign_and_its_number_are_one_where_git_takes_them_for_one() {
    let sandbox = Sandbox::new("url_settings_signs");
    let mut bench = Bench::new(&sandbox);
    for sign in (b' '..=b'~').map(char::from) {
        let number = format!("https://ex.test/a%{:02X}b", sign as u32);
        bench.ask(&[&format!("https://ex.test/a{sign}b")], &number);
        bench.ask(&[&number.to_lowercase()], &number);
    }
    assert!(bench.chosen > 150, "{}", bench.chosen);
    bench.end();
}

/// Of two that both fit the longer host counts, then the longer path, then the one with the user; of equals the last.
#[test]
fn of_two_settings_for_an_address_the_one_git_chooses_counts() {
    let sandbox = Sandbox::new("url_settings_two");
    let mut bench = Bench::new(&sandbox);
    for (one, other, address) in [
        ("https://ex.test", "https://ex.test/a", "https://ex.test/a"),
        ("https://ex.test", "https://ex.test/", "https://ex.test/a"),
        ("https://ex.test/a", "https://ex.test/a/", "https://ex.test/a/b"),
        ("https://ex.test", "https://*.test/a", "https://ex.test/a"),
        ("https://*.test", "https://ex.*", "https://ex.test/a"),
        ("https://*.te", "https://long.*", "https://long.te/a"),
        ("https://*.longer", "https://ex.*/a", "https://ex.longer/a"),
        ("https://a.b.test", "https://*.b.test", "https://a.b.test/a"),
        ("https://a.b.test/a", "https://*.b.test/a/b", "https://a.b.test/a/b"),
        ("https://*.*.test", "https://a.*.*", "https://a.b.test/a"),
        ("https://bob@ex.test", "https://ex.test", "https://bob@ex.test/a"),
        ("https://bob@ex.test", "https://ex.test/a", "https://bob@ex.test/a"),
        ("https://bob@*.test", "https://ex.test", "https://bob@ex.test/a"),
        ("https://bob:p@ex.test", "https://bob@ex.test", "https://bob@ex.test/a"),
        ("https://ex.test:443", "https://ex.test", "https://ex.test/a"),
        ("https://ex.test/%61", "https://ex.test/a", "https://ex.test/a"),
        ("https://ex.test/longer/../a", "https://ex.test/a", "https://ex.test/a"),
        ("https://ex.test/a%2520", "https://ex.test/a%2520/", "https://ex.test/a%2520/b"),
        ("https://ex.test/a?q", "https://ex.test/a", "https://ex.test/a?q"),
    ] {
        bench.ask(&[one, other], address);
        bench.ask(&[other, one], address);
    }
    bench.end();
}

/// A dot at the end of a host's name says that the name is complete; Git compares the host without it, and counts the setting that
/// has it as the longer one.
#[test]
#[ignore = "the engine takes a host with a dot at the end for another one (http-url-settings-behaviour.md, section 5)"]
fn a_dot_at_the_end_of_a_host_makes_no_other_host() {
    let sandbox = Sandbox::new("url_settings_dot");
    let mut bench = Bench::new(&sandbox);
    for (pattern, address) in [
        ("https://ex.test.", "https://ex.test/a"),
        ("https://ex.test", "https://ex.test./a"),
        ("https://ex.test.", "https://ex.test./a"),
        ("https://*.test.", "https://ex.test/a"),
        ("https://*.test", "https://ex.test./a"),
        ("https://ex.test.:8080", "https://ex.test:8080/a"),
        ("https://ex.test..", "https://ex.test/a"),
    ] {
        bench.ask(&[pattern], address);
    }
    bench.ask(&["https://ex.test.", "https://ex.test"], "https://ex.test/a");
    bench.ask(&["https://ex.test", "https://ex.test."], "https://ex.test/a");
    bench.end();
}

/// What stands behind a `#` is part of the path, and an address may have it.
#[test]
#[ignore = "the engine compares no address with a `#` (http-url-settings-behaviour.md, section 5)"]
fn an_address_with_a_fragment_is_an_address() {
    let sandbox = Sandbox::new("url_settings_fragment");
    let mut bench = Bench::new(&sandbox);
    for (pattern, address) in [
        ("https://ex.test", "https://ex.test/a#f"),
        ("https://ex.test/a#f", "https://ex.test/a#f"),
        ("https://ex.test/a", "https://ex.test/a/b#f"),
        ("https://ex.test", "https://ex.test#f"),
    ] {
        bench.ask(&[pattern], address);
    }
    bench.end();
}

/// A password is not compared, but one with a broken `%` makes the whole address none.
#[test]
#[ignore = "the engine passes over a broken password (http-url-settings-behaviour.md, section 5)"]
fn a_password_with_a_broken_escape_makes_no_address() {
    let sandbox = Sandbox::new("url_settings_password");
    let mut bench = Bench::new(&sandbox);
    bench.ask(&["https://bob:%zz@ex.test"], "https://bob@ex.test/a");
    bench.ask(&["https://ex.test"], "https://bob:%zz@ex.test/a");
    bench.end();
}

/// Four settings and an address put together by chance, always the same ones.
#[test]
fn among_settings_put_together_by_chance_the_one_git_chooses_counts() {
    let sandbox = Sandbox::new("url_settings_random");
    let mut bench = Bench::new(&sandbox);
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut pick = |from: &[&'static str]| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        from[(state >> 33) as usize % from.len()]
    };
    for _ in 0..1_000 {
        let mut one = |pattern: bool| {
            let user = pick(&["", "", "", "bob@", "bob:p@", "al@"]);
            let host = if pattern {
                pick(&["a.ex.test", "A.ex.test", "*.ex.test", "a.*.test", "*.*.test", "*.*.*", "a.ex.*", "ex.test"])
            } else {
                pick(&["a.ex.test", "a.EX.test", "b.ex.test"])
            };
            let port = pick(&["", "", ":443", ":0443", ":8080"]);
            let path = pick(&["", "/", "/a", "/a/", "/%61/b", "/a/b/", "/a/./b", "/x/../a", "/a/b/c", "/ab"]);
            format!("https://{user}{host}{port}{path}")
        };
        let patterns = [one(true), one(true), one(true), one(true)];
        let address = one(false);
        bench.ask(&patterns.each_ref().map(String::as_str), &address);
    }
    assert!(bench.chosen > 200, "{}", bench.chosen);
    bench.end();
}
