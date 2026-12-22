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

/// The refusal of a write that named `setting` and changed nothing in `d`.
fn refused<T: std::fmt::Debug>(what: &str, result: anyhow::Result<T>, setting: &str, before: &str, d: &Path) {
    let error = result.expect_err(what);
    assert!(sgd_core::unsupported(&error).is_some(), "{what}: {error:#}");
    assert!(error.to_string().contains(setting), "{what}: {error:#}");
    assert_eq!(snapshot(d), before, "{what}: something changed");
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

// ----------------------------------------------------------------------------------------------------------- identity

type Write = fn(&Git, &Path) -> anyhow::Result<()>;

/// Every write that records who made it, on a repository with a staged change, a second branch and a stash.
const WRITES: [(&str, Write); 5] = [
    ("commit", |git, d| commit_with(git, d).map(drop)),
    ("switch", |git, d| sgd_core::native_write::switch_branch(git, &location(d), "side", &Cancel::new()).map(drop)),
    ("merge", |git, d| {
        let head = head_id(d);
        sgd_core::native_write::merge_branch(git, &location(d), "main", &head, "side", None, &Cancel::new()).map(drop)
    }),
    ("stash", |git, d| git.stash(&location(d), None, false, &Cancel::new()).map(drop)),
    ("cherry-pick", |git, d| {
        let side = git_ok(d, &["rev-parse", "side"]).trim().to_string();
        git.cherry_pick(&location(d), &[side], &sgd_core::CherryPickOptions::default(), None, &Cancel::new()).map(drop)
    }),
];

fn identity_fixture(d: &Path, staged: bool) {
    base(d);
    git_ok(d, &["switch", "-q", "-c", "side"]);
    write(d, "side.txt", "side\n");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 1, &["commit", "-q", "-m", "side"]);
    git_ok(d, &["switch", "-q", "main"]);
    write(d, "main.txt", "main\n");
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 2, &["commit", "-q", "-m", "main"]);
    if staged {
        write(d, "a.txt", "new\n");
        git_ok(d, &["add", "a.txt"]);
    }
}

fn is_staged(write: &str) -> bool {
    matches!(write, "commit" | "stash")
}

/// A name or address that is not UTF-8 is never passed over for the next setting.
#[test]
fn a_name_that_is_not_utf_8_is_named_not_replaced() {
    let user = &b"[user]\n\tname = General User\n\temail = general@example.com\n"[..];
    // (the settings, the one that is refused, whether only a commit asks for it)
    let cases: [(&[u8], &str, bool); 5] = [
        (b"[author]\n\tname = J\xf6rg Author\n", "author.name", true),
        (b"[author]\n\temail = j\xf6rg@example.com\n", "author.email", true),
        (b"[committer]\n\tname = J\xf6rg Author\n", "committer.name", false),
        (b"[committer]\n\temail = j\xf6rg@example.com\n", "committer.email", false),
        (b"[user]\n\tname = J\xf6rg User\n", "user.name", false),
    ];
    for (settings, named, only_author) in cases {
        for (what, act) in WRITES {
            // a switch writes a reflog entry, whose name is the committer's; a pick keeps the author it picks
            if only_author && matches!(what, "switch" | "cherry-pick") {
                continue;
            }
            let sb = Sandbox::new("unreadable_identity");
            let pair = Pair::empty(&sb);
            identity_fixture(&pair.native, is_staged(what));
            append(&pair.native, user);
            append(&pair.native, settings);
            let before = snapshot(&pair.native);
            refused(&format!("{named}, {what}"), act(&native(), &pair.native), named, &before, &pair.native);
        }
    }
    // one that a readable setting or variable goes before is not asked
    let sb = Sandbox::new("unreadable_identity");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        identity_fixture(d, true);
        append(d, b"[user]\n\tname = J\xf6rg User\n[author]\n\tname = Ada\n[committer]\n\tname = Ada\n");
    });
    git_ok(&pair.git, &["commit", "-q", "-m", "m"]);
    commit_with(&native(), &pair.native).unwrap();
    let who = |d: &Path| git_ok(d, &["log", "-1", "--format=%an <%ae> / %cn <%ce>"]);
    assert_eq!(who(&pair.git), who(&pair.native));
}

