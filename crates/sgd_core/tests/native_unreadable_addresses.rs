//! Addresses, address rules and names of remotes that are not UTF-8 text. Git works with bytes: it pushes to and fetches from
//! the folder they name. An engine that takes such a setting for "not set" uses what is left, and that is **another
//! repository**. So each case compares which repository received the branch (or was fetched from): the one Git chose, or a
//! refusal that names the setting with every repository unchanged. An odd setting that does not matter to the operation
//! does not stop it.
//!
//! Not on Windows and macOS, whose file systems hold no such name.
#![cfg(all(unix, not(target_os = "macos")))]

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, RemoteRewrite, network_refused};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const FOLDERS: [(&str, &[u8]); 3] = [("odd", b"odd-\xe9.git"), ("right", b"right.git"), ("wrong", b"wrong.git")];

/// A clone on `main` one commit ahead of three bare repositories.
struct Side {
    sandbox: Sandbox,
    work: PathBuf,
}

impl Side {
    /// `settings` is added to the clone's configuration, with `{odd}`, `{right}` and `{wrong}` replaced by the folders.
    fn new(settings: &[u8]) -> Side {
        let sandbox = Sandbox::new("unreadable_addresses");
        let work = sandbox.init("work");
        sandbox.write(&work, "a.txt", "a\n");
        sandbox.commit(&work, "one");
        let side = Side { work, sandbox };
        for (name, _) in FOLDERS {
            let folder = side.folder(name);
            std::fs::create_dir(&folder).unwrap();
            run(&folder, &["init", "--quiet", "--bare", "-b", "main"]);
            run(&folder, &["fetch", "--quiet", side.work.to_str().unwrap(), "main:main"]);
            // what a fetch brings says which repository was asked
            run(&folder, &["update-ref", &format!("refs/heads/only-{name}"), "main"]);
        }
        side.sandbox.write(&side.work, "b.txt", "b\n");
        side.sandbox.commit(&side.work, "two");
        side.configure(&side.work.join(".git").join("config"), settings);
        side
    }

    fn folder(&self, name: &str) -> PathBuf {
        let (_, bytes) = FOLDERS.iter().find(|(known, _)| *known == name).unwrap();
        self.sandbox.root.join(OsStr::from_bytes(bytes))
    }

    fn configure(&self, file: &Path, settings: &[u8]) {
        let mut text = std::fs::read(file).unwrap_or_default();
        let mut rest = settings;
        while let Some(first) = rest.first() {
            let named = FOLDERS.iter().find(|(name, _)| rest.starts_with(format!("{{{name}}}").as_bytes()));
            match named {
                Some((name, _)) => {
                    text.extend(self.folder(name).as_os_str().as_bytes());
                    rest = &rest[name.len() + 2..];
                }
                None => {
                    text.push(*first);
                    rest = &rest[1..];
                }
            }
        }
        std::fs::write(file, text).unwrap();
    }

    /// The bare repositories whose `main` is the clone's.
    fn holding(&self) -> Vec<&'static str> {
        let head = run(&self.work, &["rev-parse", "HEAD"]);
        let has = |name: &str| run(&self.folder(name), &["rev-parse", "main"]) == head;
        FOLDERS.iter().map(|(name, _)| *name).filter(|name| has(name)).collect()
    }

    fn references(&self) -> Vec<String> {
        FOLDERS.iter().map(|(name, _)| run(&self.folder(name), &["for-each-ref"])).collect()
    }

    /// The repositories something was fetched from, by the remote-tracking references.
    fn fetched(&self) -> String {
        let format = "--format=%(refname:lstrip=2)";
        let mut list = common::command();
        list.args(["for-each-ref", format, "refs/remotes/**/only-*"]).current_dir(&self.work);
        let names = list.output().unwrap().stdout;
        String::from_utf8_lossy(&names).lines().collect::<Vec<_>>().join(" ")
    }
}

/// The settings, where Git goes, and the setting the engine names when it refuses (None: it goes where Git goes).
type Case = (&'static str, &'static [u8], &'static [&'static str], Option<&'static str>);

