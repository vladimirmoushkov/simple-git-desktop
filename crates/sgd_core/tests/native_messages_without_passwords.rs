//! No message of a fetch, a pull, a push, a clone or a connection test shows a password, wherever in the settings the address
//! with it stands and however it is written wrongly. Every address leads to 127.0.0.1, port 1, or to no server at all.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::Path;
use support::*;

const PASSWORD: &str = "s3cret";

/// Addresses with a password that lead nowhere, each odd in its own way.
const ADDRESSES: &[&str] = &[
    "http://me:s3cret@127.0.0.1:1/a.git",
    "https://me:s3cret@127.0.0.1:1/a.git",
    "http://me:s3cret@127.0.0.1:99999/a.git",
    "http://me:s3cret@127.0.0.1:port/a.git",
    "http://me:s3cret@[::1/a.git",
    "http://me:s3cret@/a.git",
    "http://me:s3cret@",
    "http://me:x/s3cret@127.0.0.1:1/a.git",
    "http://me:x@s3cret@127.0.0.1:1/a.git",
    "http://me:s3cret%00@127.0.0.1:1/a.git",
    "http://me:s3cret@127.0.0.1:1/a%0Ab.git",
    "http://me:s3cret@127.0.0.1:1/a.git\\nb",
    "http://me:s3cret\\nx@127.0.0.1:1/a.git",
    " http://me:s3cret@127.0.0.1:1/a.git",
    "foo::http://me:s3cret@127.0.0.1:1/a.git",
    "foo://me:s3cret@127.0.0.1:1/a.git",
    "ssh://me:s3cret@127.0.0.1:1/a.git",
    "ssh://me:s3cret@-host/a.git",
    "ftp://me:s3cret@127.0.0.1:1/a.git",
    "git://me:s3cret@127.0.0.1:1/a.git",
    "file://me:s3cret@127.0.0.1/a.git",
];

/// The settings an address is put into (`ADDRESS`).
const SETTINGS: &[(&str, &str)] = &[
    ("the address", "[remote \"two\"]\n\turl = \"ADDRESS\"\n\tfetch = +refs/heads/*:refs/remotes/two/*\n"),
    ("the push address", "[remote \"two\"]\n\turl = ../server\n\tpushurl = \"ADDRESS\"\n"),
    ("a push rule", "[remote \"two\"]\n\turl = ../server\n\tpush = \"ADDRESS\"\n"),
    ("a negative push rule", "[remote \"two\"]\n\turl = ../server\n\tpush = \"^ADDRESS\"\n"),
    ("a fetch rule", "[remote \"two\"]\n\turl = ../server\n\tfetch = \"ADDRESS\"\n"),
    ("a negative fetch rule", "[remote \"two\"]\n\turl = ../server\n\tfetch = \"^ADDRESS\"\n"),
    ("a fetch rule with two sides", "[remote \"two\"]\n\turl = ../server\n\tfetch = \"refs/heads/side:ADDRESS\"\n"),
    ("a rule for addresses", "[url \"ADDRESS\"]\n\tinsteadOf = there\n[remote \"two\"]\n\turl = there\n"),
    ("a rule without a value", "[url \"ADDRESS\"]\n\tinsteadOf\n[remote \"two\"]\n\turl = there\n"),
    ("a rule for push addresses", "[url \"ADDRESS\"]\n\tpushInsteadOf = ../\n[remote \"two\"]\n\turl = ../server\n"),
    ("the name of the remote", "[remote \"ADDRESS\"]\n\turl = ../nowhere\n[branch \"main\"]\n\tremote = \"ADDRESS\"\n"),
    ("the followed remote", "[branch \"main\"]\n\tremote = \"ADDRESS\"\n"),
    ("the followed branch", "[remote \"two\"]\n\turl = ../server\n[branch \"main\"]\n\tmerge = \"ADDRESS\"\n"),
    ("the push remote", "[remote \"two\"]\n\turl = ../server\n[remote]\n\tpushDefault = \"ADDRESS\"\n"),
    ("the proxy", "[http]\n\tproxy = \"ADDRESS\"\n[remote \"two\"]\n\turl = http://127.0.0.1:1/a.git\n"),
    (
        "settings of a server",
        "[http \"ADDRESS\"]\n\tsslVerify = perhaps\n[remote \"two\"]\n\turl = http://127.0.0.1:1/a.git\n",
    ),
    ("a protocol", "[remote \"two\"]\n\turl = http://127.0.0.1:1/a.git\n[protocol]\n\tallow = \"ADDRESS\"\n"),
    ("the submodules of a push", "[remote \"two\"]\n\turl = ../server\n[push]\n\trecurseSubmodules = \"ADDRESS\"\n"),
    ("the remote's HEAD", "[remote \"two\"]\n\turl = ../server\n\tfollowRemoteHEAD = \"ADDRESS\"\n"),
    ("the tags", "[remote \"two\"]\n\turl = ../server\n\ttagOpt = \"ADDRESS\"\n\tprune = \"ADDRESS\"\n"),
];

