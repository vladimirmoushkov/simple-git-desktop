//! `save_remote` (`remote add` and `remote set-url`) without Git, against Git as the oracle: two copies of one
//! repository, the same configuration text in each, the same call; the configuration file's bytes, the outcome
//! (success or Git's exit code and message) and the folder's other files must be the same.
//!
//! A configuration this code refuses by name is a pass only where the case says it must refuse; a refusal anywhere
//! else fails, so nothing is skipped silently.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{GitError, Remote, unsupported};
use std::path::Path;
use support::*;

const CORE: &str = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n";

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Done,
    Failed(i32, String),
    Refused,
}

fn git_outcome(dir: &Path, add: bool, name: &str, url: &str) -> Outcome {
    let out = git_try(dir, &["remote", if add { "add" } else { "set-url" }, "--", name, url]);
    if out.ok() {
        return Outcome::Done;
    }
    Outcome::Failed(out.code, first_error_line(&out.stderr, url))
}

fn first_error_line(stderr: &str, url: &str) -> String {
    let wanted = stderr
        .lines()
        .find(|line| line.starts_with("error: ") || line.starts_with("fatal: ") && !line.contains("could not set"))
        .unwrap_or("");
    wanted.replace(url, "<url>")
}

fn native_outcome(dir: &Path, add: bool, name: &str, url: &str) -> Outcome {
    let git = native();
    // A configuration libgit2 itself cannot read (a bad escape): the checkout cannot be opened, nothing is written.
    let Ok(location) = git.open(dir) else { return Outcome::Refused };
    let remote = Remote { name: name.to_string(), url: url.to_string(), account: String::new() };
    match git.save_remote(&location, &remote, add) {
        Ok(()) => Outcome::Done,
        Err(error) => {
            if unsupported(&error).is_some() {
                return Outcome::Refused;
            }
            match error.downcast_ref::<GitError>() {
                Some(e) => {
                    assert!(!e.message.contains(url) || url.is_empty(), "the address is in an error: {}", e.message);
                    Outcome::Failed(
                        e.exit_code,
                        e.message
                            .lines()
                            .find(|l| {
                                l.starts_with("error: ") || l.starts_with("fatal: ") && !l.contains("could not set")
                            })
                            .unwrap_or("")
                            .to_string(),
                    )
                }
                None => panic!("an error that is neither Git's nor a refusal: {error:#}"),
            }
        }
    }
}

struct Pair {
    _sb: Sandbox,
    git: std::path::PathBuf,
    native: std::path::PathBuf,
}

impl Pair {
    fn new(name: &str) -> Pair {
        let sb = Sandbox::new(name);
        let make = |folder: &str| {
            let dir = sb.path(folder);
            std::fs::create_dir_all(&dir).unwrap();
            git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
            dir
        };
        let (git, native) = (make("git"), make("native"));
        Pair { _sb: sb, git, native }
    }

    /// Both copies get the same configuration text and nothing else of the previous case.
    fn reset(&self, config: &str) {
        for dir in [&self.git, &self.native] {
            let admin = git_dir(dir);
            std::fs::write(admin.join("config"), config).unwrap();
            for leftover in ["config.lock", "inc.cfg", "config.worktree"] {
                let _ = std::fs::remove_file(admin.join(leftover));
            }
            let _ = std::fs::remove_dir_all(admin.join("remotes"));
        }
    }
}

fn config_bytes(dir: &Path) -> Vec<u8> {
    std::fs::read(git_dir(dir).join("config")).unwrap()
}

fn show(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace('\r', "\\r").replace('\n', "\\n\n")
}

/// The steps on both copies; `refuse`: the configuration is one this code must refuse.
fn compare(pair: &Pair, label: &str, config: &str, steps: &[(bool, &str, &str)], refuse: bool, extra: &dyn Fn(&Path)) {
    pair.reset(config);
    let (g, n) = (&pair.git, &pair.native);
    extra(g);
    extra(n);
    for (index, (add, name, url)) in steps.iter().enumerate() {
        let before = config_bytes(n);
        let expected = git_outcome(g, *add, name, url);
        let actual = native_outcome(n, *add, name, url);
        let context = format!(
            "{label} step {index} ({} {name:?} {url:?})\n--- config before\n{}\n--- git config after\n{}\n--- native config after\n{}",
            if *add { "add" } else { "set-url" },
            show(&before),
            show(&config_bytes(g)),
            show(&config_bytes(n))
        );
        if actual == Outcome::Refused {
            assert!(refuse, "an unexpected refusal: {context}");
            assert_eq!(config_bytes(n), before, "a refusal changed the file: {context}");
            assert!(!git_dir(n).join("config.lock").exists(), "a refusal left config.lock");
            return;
        }
        assert!(!refuse, "this configuration must be refused, but the call went on: {context}");
        assert_eq!(actual, expected, "outcome: {context}");
        assert_eq!(config_bytes(n), config_bytes(g), "bytes: {context}");
        assert!(!git_dir(n).join("config.lock").exists(), "config.lock left behind: {context}");
    }
}