const PUSHES: &[Case] = &[
    ("pushurl", b"[remote \"origin\"]\nurl = {wrong}\npushurl = {odd}\n", &["odd"], Some("remote.origin.pushurl")),
    (
        "one of several push addresses",
        b"[remote \"origin\"]\nurl = {wrong}\npushurl = {right}\npushurl = {odd}\n",
        &["odd", "right"],
        Some("remote.origin.pushurl"),
    ),
    (
        "one of several addresses",
        b"[remote \"origin\"]\nurl = {odd}\nurl = {wrong}\n",
        &["odd", "wrong"],
        Some("remote.origin.url"),
    ),
    (
        "the base of a pushInsteadOf rule",
        b"[url \"{odd}\"]\npushInsteadOf = {wrong}\n[remote \"origin\"]\nurl = {wrong}\n",
        &["odd"],
        Some("odd-\u{fffd}.git.pushinsteadof"),
    ),
    (
        "the base of an insteadOf rule",
        b"[url \"{odd}\"]\ninsteadOf = {wrong}\n[remote \"origin\"]\nurl = {wrong}\n",
        &["odd"],
        Some("odd-\u{fffd}.git.insteadof"),
    ),
    (
        "the remote a branch follows",
        b"[branch \"main\"]\nremote = r\xe9mote\nmerge = refs/heads/main\n[remote \"r\xe9mote\"]\nurl = {right}\n\
          [remote \"origin\"]\nurl = {wrong}\n[push]\ndefault = upstream\n",
        &["right"],
        Some("branch.main.remote"),
    ),
    (
        "a rule turns an odd address into text",
        b"[url \"{right}\"]\ninsteadOf = {odd}\n[remote \"origin\"]\nurl = {wrong}\npushurl = {odd}\n",
        &["right"],
        None,
    ),
    (
        "an odd address before an empty one, which empties the list",
        b"[remote \"origin\"]\nurl = {wrong}\npushurl = {odd}\npushurl =\npushurl = {right}\n",
        &["right"],
        None,
    ),
    (
        "odd settings that do not matter to this push",
        b"[url \"/n\xe9ver/\"]\ninsteadOf = never:\n[url \"/never/\"]\npushInsteadOf = n\xe9ver:\n\
          [remote \"other\"]\nurl = {odd}\npushurl = {odd}\n[remote \"\xe9\"]\nurl = \xe9\n\
          [branch \"other\"]\nremote = \xe9\n[http \"http://\xe9/\"]\nsslCAInfo = \xe9\n\
          [remote \"origin\"]\nurl = {odd}\npushurl = {right}\n",
        &["right"],
        None,
    ),
];

fn check(case: &Case, went: Vec<&str>, unchanged: bool, result: anyhow::Result<()>) -> Option<String> {
    let (name, _, git, refusal) = case;
    let good = match (&result, refusal) {
        (Ok(()), None) => went == *git,
        (Err(error), Some(setting)) => {
            unchanged && network_refused(error).is_some_and(|refused| refused.setting.to_lowercase().ends_with(setting))
        }
        _ => false,
    };
    (!good).then(|| format!("{name}: Git went to {git:?}, the engine to {went:?} (unchanged: {unchanged}): {result:?}"))
}