/// The same for the variables of the process, and for `i18n.commitEncoding`.
#[cfg(unix)]
#[test]
fn a_variable_that_is_not_utf_8_is_named_not_replaced() {
    use std::os::unix::ffi::OsStrExt;
    const CHILD: &str = "SGD_UNREADABLE_VARIABLE";
    if let Ok(name) = std::env::var(CHILD) {
        let sb = Sandbox::new("unreadable_variable");
        let pair = Pair::empty(&sb);
        identity_fixture(&pair.native, true);
        let before = snapshot(&pair.native);
        refused(&name, commit_with(&native(), &pair.native), &name, &before, &pair.native);
        return;
    }
    for name in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "GIT_AUTHOR_DATE"]
    {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_variable_that_is_not_utf_8_is_named_not_replaced", "--nocapture"])
            .env(CHILD, name)
            .env(name, std::ffi::OsStr::from_bytes(b"J\xf6rg"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
    }
}

#[test]
fn a_commit_encoding_that_is_not_utf_8_text_is_refused() {
    let sb = Sandbox::new("unreadable_encoding");
    let pair = Pair::empty(&sb);
    identity_fixture(&pair.native, true);
    append(&pair.native, b"[i18n]\n\tcommitEncoding = latin\xf6\n");
    let before = snapshot(&pair.native);
    refused("encoding", commit_with(&native(), &pair.native), "i18n.commitEncoding", &before, &pair.native);
}

// ------------------------------------------------------------------------------------------------------------- merges

/// A conflicted path that is not UTF-8 has its stages and no stage 0, as with Git.
#[cfg(target_os = "linux")]
#[test]
fn a_conflicted_name_that_is_not_utf_8_leaves_no_stage_0() {
    use std::os::unix::ffi::OsStrExt;
    let sb = Sandbox::new("unreadable_stages");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        let file = d.join(std::ffi::OsStr::from_bytes(b"f\xe9.txt"));
        std::fs::write(&file, "1\n2\n3\n4\n5\n").unwrap();
        base(d);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        std::fs::remove_file(&file).unwrap();
        git_dated_ok(d, T0 + 1, &["commit", "-q", "-am", "side"]);
        git_ok(d, &["switch", "-q", "main"]);
        std::fs::write(&file, "1\n2\n3\n4\nx\n").unwrap();
        git_dated_ok(d, T0 + 2, &["commit", "-q", "-am", "main"]);
    });
    assert_eq!(git_dated_try(&pair.git, T0 + 9, &["merge", "--no-edit", "side"]).code, 1);
    let head = head_id(&pair.native);
    let ours = sgd_core::native_write::merge_branch(
        &native_dated(T0 + 9),
        &pair.location(),
        "main",
        &head,
        "side",
        None,
        &Cancel::new(),
    );
    assert!(ours.is_err(), "a conflict");
    assert_eq!(git_ok(&pair.git, &["ls-files", "-s"]), git_ok(&pair.native, &["ls-files", "-s"]));
    assert_eq!(git_ok(&pair.git, &["status", "--porcelain"]), git_ok(&pair.native, &["status", "--porcelain"]));
}

/// The merge attributes of a file with a byte that is not UTF-8 count, wherever Git reads them.
#[test]
fn merge_attributes_count_in_a_file_that_is_not_utf_8() {
    merge_attributes(&["info", "setting", "another user's"]);
}