fn configured(folder: &Path, settings: &str) {
    let base = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n";
    let follows = "[branch \"main\"]\n\tremote = two\n\tmerge = refs/heads/main\n";
    std::fs::write(folder.join(".git/config"), format!("{base}{follows}{settings}")).unwrap();
}

#[test]
fn no_message_of_a_transfer_shows_a_password() {
    let sandbox = Sandbox::new("messages_without_passwords");
    let (server, ours) = (sandbox.path("server"), sandbox.path("ours"));
    for folder in [&server, &ours] {
        std::fs::create_dir_all(folder).unwrap();
        git_ok(folder, &["init", "-q", "--initial-branch=main"]);
        git_dated_ok(folder, T0, &["commit", "-q", "--allow-empty", "-m", "one"]);
    }
    git_ok(&server, &["config", "receive.denyCurrentBranch", "refuse"]);
    let mut shown = Vec::new();
    let mut refused = 0;
    let mut look = |case: &str, what: &str, said: Vec<String>| {
        refused += usize::from(!said.is_empty());
        shown
            .extend(said.iter().filter(|text| text.contains(PASSWORD)).map(|text| format!("{case}, {what}: {text}\n")));
    };
    fn said<T>(result: anyhow::Result<T>) -> Vec<String> {
        result.err().map(|error| vec![format!("{error:#}"), error.to_string()]).unwrap_or_default()
    }
    // Windows tries a refused connection for two seconds: there each place gets a quarter of the addresses, and each address
    // a quarter of the places.
    let every = if cfg!(windows) { 4 } else { 1 };
    for (row, (place, settings)) in SETTINGS.iter().enumerate() {
        for address in ADDRESSES.iter().skip(row % every).step_by(every) {
            let case = format!("{place}, {address:?}");
            configured(&ours, &settings.replace("ADDRESS", address));
            let (git, cancel) = (native(), Cancel::new());
            let progress = std::cell::RefCell::new(Vec::new());
            let report = |step: sgd_core::Progress| progress.borrow_mut().extend(step.detail);
            let at = match git.open(&ours) {
                Ok(at) => at,
                Err(error) => {
                    look(&case, "open", said::<()>(Err(error)));
                    continue;
                }
            };
            match git.fetch_noticing(&at, Some(&report), &cancel, None) {
                Ok(notices) => look(&case, "fetch, a notice", notices),
                Err(error) => look(&case, "fetch", said::<()>(Err(error))),
            }
            look(&case, "pull", said(git.pull_with_progress(&at, Some(&report), &cancel, None)));
            for (what, to) in [("push", None), ("first push", Some("two"))] {
                look(&case, what, said(git.push_with_progress(&at, "main", to, Some(&report), &cancel, None)));
            }
            for name in ["two", *address] {
                look(&case, "connection test", said(git.check_remote(&at, name, &cancel, None)));
            }
            look(&case, "remotes", said(git.list_remotes(&at)));
            let named = |name: &str, url: &str| sgd_core::Remote {
                name: name.to_string(),
                url: url.to_string(),
                account: String::new(),
            };
            for (what, add) in [("new remote", true), ("changed remote", false)] {
                look(&case, what, said(git.save_remote(&at, &named(address, "../server"), add)));
            }
            look(&case, "changed address", said(git.save_remote(&at, &named("none", address), false)));
            look(&case, "remote", said(git.get_remote(&at, address)));
            look(&case, "page", said(git.get_remote_page(&at, None)));
            look(&case, "progress", progress.take());
        }
    }
    // (typed, not from the settings: the escapes are the characters themselves)
    for (number, address) in ADDRESSES.iter().enumerate() {
        let address = address.replace("\\n", "\n");
        let target = sandbox.path(&format!("clone-{number}"));
        look(
            &format!("{address:?}"),
            "clone",
            said(native().clone_repository(&address, &target, &Cancel::new(), None)),
        );
    }
    assert!(refused > 500 / every, "only {refused} refusals");
    assert!(shown.is_empty(), "{} messages show the password:\n{}", shown.len(), shown.concat());
}
