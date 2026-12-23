//! Settings, state files and names a write reads that are not UTF-8, or that name something the engine cannot find: each is
//! followed as Git follows it, or stops the write by its name before anything changes. None counts as "not set".

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::{CommitRequest, commit};
use sgd_core::{Cancel, CherryPickOptions, Git};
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
        // (macOS makes no folder whose name is not UTF-8)
        if cfg!(not(target_os = "linux")) && !folder.is_ascii() {
            continue;
        }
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
            let status = |d: &Path| git_ok(d, &["status", "--porcelain"]) + &git_ok(d, &["ls-files", "-s"]);
            let right = if declined {
                our_text == "1\nmain\n3\n"
            } else {
                // (another user's folder is where nobody can look: the merge is then declined)
                theirs_text == our_text && status(&pair.git) == status(&pair.native)
            };
            // (declined where no attribute asks for it would be as wrong; the merge attributes are followed)
            let asked =
                place == "another user's" || (rule == "*.txt conflict-marker-size=20" && place != "standard, replaced");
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

// ----------------------------------------------------------------------------------------------------------- messages

/// A cherry-pick of `side` that stops on a conflict in a.txt, resolved and staged.
fn resolved_pick(d: &Path, side: impl Fn(&Path)) {
    base(d);
    git_ok(d, &["switch", "-q", "-c", "side"]);
    write(d, "a.txt", "1\nside\n3\n");
    side(d);
    git_ok(d, &["switch", "-q", "main"]);
    write(d, "a.txt", "1\nmain\n3\n");
    git_dated_ok(d, T0 + 2, &["commit", "-q", "-am", "main"]);
    assert_eq!(git_dated_try(d, T0 + 3, &["cherry-pick", "side"]).code, 1, "fixture");
    write(d, "a.txt", "1\nboth\n3\n");
    git_ok(d, &["add", "a.txt"]);
}

fn plain_side(d: &Path) {
    git_dated_ok(d, T0 + 1, &["commit", "-q", "-am", "side"]);
}

/// HEAD's commit object, byte for byte.
fn commit_object(d: &Path) -> String {
    let repo = git2::Repository::open(d).unwrap();
    let id = repo.head().unwrap().peel_to_commit().unwrap().id();
    repo.odb().unwrap().read(id).unwrap().data().escape_ascii().to_string()
}

/// Commits the resolved pick with the message Git kept.
fn conclude(d: &Path) -> anyhow::Result<String> {
    commit(&native_dated(T0 + 9), &location(d), &CommitRequest::default(), &Cancel::new()).map(|outcome| outcome.id)
}

/// The message Git kept for a cherry-pick, with letters that are not UTF-8: Git takes each for Latin-1.
/// (Git with an editor that changes nothing, as `cherry-pick --continue` does: comment lines go.)
#[test]
fn a_kept_message_that_is_not_utf_8_is_committed_as_git_commits_it() {
    let messages: [&[u8]; 8] = [
        b"Merge Gr\xf6\xdfe\n",
        b"Gr\xc3\xb6\xdfe and \xc3\xa9\n\n# a comment \xe9\nbody \xff  \n\n\n",
        b"cut \xe2\x82\n",
        b"end \xc3",
        b"no character \xef\xbf\xbe and \xed\xa0\x80\n",
        b"too long \xf4\x90\x80\x80 \xf8\x88\x80\x80\x80 \xc0\xaf\n",
        b"blank \x85 \xa0\n",
        b"fine \xe2\x82\xac\n",
    ];
    for message in messages {
        let name = message.escape_ascii().to_string();
        let sb = Sandbox::new("unreadable_message");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            resolved_pick(d, plain_side);
            std::fs::write(git_dir(d).join("MERGE_MSG"), message).unwrap();
        });
        assert_eq!(git_dated_try(&pair.git, T0 + 9, &["-c", "core.editor=true", "commit", "-q"]).code, 0, "{name}");
        conclude(&pair.native).unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_eq!(commit_object(&pair.native), commit_object(&pair.git), "{name}");
    }
}

