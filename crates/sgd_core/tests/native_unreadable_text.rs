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

// ----------------------------------------------------------------------------------------------------------- branches

/// Everything Git takes for the use of a branch by a worktree, and what delete, rename, switch, `worktree add` and a fetch
/// make of it.
#[test]
fn a_branch_a_worktree_works_on_is_protected_as_git_protects_it() {
    let states = ["checked out", "rebase", "rebase, update-refs", "am", "bisect", "bisect, over", "bare main"];
    let actions = ["delete", "rename", "switch", "worktree add", "fetch"];
    let mut wrong = Vec::new();
    for state in states {
        for action in actions {
            let sb = Sandbox::new("branch_uses");
            let pair = Pair::empty(&sb);
            let beside =
                |d: &Path, what: &str| d.with_file_name(format!("{what}-{}", d.file_name().unwrap().to_str().unwrap()));
            pair.both(|d| {
                base(d);
                git_ok(d, &["switch", "-q", "-c", "lower"]);
                write(d, "b.txt", "b\n");
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0 + 1, &["commit", "-q", "-m", "b"]);
                git_ok(d, &["switch", "-q", "-c", "upper"]);
                write(d, "a.txt", "1\nupper\n3\n");
                git_dated_ok(d, T0 + 2, &["commit", "-q", "-am", "upper"]);
                git_ok(d, &["switch", "-q", "main"]);
                write(d, "a.txt", "1\nmain\n3\n");
                git_dated_ok(d, T0 + 3, &["commit", "-q", "-am", "main"]);
                // the other repository, whose `lower` is one commit further
                let far = beside(d, "far");
                git_ok(d, &["clone", "-q", "-b", "lower", d.to_str().unwrap(), far.to_str().unwrap()]);
                write(&far, "far.txt", "far\n");
                git_ok(&far, &["add", "-A"]);
                git_dated_ok(&far, T0 + 4, &["commit", "-q", "-m", "far"]);
                git_ok(d, &["remote", "add", "origin", far.to_str().unwrap()]);
                git_ok(d, &["config", "remote.origin.fetch", "+refs/heads/lower:refs/heads/lower"]);
                let tree = beside(d, "tree");
                let tree_name = tree.to_str().unwrap();
                match state {
                    "checked out" => drop(git_ok(d, &["worktree", "add", "-q", tree_name, "lower"])),
                    "rebase" | "rebase, update-refs" => {
                        // `lower` itself stops in the rebase, or is one of the branches that go with `upper`
                        let lower = state == "rebase";
                        if lower {
                            git_ok(d, &["branch", "-f", "lower", "upper"]);
                        }
                        git_ok(d, &["worktree", "add", "-q", tree_name, if lower { "lower" } else { "upper" }]);
                        let args: &[&str] =
                            if lower { &["rebase", "main"] } else { &["rebase", "--update-refs", "main"] };
                        assert_eq!(git_dated_try(&tree, T0 + 5, args).code, 1, "the rebase stops");
                    }
                    "am" => {
                        git_ok(d, &["worktree", "add", "-q", "--detach", tree_name, "main"]);
                        let patch = git_ok(d, &["format-patch", "-1", "--stdout", "upper"]);
                        write(&tree, "p.patch", &patch);
                        assert_ne!(git_dated_try(&tree, T0 + 5, &["am", "p.patch"]).code, 0, "the patch stops");
                    }
                    "bisect" | "bisect, over" => {
                        git_ok(d, &["worktree", "add", "-q", tree_name, "lower"]);
                        git_ok(&tree, &["bisect", "start"]);
                        git_ok(&tree, &["checkout", "-q", "--detach"]);
                        if state == "bisect, over" {
                            // a start that was left behind: without the log no bisect runs
                            let admin = git_dir(d).join("worktrees").join(tree.file_name().unwrap());
                            std::fs::remove_file(admin.join("BISECT_LOG")).unwrap();
                        }
                    }
                    _ => {
                        git_ok(d, &["switch", "-q", "lower"]);
                        git_ok(d, &["worktree", "add", "-q", tree_name, "main"]);
                        git_ok(d, &["config", "core.bare", "true"]);
                    }
                }
            });
            // a bare repository's own folder is nobody's checkout: the linked worktree is where the person works
            let at = |d: &Path| if state == "bare main" { beside(d, "tree") } else { d.to_path_buf() };
            let (there, here) = (at(&pair.git), at(&pair.native));
            let new = |d: &Path| beside(d, "new").to_str().unwrap().to_string();
            let args: Vec<String> = match action {
                "delete" => vec!["branch".into(), "-D".into(), "lower".into()],
                "rename" => vec!["branch".into(), "-m".into(), "lower".into(), "renamed".into()],
                "switch" => vec!["switch".into(), "lower".into()],
                "worktree add" => vec!["worktree".into(), "add".into(), new(&pair.git), "lower".into()],
                _ => vec!["fetch".into(), "origin".into()],
            };
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let by_git = git_dated_try(&there, T0 + 9, &args);
            let engine = native_dated(T0 + 9);
            let place = location(&here);
            let cancel = Cancel::new();
            let ours = match action {
                "delete" => sgd_core::native_write::delete_branch(&engine, &place, "lower", true, &cancel).map(drop),
                "rename" => {
                    sgd_core::native_write::rename_branch(&engine, &place, "lower", "renamed", &cancel).map(drop)
                }
                "switch" => sgd_core::native_write::switch_branch(&engine, &place, "lower", &cancel).map(drop),
                "worktree add" => {
                    engine.add_worktree(&place, Path::new(&new(&pair.native)), "lower", None, None, &cancel).map(drop)
                }
                _ => engine.fetch(&place, &cancel, None),
            };
            let refs = |d: &Path| git_ok(d, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads"]);
            let words = |text: String| {
                text.replace(pair.git.file_name().unwrap().to_str().unwrap(), "D")
                    .replace(pair.native.file_name().unwrap().to_str().unwrap(), "D")
            };
            let mut say = |what: &str| {
                wrong.push(format!("{state}, {action}: {what}\n  Git: {}\n  the engine: {ours:?}", by_git.text()))
            };
            if by_git.ok() != ours.is_ok() {
                say("one refuses");
            } else if refs(&pair.git) != refs(&pair.native) {
                say("the branches differ");
            } else if let Err(error) = &ours
                && sgd_core::unsupported(error).is_none()
                && !words(error.to_string()).contains(&words(by_git.stderr.lines().last().unwrap_or("?").to_string()))
            {
                say("other words");
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}