/// The person's standard file is one for the whole process: its cases have a process of their own.
#[test]
fn merge_attributes_count_in_the_standard_file() {
    const CHILD: &str = "SGD_STANDARD_ATTRIBUTES";
    if std::env::var_os(CHILD).is_some() {
        return merge_attributes(&["standard", "standard, replaced"]);
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "merge_attributes_count_in_the_standard_file", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn merge_attributes(places: &[&str]) {
    let mut wrong = Vec::new();
    for rule in
        ["*.txt -merge", "*.txt merge=binary", "*.txt merge=union", "*.txt conflict-marker-size=20", "*.txt text"]
    {
        for &place in places {
            let sb = Sandbox::new("unreadable_attributes");
            let pair = Pair::empty(&sb);
            let standard = environment().home.join("xdg/git/attributes");
            let text = [&b"# Gr\xf6\xdfe\n"[..], rule.as_bytes(), b"\n"].concat();
            pair.both(|d| {
                base(d);
                std::fs::create_dir_all(d.join(".git/info")).unwrap();
                match place {
                    "info" => std::fs::write(d.join(".git/info/attributes"), &text).unwrap(),
                    "setting" => {
                        std::fs::write(d.join(".git/mine"), &text).unwrap();
                        git_ok(d, &["config", "core.attributesFile", d.join(".git/mine").to_str().unwrap()]);
                    }
                    "another user's" => {}
                    _ => {
                        std::fs::create_dir_all(standard.parent().unwrap()).unwrap();
                        std::fs::write(&standard, &text).unwrap();
                        if place == "standard, replaced" {
                            std::fs::write(d.join(".git/mine"), "# nothing\n").unwrap();
                            git_ok(d, &["config", "core.attributesFile", d.join(".git/mine").to_str().unwrap()]);
                        }
                    }
                }
                git_ok(d, &["switch", "-q", "-c", "side"]);
                write(d, "a.txt", "1\nside\n3\n");
                git_dated_ok(d, T0 + 1, &["commit", "-q", "-am", "side"]);
                git_ok(d, &["switch", "-q", "main"]);
                write(d, "a.txt", "1\nmain\n3\n");
                git_dated_ok(d, T0 + 2, &["commit", "-q", "-am", "main"]);
            });
            let head = head_id(&pair.native);
            if place == "another user's" {
                pair.both(|d| append(d, b"[core]\n\tattributesFile = ~no-such-user/attributes\n"));
            }
            let by_git = git_dated_try(&pair.git, T0 + 9, &["merge", "--no-edit", "refs/heads/side"]);
            let engine = native_dated(T0 + 9);
            let at = pair.location();
            let ours = sgd_core::native_write::merge_branch(&engine, &at, "main", &head, "side", None, &Cancel::new());
            let declined = matches!(&ours, Err(error) if sgd_core::unsupported(error).is_some());
            let (theirs_text, our_text) = (read(&pair.git, "a.txt"), read(&pair.native, "a.txt"));
            let right = if declined { our_text == "1\nmain\n3\n" } else { theirs_text == our_text };
            // (declined where no attribute asks for it would be as wrong)
            let asked = place == "another user's" || (rule != "*.txt text" && place != "standard, replaced");
            if !right || declined != asked {
                wrong.push(format!(
                    "{place}, {rule}: Git {} {theirs_text:?}, the engine {ours:?} {our_text:?}",
                    by_git.code
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

// --------------------------------------------------------------------------------------------------------- state files

/// An `abort-safety` that says nothing usable stops the abort, with the sequence and the branch as they were.
#[test]
fn an_abort_that_cannot_read_where_the_pick_was_keeps_the_sequence() {
    for (name, content) in
        [("not UTF-8", &b"\xff\xfe\n"[..]), ("empty", b""), ("a word", b"main\n"), ("a folder", b"/")]
    {
        let sb = Sandbox::new("unreadable_safety");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            base(d);
            git_ok(d, &["switch", "-q", "-c", "side"]);
            for (at, text) in ["1\nside\n3\n", "1\nside again\n3\n"].iter().enumerate() {
                write(d, "b.txt", text);
                write(d, "a.txt", text);
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0 + 1 + at as i64, &["commit", "-q", "-m", "side"]);
            }
            git_ok(d, &["switch", "-q", "main"]);
            write(d, "a.txt", "1\nmain\n3\n");
            git_dated_ok(d, T0 + 9, &["commit", "-q", "-am", "main"]);
            assert_eq!(git_dated_try(d, T0 + 10, &["cherry-pick", "side~1", "side"]).code, 1, "fixture");
            let safety = git_dir(d).join("sequencer/abort-safety");
            std::fs::remove_file(&safety).unwrap();
            match name {
                "a folder" => std::fs::create_dir(&safety).unwrap(),
                _ => std::fs::write(&safety, content).unwrap(),
            }
        });
        let before = snapshot(&pair.native);
        let by_git = git_dated_try(&pair.git, T0 + 20, &["cherry-pick", "--abort"]);
        let ours = native_dated(T0 + 20).abort_cherry_pick(&pair.location(), None, &Cancel::new());
        assert_eq!(by_git.code, 128, "{name}: {}", by_git.text());
        let error = ours.expect_err(name).to_string();
        let start = by_git.stderr.trim().split("sequencer").next().unwrap().split('/').next().unwrap();
        assert!(error.starts_with(start.trim_end_matches(".git")), "{name}: Git {}, the engine {error}", by_git.text());
        assert_eq!(snapshot(&pair.native), before, "{name}: something changed");
        for d in [&pair.git, &pair.native] {
            assert!(git_dir(d).join("sequencer/todo").is_file(), "{name}: the sequence is gone");
        }
    }
}

/// The stash list with a name in packed-refs that is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn stashes_are_listed_beside_a_packed_name_that_is_not_utf_8() {
    use std::os::unix::ffi::OsStrExt;
    let sb = Sandbox::new("unreadable_packed");
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        base(d);
        let tag = d.join(".git/refs/tags").join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
        std::fs::write(tag, format!("{}\n", head_id(d))).unwrap();
        write(d, "a.txt", "changed\n");
        git_dated_ok(d, T0 + 1, &["stash", "push", "-q", "-m", "mine"]);
        git_ok(d, &["pack-refs", "--all"]);
    });
    assert_eq!(git_ok(&pair.git, &["stash", "list"]).lines().count(), 1);
    let listed = native().stashes(&pair.location()).unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
}