/// A hook that leaves such a message, in a commit, a cherry-pick and a merge.
#[cfg(unix)]
#[test]
fn a_message_a_hook_leaves_that_is_not_utf_8_is_committed_as_git_commits_it() {
    for what in ["commit", "pick", "merge"] {
        let sb = Sandbox::new("unreadable_hook_message");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            base(d);
            git_ok(d, &["switch", "-q", "-c", "side"]);
            write(d, "side.txt", "side\n");
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + 1, &["commit", "-q", "-m", "side"]);
            git_ok(d, &["switch", "-q", "main"]);
            write(d, "a.txt", "1\nmain\n3\n");
            git_ok(d, &["add", "-A"]);
            if what != "commit" {
                git_dated_ok(d, T0 + 2, &["commit", "-q", "-m", "main"]);
            }
            let hook = git_dir(d).join("hooks/prepare-commit-msg");
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            common::write_hook(hook, "#!/bin/sh\nprintf 'Gr\\366\\337e\\n' > \"$1\"\n").unwrap();
        });
        let engine = native_dated(T0 + 9);
        let (at, cancel) = (pair.location(), Cancel::new());
        let main = head_id(&pair.native);
        let (arguments, ours): (&[&str], anyhow::Result<()>) = match what {
            "commit" => (&["commit", "-q", "-m", "m"], commit_with(&engine, &pair.native).map(drop)),
            "pick" => (
                &["cherry-pick", "-x", "side"],
                engine
                    .cherry_pick(&at, &[head_of(&pair.native, "side")], &CherryPickOptions::default(), None, &cancel)
                    .map(drop),
            ),
            _ => (
                &["merge", "--no-edit", "refs/heads/side"],
                engine.merge_branch(&at, "main", &main, "side", None, &cancel),
            ),
        };
        let by_git = git_dated_try(&pair.git, T0 + 9, arguments);
        assert!(by_git.ok(), "{what}: {}", by_git.text());
        ours.unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(commit_object(&pair.native), commit_object(&pair.git), "{what}");
    }
}

fn head_of(d: &Path, branch: &str) -> String {
    git_ok(d, &["rev-parse", branch]).trim().to_string()
}

/// Files a cherry-pick in progress is read from: what cannot be read stops the commit, it does not make it another one.
#[test]
fn a_pick_that_cannot_be_read_is_not_committed_as_ones_own() {
    let cases: [(&str, &str, Option<&[u8]>); 7] = [
        ("CHERRY_PICK_HEAD, a folder", "CHERRY_PICK_HEAD", None),
        ("CHERRY_PICK_HEAD, bytes", "CHERRY_PICK_HEAD", Some(b"\xff\xfe\n")),
        ("CHERRY_PICK_HEAD, a word", "CHERRY_PICK_HEAD", Some(b"side\n")),
        ("CHERRY_PICK_HEAD, empty", "CHERRY_PICK_HEAD", Some(b"")),
        ("MERGE_MSG, a folder", "MERGE_MSG", None),
        ("MERGE_HEAD, a folder", "MERGE_HEAD", None),
        ("MERGE_HEAD, bytes", "MERGE_HEAD", Some(b"\xff\n")),
    ];
    for (name, file, content) in cases {
        for message in ["", "mine"] {
            if file == "MERGE_MSG" && message == "mine" {
                continue;
            }
            let sb = Sandbox::new("unreadable_pick");
            let pair = Pair::empty(&sb);
            let d = &pair.native;
            resolved_pick(d, plain_side);
            let path = git_dir(d).join(file);
            let _ = std::fs::remove_file(&path);
            match content {
                Some(bytes) => std::fs::write(&path, bytes).unwrap(),
                None => std::fs::create_dir(&path).unwrap(),
            }
            let plain = || {
                (std::fs::read(git_dir(d).join("logs/HEAD")).unwrap(), std::fs::read(git_dir(d).join("index")).unwrap())
            };
            let before = plain();
            let request = CommitRequest { message: message.into(), default_identity: None };
            let error = commit(&native_dated(T0 + 9), &location(d), &request, &Cancel::new())
                .expect_err(&format!("{name}, message {message:?}"));
            if file != "MERGE_MSG" {
                assert!(error.to_string().contains(file), "{name}: {error:#}");
            }
            assert!(plain() == before, "{name}: something changed");
        }
    }
}