#[test]
fn a_push_goes_to_the_repository_git_pushes_to_or_nowhere() {
    let git = common::native(Vec::new());
    let mut failures = Vec::new();
    for case in PUSHES {
        let theirs = Side::new(case.1);
        match case.3 {
            Some("branch.main.remote") => run(&theirs.work, &["push", "--quiet"]),
            _ => run(&theirs.work, &["push", "--quiet", "origin", "main"]),
        };
        assert_eq!(theirs.holding(), case.2, "{}: what Git does", case.0);

        let ours = Side::new(case.1);
        let before = ours.references();
        let result = git.push(&git.open(&ours.work).unwrap(), "main", Some("origin"), None);
        failures.extend(check(case, ours.holding(), ours.references() == before, result));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_remote_rewrite_with_a_push_address_that_is_not_text_is_refused() {
    let git = common::native(Vec::new());
    let side = Side::new(
        b"[remote \"origin\"]\nurl = {wrong}\npushurl = {right}\npushurl = {odd}\n\
          [branch \"main\"]\nremote = origin\nmerge = refs/heads/main\n",
    );
    let before = side.references();
    let rewrite = RemoteRewrite {
        branch: "main".to_string(),
        local_commit: run(&side.work, &["rev-parse", "HEAD"]).trim().to_string(),
        remote: "origin".to_string(),
        remote_ref: "refs/heads/main".to_string(),
        expected_remote_commit: run(&side.folder("right"), &["rev-parse", "main"]).trim().to_string(),
        push_url: side.folder("right").to_str().unwrap().to_string(),
    };
    let result = git.rewrite_remote(&git.open(&side.work).unwrap(), &rewrite, None, &Cancel::new(), None);
    assert_eq!(side.references(), before, "{result:?}");
    let error = result.unwrap_err();
    assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, "remote.origin.pushurl");
}

const FETCH: &str = "fetch = +refs/heads/*:refs/remotes/";

#[test]
fn a_fetch_asks_the_repository_git_asks_or_none() {
    let git = common::native(Vec::new());
    let cases: Vec<(&str, Vec<u8>, &str, Option<&str>)> = vec![
        (
            "the first address",
            [b"[remote \"origin\"]\nurl = {odd}\nurl = {wrong}\n", FETCH.as_bytes(), b"origin/*\n"].concat(),
            "origin/only-odd",
            Some("remote.origin.url"),
        ),
        (
            "a later address and the push address do not matter",
            [b"[remote \"origin\"]\nurl = {right}\nurl = {odd}\npushurl = {odd}\n", FETCH.as_bytes(), b"origin/*\n"].concat(),
            "origin/only-right",
            None,
        ),
        (
            "another remote does not matter",
            [
                b"[remote \"origin\"]\nurl = {right}\n",
                FETCH.as_bytes(),
                b"origin/*\n[remote \"\xe9\"]\nurl = {odd}\nfetch = \xe9\ntagOpt = \xe9\n[url \"{odd}\"]\ninsteadOf = other:\n",
            ]
            .concat(),
            "origin/only-right",
            None,
        ),
        (
            "the remote of the current branch",
            [
                b"[branch \"main\"]\nremote = \xe9\n[remote \"origin\"]\nurl = {wrong}\n",
                FETCH.as_bytes(),
                b"origin/*\n[remote \"\xe9\"]\nurl = {right}\n",
                FETCH.as_bytes(),
                b"second/*\n",
            ]
            .concat(),
            "second/only-right",
            Some("branch.main.remote"),
        ),
        (
            "the only remote",
            [b"[remote \"\xe9\"]\nurl = {right}\n", FETCH.as_bytes(), b"second/*\n"].concat(),
            "second/only-right",
            Some("remote.\u{fffd}.url"),
        ),
        (
            "what to fetch",
            [
                b"[remote \"origin\"]\nurl = {right}\n",
                FETCH.as_bytes(),
                b"origin/*\nfetch = +refs/heads/*:refs/remotes/\xe9/*\n",
            ]
            .concat(),
            "origin/only-right \u{fffd}/only-right",
            Some("remote.origin.fetch"),
        ),
    ];
    let mut failures = Vec::new();
    for (name, settings, asked, refusal) in cases {
        let theirs = Side::new(&settings);
        run(&theirs.work, &["fetch", "--quiet"]);
        assert_eq!(theirs.fetched(), asked, "{name}: what Git does");
        let ours = Side::new(&settings);
        let result = git.fetch(&git.open(&ours.work).unwrap(), &Cancel::new(), None);
        let found = ours.fetched();
        let good = match (&result, refusal) {
            (Ok(_), None) => found == asked,
            (Err(error), Some(setting)) => {
                found.is_empty() && network_refused(error).is_some_and(|refused| refused.setting == setting)
            }
            _ => false,
        };
        if !good {
            failures.push(format!("{name}: Git fetched {asked}, the engine {found:?}: {result:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The settings of a branch whose own name is not text are its settings all the same.
#[test]
fn a_fetch_on_a_branch_whose_name_is_not_text_follows_its_settings() {
    let git = common::native(Vec::new());
    let settings = [
        b"[branch \"b\xe9\"]\nremote = second\nmerge = refs/heads/main\n[remote \"origin\"]\nurl = {wrong}\n",
        FETCH.as_bytes(),
        b"origin/*\n[remote \"second\"]\nurl = {right}\n",
        FETCH.as_bytes(),
        b"second/*\n",
    ]
    .concat();
    let mut found = Vec::new();
    for engine in [false, true] {
        let side = Side::new(&settings);
        let folder = side.work.join(".git");
        let commit = run(&side.work, &["rev-parse", "HEAD"]);
        std::fs::write(folder.join(OsStr::from_bytes(b"refs/heads/b\xe9")), commit).unwrap();
        std::fs::write(folder.join("HEAD"), b"ref: refs/heads/b\xe9\n").unwrap();
        if engine {
            git.fetch(&git.open(&side.work).unwrap(), &Cancel::new(), None).unwrap();
        } else {
            run(&side.work, &["fetch", "--quiet"]);
        }
        let head = std::fs::read_to_string(folder.join("FETCH_HEAD")).unwrap();
        let for_merge = head.lines().filter(|line| !line.contains("not-for-merge")).count();
        found.push((side.fetched(), for_merge));
    }
    assert_eq!(found[0], ("second/only-right".to_string(), 1), "what Git does");
    assert_eq!(found[0], found[1]);
}

/// A local push target: the hooks Git's `receive-pack` runs there are in the folder all worktrees share, or where
/// `core.hooksPath` says; `receive.*` may be in `config.worktree`.
#[test]
fn a_local_target_that_runs_hooks_is_refused_however_it_is_named() {
    let git = common::native(Vec::new());
    let origin: &[u8] = b"[remote \"origin\"]\nurl = {right}\n";
    let linked: &[u8] = b"[remote \"origin\"]\nurl = {right}/worktrees/linked\n";
    // the target's name, its configuration, the folder of the refusing hook, its name; whether Git pushes; the refusal
    type Target =
        (&'static str, &'static [u8], &'static [u8], Option<&'static [u8]>, &'static str, Option<&'static str>);
    let cases: [Target; 6] = [
        ("linked worktree", linked, b"", Some(b"hooks"), "pre-receive", Some("hooks/pre-receive")),
        (
            "a folder that is not text",
            origin,
            b"[core]\nhooksPath = m\xefne\n",
            Some(b"m\xefne"),
            "pre-receive",
            Some("hooks/pre-receive"),
        ),
        ("a relative folder", origin, b"[core]\nhooksPath = mine\n", Some(b"mine"), "update", Some("hooks/update")),
        ("a folder with other hooks", origin, b"[core]\nhooksPath = mine\n", Some(b"mine"), "pre-commit", None),
        (
            "a folder instead of the usual one",
            origin,
            b"[core]\nhooksPath = none\n",
            Some(b"hooks"),
            "pre-receive",
            None,
        ),
        ("no value", origin, b"[core]\nhooksPath\n", None, "", Some("core.hooksPath")),
    ];
    let mut failures = Vec::new();
    for (name, remote, settings, folder, hook, refusal) in cases {
        for engine in [false, true] {
            let side = Side::new(remote);
            let target = side.folder("right");
            run(&target, &["worktree", "add", "--quiet", "--detach", side.sandbox.path(&["linked"]).to_str().unwrap()]);
            if let Some(folder) = folder {
                let folder = target.join(OsStr::from_bytes(folder));
                std::fs::create_dir_all(&folder).unwrap();
                common::write_hook(folder.join(hook), "#!/bin/sh\nexit 1\n").unwrap();
            }
            side.configure(&target.join("config"), settings);
            // (read from the file: Git itself may not start with this configuration)
            let main = || std::fs::read_to_string(target.join("refs/heads/main")).unwrap();
            let before = main();
            if engine {
                let result = git.push(&git.open(&side.work).unwrap(), "main", Some("origin"), None);
                let refused = result.as_ref().err().and_then(network_refused).map(|refused| refused.setting.clone());
                if refused.as_deref() != refusal || (main() != before) != refusal.is_none() {
                    failures.push(format!("{name}: {result:?} (changed: {})", main() != before));
                }
            } else {
                let mut push = common::command();
                push.args(["push", "--quiet", "origin", "main"]).current_dir(&side.work);
                let pushed = push.output().unwrap().status.success();
                assert_eq!((pushed, main() != before), (refusal.is_none(), refusal.is_none()), "{name}: what Git does");
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_receive_setting_in_the_configuration_of_a_worktree_is_seen() {
    let git: Git = common::native(Vec::new());
    let side = Side::new(b"[remote \"origin\"]\nurl = {right}\n");
    let target = side.folder("right");
    run(&target, &["config", "extensions.worktreeConfig", "true"]);
    run(&target, &["config", "--worktree", "receive.denyNonFastForwards", "true"]);
    assert!(target.join("config.worktree").is_file());
    let before = side.references();
    let error = git.push(&git.open(&side.work).unwrap(), "main", Some("origin"), None).unwrap_err();
    assert_eq!(network_refused(&error).unwrap_or_else(|| panic!("{error:#}")).setting, "receive.denynonfastforwards");
    assert_eq!(side.references(), before);
}

/// A fetch writes who made it into the reflogs: Git writes the bytes of the name, the engine refuses it by its setting
/// before it asks the remote. A name that does not count, behind one that does, stops nothing.
#[test]
fn a_fetch_never_records_somebody_else_for_a_name_that_is_not_text() {
    let origin = "[remote \"origin\"]\nurl = {right}\nfetch = +refs/heads/*:refs/remotes/origin/*\n";
    let cases: [(&[u8], Option<&str>); 5] = [
        (b"[user]\nname = J\xf6rg\n", Some("user.name")),
        (b"[user]\nemail = j\xf6rg@example.com\n", Some("user.email")),
        (b"[committer]\nname = J\xf6rg\n", Some("committer.name")),
        (b"[committer]\nname = Other\n[user]\nname = J\xf6rg\n", None),
        (b"[author]\nname = J\xf6rg\n", None),
    ];
    let git = common::native(Vec::new());
    for (settings, refusal) in cases {
        let side = Side::new(&[origin.as_bytes(), b"[core]\nlogAllRefUpdates = true\n", settings].concat());
        let case = settings.escape_ascii().to_string();
        let result = git.fetch(&git.open(&side.work).unwrap(), &Cancel::new(), None);
        match refusal {
            Some(setting) => {
                let error = result.expect_err(&case);
                assert!(format!("{error:#}").contains(setting), "{case}: {error:#}");
                assert_eq!(side.fetched(), "", "{case}");
                assert!(!side.work.join(".git/FETCH_HEAD").exists(), "{case}");
            }
            None => {
                result.unwrap_or_else(|error| panic!("{case}: {error:#}"));
                let log = side.work.join(".git/logs/refs/remotes/origin/main");
                let ours = std::fs::read(&log).unwrap();
                std::fs::remove_dir_all(side.work.join(".git/logs/refs/remotes")).unwrap();
                run(&side.work, &["update-ref", "-d", "refs/remotes/origin/main"]);
                run(&side.work, &["fetch", "--quiet", "origin"]);
                let gits = std::fs::read(&log).unwrap();
                let who = |log: &[u8]| {
                    let text = String::from_utf8_lossy(log).into_owned();
                    text[82..text.find('>').unwrap()].to_string()
                };
                assert_eq!(who(&ours), who(&gits), "{case}");
            }
        }
    }
}

/// The engine opens no repository in a folder whose name is not text, so it clones none into one: refused before the server
/// is asked, with nothing made. (Git clones there.)
#[test]
fn a_clone_into_a_folder_whose_real_path_is_not_text_makes_nothing() {
    let sandbox = Sandbox::new("clone_odd_place");
    let odd = sandbox.root.join(OsStr::from_bytes(b"pl\xe9ce"));
    std::fs::create_dir(&odd).unwrap();
    let link = sandbox.path(&["link"]);
    std::os::unix::fs::symlink(&odd, &link).unwrap();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let address = format!("http://127.0.0.1:{}/a.git", server.local_addr().unwrap().port());
    let git = common::native(Vec::new());
    let empty = link.join("empty");
    std::fs::create_dir(&empty).unwrap();
    for target in [link.join("new"), link.join("a").join("b"), empty.clone(), odd.join("direct")] {
        for noticing in [false, true] {
            let result = if noticing {
                git.clone_repository_noticing(&address, &target, None, &Cancel::new(), None).map(drop)
            } else {
                git.clone_repository(&address, &target, &Cancel::new(), None).map(drop)
            };
            let said = format!("{:#}", result.unwrap_err());
            assert!(said.contains("is not UTF-8 text"), "{}: {said}", target.display());
        }
    }
    let left: Vec<_> = std::fs::read_dir(&odd).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["empty"]);
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);
    assert!(server.accept().is_err(), "the server was asked");
}

#[test]
fn a_remote_whose_name_is_not_text_is_told_apart() {
    let side = Side::new(b"[remote \"r\xe9mote\"]\nurl = {right}\n[remote \"origin\"]\nurl = {right}\n");
    let git = common::native(Vec::new());
    let location = git.open(&side.work).unwrap();
    assert_eq!(git.list_remotes(&location).unwrap(), ["origin"]);
    assert_eq!(git.unusable_remotes(&location).unwrap(), ["r\u{fffd}mote"]);
}