fn no_extra(_: &Path) {}

/// Git reads a configuration that is not UTF-8, and writes the remote into it with every other byte as it was.
#[test]
fn a_configuration_that_is_not_utf_8_gets_the_bytes_git_writes() {
    let pair = Pair::new("remote_save_bytes");
    pair.reset("");
    let bytes = [CORE.as_bytes(), b"[user]\n\tname = J\xf6rg\n[remote \"o\"]\n\turl = caf\xe9 ; \xff\n"].concat();
    for dir in [&pair.git, &pair.native] {
        std::fs::write(git_dir(dir).join("config"), &bytes).unwrap();
    }
    for (add, name, url) in [(true, "new", "https://example.com/\u{fc}.git"), (false, "o", "https://example.com/a.git")]
    {
        assert_eq!(native_outcome(&pair.native, add, name, url), git_outcome(&pair.git, add, name, url));
        assert_eq!(
            config_bytes(&pair.native).escape_ascii().to_string(),
            config_bytes(&pair.git).escape_ascii().to_string(),
            "{name}"
        );
    }
}

#[test]
fn add_and_set_url_write_the_bytes_git_writes() {
    let configs: Vec<(&str, String)> = vec![
        ("plain", CORE.to_string()),
        ("no trailing newline", "[core]\n\tbare = false".to_string()),
        ("empty file", String::new()),
        ("crlf", "[core]\r\n\tbare = false\r\n[remote \"o\"]\r\n\turl = A\r\n\tfetch = f\r\n".to_string()),
        ("crlf no newline at end", "[core]\r\n\tbare = false\r\n[remote \"o\"]\r\n\turl = A".to_string()),
        ("comments around", format!("# top\n{CORE}[remote \"o\"]\n  # c\n\turl = A ; why\n\n# tail\n[x]\n\ty=1\n")),
        ("spaced and shouting", format!("{CORE}[remote \"o\"]\n    URL   =    \"A;b\"   ; cmt\n")),
        (
            "several sections",
            format!(
                "{CORE}[remote \"o\"]\n[remote \"o\"]\n\tfetch = f\n[remote \"p\"]\n\turl=z\n[REMOTE \"o\"]\n\tpushurl=p\n# end"
            ),
        ),
        ("empty section last", format!("{CORE}[remote \"o\"]\n\tfetch = f\n[remote \"o\"]\n")),
        ("empty section only", format!("{CORE}[remote \"o\"]\n")),
        ("section with only comments", format!("{CORE}[remote \"o\"]\n\t# only\n\n[x]\n\ta=1\n")),
        ("header with a comment", format!("{CORE}[remote \"o\"] # hdr\n\tfetch = f\n")),
        ("entry on the header line", format!("{CORE}[remote \"o\"] fetch = f\n[x]\n")),
        ("url on the header line", format!("{CORE}[remote \"o\"] url = f\n[x]\n")),
        ("pushurl and url", format!("{CORE}[remote \"o\"]\n\turl = A\n\tpushurl = P\n\tfetch = +a:b\n")),
        ("two urls", format!("{CORE}[remote \"o\"]\n\turl = A\n\turl = B\n")),
        ("two urls in two sections", format!("{CORE}[remote \"o\"]\n\turl = A\n[remote \"o\"]\n\turl = B\n")),
        (
            "url in the last of two sections",
            format!("{CORE}[remote \"o\"]\n\tfetch = f\n[remote \"o\"]\n\turl = B\n[y]\n\ta=1\n"),
        ),
        ("other remotes only", format!("{CORE}[remote \"p\"]\n\turl = P\n[remote \"q\"]\n\turl = Q\n")),
        ("section name by case", format!("{CORE}[Remote \"o\"]\n\tURL = A\n")),
        ("subsection by case", format!("{CORE}[remote \"O\"]\n\turl = A\n")),
        ("quoted name", format!("{CORE}[remote \"a\\\"b\"]\n\turl = A\n")),
        ("tabs and odd spacing", format!("{CORE}[remote\t\"o\"]\t\n\t\turl\t=\tA\t\n")),
        ("variable with no value elsewhere", format!("{CORE}[x]\n\tflag\n[remote \"o\"]\n\turl = A\n")),
        ("long unicode comment", format!("{CORE}# zażółć gęślą jaźń\n[remote \"o\"]\n\turl = A # コメント\n")),
        ("a blank line at the end", format!("{CORE}[remote \"o\"]\n\turl = A\n\n")),
        ("remote entry in the middle of the file", "[a]\n\tb=1\n[remote \"o\"]\n\turl = A\n[c]\n\td=2\n".to_string()),
    ];
    let names = ["o", "a\"b", "x/y", "döner"];
    let urls = [
        "https://example.com/a.git",
        "ssh://git@example.com/x y.git",
        " leading",
        "trailing ",
        "a;b",
        "a#b",
        "q\"b",
        "back\\slash",
        "tab\there",
        "ünï.git",
        "../relative/path",
        "C:\\dev\\repo",
        "new\nline",
        "http://example.com/x",
    ];
    let pair = Pair::new("remote_matrix");
    // (where capitals do not count: `o` beside `O` would share its folder in refs/remotes. Git adds it, this engine does not.)
    std::fs::write(pair.git.join("probe"), "").unwrap();
    let one_name = pair.git.join("PROBE").exists();
    for (label, config) in &configs {
        for name in names {
            for add in [true, false] {
                for (i, url) in urls.iter().enumerate() {
                    // every URL on the first name of the first configuration, a few elsewhere keeps the run short
                    if (name != "o" || *label != "plain") && i % 4 != 0 {
                        continue;
                    }
                    if one_name && add && (*label, name) == ("subsection by case", "o") {
                        pair.reset(config);
                        let said = native_outcome(&pair.native, add, name, url);
                        assert!(
                            matches!(&said, Outcome::Failed(3, text) if text.contains("a remote named 'O' already exists")),
                            "{said:?}"
                        );
                        assert_eq!(config_bytes(&pair.native), config.as_bytes(), "a refusal changed the file");
                        continue;
                    }
                    compare(&pair, &format!("{label} / {name}"), config, &[(add, name, url)], false, &no_extra);
                }
            }
        }
    }
}