/// The author and the message of a picked commit in another character set, or in none: committed as Git commits them, or
/// refused by name. `stops`: the pick stopped on a conflict and is concluded here.
#[test]
fn a_picked_commit_in_another_character_set_is_picked_as_git_picks_it_or_refused() {
    /// (name, the header, the author, the message, whether the engine may refuse)
    type Case<'a> = (&'a str, &'a str, &'a [u8], &'a [u8], bool);
    let cases: [Case; 7] = [
        ("latin-1", "encoding ISO-8859-1\n", b"J\xf6rg", b"Gr\xf6\xdfe\n\nbody \xe9\n", false),
        ("latin-1 that reads as UTF-8", "encoding ISO-8859-1\n", b"J\xc3\xb6rg", b"Gr\xc3\xb6\n", false),
        ("windows-1252", "encoding windows-1252\n", b"J\xf6rg", b"\x80 5\n", false),
        ("no header, the author", "", b"J\xf6rg", b"plain\n", false),
        ("no header, the message", "", b"Joerg", b"Gr\xf6\xdfe\n", true),
        ("another set", "encoding KOI8-R\n", b"J\xf6rg", b"\xf0\n", true),
        ("another set, plain text", "encoding KOI8-R\n", b"Joerg", b"plain\n", true),
    ];
    for (name, header, author, message, may_refuse) in cases {
        for stops in [true, false] {
            let what = format!("{name}, {}", if stops { "concluded here" } else { "picked here" });
            let sb = Sandbox::new("picked_charset");
            let pair = Pair::empty(&sb);
            let side = |d: &Path| {
                plain_side(d);
                let repo = git2::Repository::open(d).unwrap();
                let commit = repo.head().unwrap().peel_to_commit().unwrap();
                let mut raw =
                    format!("tree {}\nparent {}\nauthor ", commit.tree_id(), commit.parent_id(0).unwrap()).into_bytes();
                raw.extend_from_slice(author);
                raw.extend_from_slice(format!(" <a@example.com> {} +0100\n", T0 + 1).as_bytes());
                raw.extend_from_slice(format!("committer C <c@example.com> {} +0000\n{header}\n", T0 + 1).as_bytes());
                raw.extend_from_slice(message);
                let id = repo.odb().unwrap().write(git2::ObjectType::Commit, &raw).unwrap();
                git_ok(d, &["update-ref", "refs/heads/side", &id.to_string()]);
            };
            let engine = native_dated(T0 + 9);
            let ours: anyhow::Result<()> = if stops {
                pair.both(|d| resolved_pick(d, side));
                assert!(git_dated_try(&pair.git, T0 + 9, &["-c", "core.editor=true", "commit", "-q"]).ok(), "{what}");
                conclude(&pair.native).map(drop)
            } else {
                pair.both(|d| {
                    base(d);
                    git_ok(d, &["switch", "-q", "-c", "side"]);
                    write(d, "a.txt", "1\nside\n3\n");
                    side(d);
                    git_ok(d, &["switch", "-q", "-f", "main"]);
                });
                assert!(git_dated_try(&pair.git, T0 + 9, &["cherry-pick", "-x", "side"]).ok(), "{what}");
                let picked = head_of(&pair.native, "side");
                engine
                    .cherry_pick(&pair.location(), &[picked], &CherryPickOptions::default(), None, &Cancel::new())
                    .map(drop)
            };
            match ours {
                Ok(()) => assert_eq!(commit_object(&pair.native), commit_object(&pair.git), "{what}"),
                Err(error) => {
                    assert!(may_refuse && sgd_core::unsupported(&error).is_some(), "{what}: {error:#}");
                    assert!(!error.to_string().contains("squash"), "{what}: {error:#}");
                }
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------------- the index

/// Taking a side of one file beside another conflicted file whose name is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn a_side_is_taken_beside_a_conflicted_name_that_is_not_utf_8() {
    use std::os::unix::ffi::OsStrExt;
    let other = std::ffi::OsStr::from_bytes(b"f\xe9.txt");
    for (side, option) in [(sgd_core::ConflictSide::Theirs, "--theirs"), (sgd_core::ConflictSide::Ours, "--ours")] {
        let sb = Sandbox::new("unreadable_side");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            let both = |text: &str| {
                std::fs::write(d.join(other), text).unwrap();
                write(d, "a.txt", text);
                git_ok(d, &["add", "-A"]);
            };
            both("1\n");
            git_dated_ok(d, T0, &["commit", "-q", "-m", "one"]);
            git_ok(d, &["switch", "-q", "-c", "side"]);
            both("side\n");
            git_dated_ok(d, T0 + 1, &["commit", "-q", "-m", "side"]);
            git_ok(d, &["switch", "-q", "main"]);
            both("main\n");
            git_dated_ok(d, T0 + 2, &["commit", "-q", "-m", "main"]);
            assert_eq!(git_dated_try(d, T0 + 3, &["merge", "refs/heads/side"]).code, 1, "fixture");
        });
        git_ok(&pair.git, &["checkout", "-q", option, "--", "a.txt"]);
        git_ok(&pair.git, &["add", "a.txt"]);
        native().take_conflict_side(&pair.location(), "a.txt", side, &Cancel::new()).unwrap();
        assert_eq!(snapshot(&pair.native), snapshot(&pair.git), "{option}");
        assert_eq!(std::fs::read(pair.native.join(other)).unwrap(), std::fs::read(pair.git.join(other)).unwrap());
    }
}

/// An entry as young as the index, whose file changed since without its stat data telling: a write of the index marks it
/// (size 0), whatever its name is made of.
#[cfg(target_os = "linux")]
#[test]
fn a_young_entry_with_a_name_that_is_not_utf_8_is_marked_as_git_marks_it() {
    use std::os::unix::ffi::OsStrExt;
    for name in [&b"f.txt"[..], b"f\xe9.txt"] {
        let shown = name.escape_ascii().to_string();
        let sb = Sandbox::new("unreadable_young");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            base(d);
            // the same size, and a time in the future that both contents have
            let file = d.join(std::ffi::OsStr::from_bytes(name));
            let later = std::time::UNIX_EPOCH + std::time::Duration::from_secs(2_000_000_000);
            let put = |text: &str| {
                std::fs::write(&file, text).unwrap();
                std::fs::File::options().write(true).open(&file).unwrap().set_modified(later).unwrap();
            };
            // (the change time cannot be set: it is left out of the comparison)
            git_ok(d, &["config", "core.trustctime", "false"]);
            put("aaaa\n");
            git_ok(d, &["add", "-A"]);
            put("bbbb\n");
            write(d, "a.txt", "2\n");
        });
        git_ok(&pair.git, &["add", "a.txt"]);
        let change = sgd_core::Change {
            path: "a.txt".into(),
            old_path: None,
            index_code: '.',
            worktree_code: 'M',
            is_untracked: false,
            is_unmerged: false,
            is_submodule: false,
            changed_inside: false,
            commit_moved: false,
            head_object: None,
            index_object: None,
        };
        native().stage(&pair.location(), &[change]).unwrap();
        let size = |d: &Path| {
            let index = git2::Repository::open(d).unwrap().index().unwrap();
            index.iter().find(|entry| entry.path == name).map(|entry| entry.file_size)
        };
        assert_eq!(size(&pair.git), Some(0), "{shown}: Git marks it");
        assert_eq!(size(&pair.native), size(&pair.git), "{shown}");
    }
}

