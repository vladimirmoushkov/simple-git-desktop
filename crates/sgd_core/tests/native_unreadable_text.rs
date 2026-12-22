//! Settings, state files and names a write reads that are not UTF-8, or that name something the engine cannot find: each is
//! followed as Git follows it, or stops the write by its name before anything changes. None counts as "not set".

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{CommitRequest, commit};
use sgd_core::{Cancel, Git};
use std::path::Path;
use support::*;

fn append(d: &Path, text: &[u8]) {
    use std::io::Write;
    std::fs::OpenOptions::new().append(true).open(d.join(".git/config")).unwrap().write_all(text).unwrap();
}

fn base(d: &Path) {
    write(d, "a.txt", "1\n2\n3\n");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0, &["commit", "-q", "-m", "one"]);
}

fn commit_with(git: &Git, d: &Path) -> anyhow::Result<String> {
    let request = CommitRequest { message: "m".into(), default_identity: None };
    commit(git, &location(d), &request, &Cancel::new()).map(|outcome| outcome.id)
}

// ------------------------------------------------------------------------------------------------------------- hooks

/// `core.hooksPath` in every form: the hook Git runs is the hook that runs here, or the write is refused by name.
#[cfg(unix)]
#[test]
fn a_hooks_path_is_followed_as_git_follows_it_or_refused() {
    use std::os::unix::ffi::OsStrExt;
    let bytes = |name: &[u8]| std::ffi::OsStr::from_bytes(name).to_owned();
    // (name, the setting's line below [core], the folder with a hook that says no, whether the engine may refuse)
    let cases: [(&str, &[u8], &[u8], bool); 9] = [
        ("bytes", b"hooksPath = caf\xe9\n", b"caf\xe9", false),
        ("bytes, absolute", b"hooksPath = {here}/caf\xe9\n", b"caf\xe9", false),
        ("home", b"hooksPath = ~/caf\xe9\n", b"{home}/caf\xe9", false),
        ("another user", b"hooksPath = ~root/hooks\n", b".git/hooks", true),
        ("nobody", b"hooksPath = ~no-such-user/hooks\n", b".git/hooks", true),
        ("no value", b"hooksPath\n", b".git/hooks", true),
        ("empty", b"hooksPath =\n", b".git/hooks", false),
        ("optional, there", b"hooksPath = :(optional)mine\n", b"mine", false),
        ("optional, not there", b"hooksPath = :(optional)mine\n", b".git/hooks", false),
    ];
    for (name, line, folder, may_refuse) in cases {
        let sb = Sandbox::new("unreadable_hooks");
        let pair = Pair::empty(&sb);
        let fill = |d: &Path, text: &[u8]| -> Vec<u8> {
            let mut out = text.to_vec();
            for (mark, with) in [(&b"{here}"[..], d), (&b"{home}"[..], environment().home.as_path())] {
                if let Some(at) = out.windows(mark.len()).position(|w| w == mark) {
                    out.splice(at..at + mark.len(), with.as_os_str().as_bytes().iter().copied());
                }
            }
            out
        };
        pair.both(|d| {
            base(d);
            let folder = d.join(bytes(&fill(d, folder)));
            std::fs::create_dir_all(&folder).unwrap();
            common::write_hook(folder.join("pre-commit"), "#!/bin/sh\necho no from the hook\nexit 1\n").unwrap();
            append(d, &[b"[core]\n\t", fill(d, line).as_slice()].concat());
            write(d, "a.txt", "new\n");
        });
        // (Git cannot read the settings of some cases, so the change is staged and looked at without them)
        let plain =
            |d: &Path| (std::fs::read(d.join(".git/logs/HEAD")).unwrap(), std::fs::read(d.join(".git/index")).unwrap());
        let staged = |d: &Path| {
            let config = std::fs::read(d.join(".git/config")).unwrap();
            std::fs::write(d.join(".git/config"), &config[..config.len() - fill(d, line).len()]).unwrap();
            git_ok(d, &["add", "a.txt"]);
            std::fs::write(d.join(".git/config"), config).unwrap();
        };
        pair.both(staged);
        let before = plain(&pair.native);
        let git_before = plain(&pair.git);
        let by_git = git_dated_try(&pair.git, T0 + 9, &["commit", "-q", "-m", "m"]);
        let ours = commit_with(&native_dated(T0 + 9), &pair.native);
        let said = format!("{name}: Git {}, the engine {ours:?}", by_git.text());
        match &ours {
            Ok(_) => assert!(by_git.ok(), "{said}"),
            Err(error) if sgd_core::unsupported(error).is_some() => {
                assert!(may_refuse && error.to_string().contains("core.hooksPath"), "{said}");
                assert!(plain(&pair.native) == before, "{said}: something changed");
            }
            Err(error) => {
                assert!(!by_git.ok() && by_git.text().contains("no from the hook"), "{said}");
                assert!(error.to_string().contains("no from the hook"), "{said}");
                // (both write the index with its tree objects before `pre-commit` runs)
                let (after, git_after) = (plain(&pair.native), plain(&pair.git));
                assert!(after.0 == before.0, "{said}: HEAD moved");
                assert_eq!(after.1 != before.1, git_after.1 != git_before.1, "{said}: whether the index was written");
            }
        }
    }
}