/// A value that ends in an escaped backslash is not a line that continues: it is saved and read back as Git does, and a
/// later save in a file that has such a line goes on.
#[test]
fn a_value_ending_in_a_backslash_is_saved_and_read_back_as_git_does() {
    let pair = Pair::new("remote_backslash");
    for (label, config) in
        [("plain", CORE.to_string()), ("a line already there", format!("{CORE}[remote \"p\"]\n\turl = C:\\\\x\\\\\n"))]
    {
        compare(
            &pair,
            label,
            &config,
            &[
                (true, "o", "C:\\dir\\repo\\"),
                (false, "o", "D:\\x\\\\"),
                (false, "o", "plain"),
                (true, "q", "back\\"),
                (false, "p", "E:\\y\\"),
            ],
            false,
            &no_extra,
        );
    }
}

#[test]
fn sequences_of_saves_leave_the_same_file() {
    // a tiny deterministic generator
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % bound as u64) as usize
    };
    let pair = Pair::new("remote_sequences");
    let seeds = [
        CORE.to_string(),
        format!("{CORE}[remote \"o\"]\n\turl = A\n"),
        format!("{CORE}[remote \"p\"]\n\turl = P\n\tfetch = f\n# end"),
        "[core]\r\n\tbare = false\r\n".to_string(),
        String::new(),
    ];
    let names = ["o", "p", "q", "a b", "x/y", "a\"b"];
    let urls = ["https://example.com/1.git", "ssh://host/2 3", "a;b", " z", "../r", "u#v"];
    for round in 0..60 {
        let config = &seeds[next(seeds.len())];
        let length = 1 + next(4);
        let steps: Vec<(bool, &str, &str)> =
            (0..length).map(|_| (next(2) == 0, names[next(names.len())], urls[next(urls.len())])).collect();
        compare(&pair, &format!("sequence {round}"), config, &steps, false, &no_extra);
    }
}

#[test]
fn what_it_cannot_read_the_way_git_does_is_refused_by_name() {
    let pair = Pair::new("remote_refused");
    let refused: Vec<(&str, String)> = vec![
        ("continued value", format!("{CORE}[remote \"o\"]\n\turl = A\\\n  B\n\tfetch = f\n")),
        ("legacy header", format!("{CORE}[remote.o]\n\turl = A\n")),
        ("byte order mark", format!("\u{feff}{CORE}[remote \"o\"]\n\turl = A\n")),
        ("value before a section", "a = 1\n[remote \"o\"]\n\turl = A\n".to_string()),
        ("valueless url", format!("{CORE}[remote \"o\"]\n\turl\n")),
        ("bad escape", format!("{CORE}[remote \"o\"]\n\turl = a\\qb\n")),
        ("open quote", format!("{CORE}[remote \"o\"]\n\turl = \"abc\n")),
        ("underscore key", format!("{CORE}[remote \"o\"]\n\ta_b = 1\n")),
    ];
    for (label, config) in &refused {
        compare(&pair, label, config, &[(false, "o", "https://example.com/z.git")], true, &no_extra);
    }
}