/// The inventory is read again when the folder of a linked worktree goes away, whatever its path is made of.
#[cfg(target_os = "linux")]
#[test]
fn a_worktree_with_a_path_that_is_not_utf_8_is_missed_when_it_goes() {
    use std::os::unix::ffi::OsStrExt;
    for name in [&b"linked"[..], b"link\xe9d"] {
        let sb = Sandbox::new("unreadable_worktree");
        let pair = Pair::empty(&sb);
        let d = &pair.native;
        base(d);
        let folder = d.parent().unwrap().join(std::ffi::OsStr::from_bytes(name));
        let added =
            common::command().arg("-C").arg(d).args(["worktree", "add", "-q", "-b", "other"]).arg(&folder).status();
        assert!(added.unwrap().success());
        let git = native();
        let before = git.read_repository_stamp(&pair.location());
        let same = git.read_repository_stamp(&pair.location()).compare_to(Some(&before));
        assert!(!same.intersects(sgd_core::RepositoryChanges::INVENTORY), "nothing changed");
        std::fs::rename(&folder, d.parent().unwrap().join("gone")).unwrap();
        let after = git.read_repository_stamp(&pair.location()).compare_to(Some(&before));
        assert!(after.intersects(sgd_core::RepositoryChanges::INVENTORY), "{}", name.escape_ascii());
    }
}