#[test]
fn a_remote_known_only_to_an_include_or_the_worktree_config_follows_git() {
    let pair = Pair::new("remote_includes");
    // set-url on a remote that exists only in an included file: Git adds the url to the repository's own file
    let extra_include = |dir: &Path| {
        std::fs::write(git_dir(dir).join("inc.cfg"), "[remote \"o\"]\n\turl = included\n\tfetch = +a:b\n").unwrap();
    };
    let include_config = format!("{CORE}[include]\n\tpath = inc.cfg\n");
    compare(
        &pair,
        "include set-url",
        &include_config,
        &[(false, "o", "https://example.com/n.git")],
        false,
        &extra_include,
    );
    compare(&pair, "include add", &include_config, &[(true, "o", "https://example.com/n.git")], false, &extra_include);
    compare(
        &pair,
        "include add other",
        &include_config,
        &[(true, "p", "https://example.com/n.git")],
        false,
        &extra_include,
    );
    compare(
        &pair,
        "include then set twice",
        &include_config,
        &[(false, "o", "u1"), (false, "o", "u2")],
        false,
        &extra_include,
    );
    // the worktree config counts only when extensions.worktreeConfig is on
    let worktree = |dir: &Path| {
        std::fs::write(git_dir(dir).join("config.worktree"), "[remote \"w\"]\n\turl = in-worktree\n").unwrap();
    };
    let on = "[core]\n\trepositoryformatversion = 1\n\tbare = false\n[extensions]\n\tworktreeConfig = true\n";
    compare(&pair, "worktree config on, set-url", on, &[(false, "w", "https://example.com/w.git")], false, &worktree);
    compare(&pair, "worktree config on, add", on, &[(true, "w", "https://example.com/w.git")], false, &worktree);
    compare(
        &pair,
        "worktree config off, set-url",
        CORE,
        &[(false, "w", "https://example.com/u.git")],
        false,
        &worktree,
    );
    compare(&pair, "worktree config off, add", CORE, &[(true, "w", "https://example.com/u.git")], false, &worktree);
    // a legacy remotes/<name> file is Git's business, not ours
    let legacy = |dir: &Path| {
        std::fs::create_dir_all(git_dir(dir).join("remotes")).unwrap();
        std::fs::write(git_dir(dir).join("remotes").join("old"), "URL: legacy\n").unwrap();
    };
    compare(&pair, "legacy remotes file", CORE, &[(true, "old", "https://example.com/u.git")], true, &legacy);
}

#[test]
fn a_lock_somebody_else_holds_is_reported_and_left_alone() {
    let pair = Pair::new("remote_lock_dir");
    let dir = pair.native.clone();
    pair.reset(CORE);
    std::fs::write(git_dir(&dir).join("config.lock"), "").unwrap();
    let remote = Remote { name: "o".into(), url: "https://example.com/n.git".into(), account: String::new() };
    let error = native().save_remote(&location(&dir), &remote, true).unwrap_err();
    assert!(sgd_core::native_write::lock_held(&error).is_some(), "{error:#}");
    assert!(git_dir(&dir).join("config.lock").exists(), "the other program's lock was removed");
    assert_eq!(config_bytes(&dir), CORE.as_bytes());
}

#[test]
fn no_error_shows_an_address_with_a_password() {
    let pair = Pair::new("remote_secret");
    let dir = pair.native.clone();
    pair.reset(&format!("{CORE}[remote \"o\"]\n\turl = A\n\turl = B\n"));
    let secret = "ssh://user:hunter2@example.com/x.git";
    let remote = Remote { name: "o".into(), url: secret.into(), account: String::new() };
    let error = native().save_remote(&location(&dir), &remote, false).unwrap_err();
    assert!(!format!("{error:#}").contains("hunter2"), "{error:#}");
    let remote = Remote { name: "o".into(), url: secret.into(), account: String::new() };
    let error = native().save_remote(&location(&dir), &remote, true).unwrap_err();
    assert!(!format!("{error:#}").contains("hunter2"), "{error:#}");
}

#[test]
fn where_capitals_do_not_count() {
    common::again_where_capitals_do_not_count(&[]);
}
