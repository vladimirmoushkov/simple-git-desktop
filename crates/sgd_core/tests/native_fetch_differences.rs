//! G2 finding 14: where the built-in fetch differed from Git. Each test compares with the installed Git on a copy of the
//! same state (the folders use relative remote addresses, so a copy is a faithful copy):
//! - a branch checked out in another worktree is not fetched into;
//! - `branch.<x>.remote` may be `.` or an address (an anonymous remote);
//! - negative refspecs (`^refs/heads/secret-*`) leave references out of the fetch and of prune;
//! - a relative remote path is read from the worktree's top folder, not from the folder the app runs in.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

fn engine() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-fetchdiff-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn try_git(directory: &Path, args: &[&str]) -> Result<String, String> {
    let output = common::command()
        .current_dir(directory)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("run Git");
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

fn refs(directory: &Path) -> String {
    run(directory, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

fn fetch_head(directory: &Path) -> String {
    std::fs::read_to_string(directory.join(".git").join("FETCH_HEAD")).unwrap_or_default()
}

/// `work` (a clone of `remote.git` through the relative address `../remote.git`) and the bare remote, with branches
/// main, feature, secret-a and secret-b on the remote.
fn layout(sandbox: &Sandbox) -> PathBuf {
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let seed = sandbox.init("seed");
    sandbox.write(&seed, "a.txt", "a\n");
    sandbox.commit(&seed, "one");
    run(&seed, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&seed, &["push", "--quiet", "origin", "main"]);
    for branch in ["feature", "secret-a", "secret-b"] {
        run(&seed, &["checkout", "--quiet", "-b", branch]);
        sandbox.write(&seed, &format!("{branch}.txt"), branch);
        sandbox.commit(&seed, branch);
        run(&seed, &["push", "--quiet", "origin", branch]);
    }
    let work = sandbox.path(&["work"]);
    run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), work.to_str().unwrap()]);
    run(&work, &["config", "user.name", "Test"]);
    run(&work, &["config", "user.email", "test@example.com"]);
    run(&work, &["config", "remote.origin.url", "../remote.git"]);
    // the remote moves on: every branch gets a new commit
    for branch in ["main", "feature", "secret-a", "secret-b"] {
        run(&seed, &["checkout", "--quiet", branch]);
        sandbox.write(&seed, "more.txt", branch);
        sandbox.commit(&seed, "more");
        run(&seed, &["push", "--quiet", "origin", branch]);
    }
    work
}

#[test]
fn a_branch_checked_out_in_another_worktree_is_not_fetched_into() {
    let sandbox = Sandbox::new("fetch_worktree");
    let work = layout(&sandbox);
    run(&work, &["config", "remote.origin.fetch", "+refs/heads/feature:refs/heads/feature"]);
    run(&work, &["fetch", "--quiet"]); // never mind: feature is not checked out yet, so Git may update it
    let linked = sandbox.path(&["linked"]);
    run(&work, &["worktree", "add", "--quiet", linked.to_str().unwrap(), "feature"]);
    // the remote's feature moves again
    let seed = sandbox.path(&["seed"]);
    run(&seed, &["checkout", "--quiet", "feature"]);
    sandbox.write(&seed, "again.txt", "x");
    sandbox.commit(&seed, "again");
    run(&seed, &["push", "--quiet", "origin", "feature"]);
    let before = run(&work, &["rev-parse", "refs/heads/feature"]);

    let theirs = try_git(&work, &["fetch"]).unwrap_err();
    assert!(
        theirs.to_ascii_lowercase().contains("refusing to fetch into branch 'refs/heads/feature' checked out at"),
        "{theirs}"
    );

    let git = engine();
    let location = git.open(&work).unwrap();
    let ours = git.fetch(&location, &Cancel::new(), None).unwrap_err();
    let message = format!("{ours:#}").to_ascii_lowercase();
    assert!(message.contains("refusing to fetch into branch 'refs/heads/feature' checked out at"), "{message}");
    assert_eq!(run(&work, &["rev-parse", "refs/heads/feature"]), before, "the branch did not move");
    // from the linked worktree itself the same
    let location = git.open(&linked).unwrap();
    let from_linked = git.fetch(&location, &Cancel::new(), None).unwrap_err();
    assert!(
        format!("{from_linked:#}").to_ascii_lowercase().contains("refusing to fetch into branch"),
        "{from_linked:#}"
    );
}

#[test]
fn a_branch_whose_remote_is_the_repository_itself_or_an_address_fetches_like_git() {
    let base = Sandbox::new("fetch_anonymous_base");
    let work = layout(&base);
    run(&work, &["branch", "topic", "origin/feature"]);
    // the address is a path of the (copied) layout, typed relative to the worktree's top folder
    for (case, remote_value, merge) in
        [("dot", ".", "refs/heads/topic"), ("path", "../remote.git", "refs/heads/feature")]
    {
        run(&work, &["config", "branch.main.remote", remote_value]);
        run(&work, &["config", "branch.main.merge", merge]);
        let theirs_box = Sandbox::new(&format!("fetch_anonymous_git_{case}"));
        let ours_box = Sandbox::new(&format!("fetch_anonymous_native_{case}"));
        copy_tree(&base.root, &theirs_box.root);
        copy_tree(&base.root, &ours_box.root);
        let theirs = theirs_box.path(&["work"]);
        let ours = ours_box.path(&["work"]);
        run(&theirs, &["fetch", "--quiet"]);
        let git = engine();
        let location = git.open(&ours).unwrap();
        git.fetch(&location, &Cancel::new(), None).unwrap_or_else(|error| panic!("{case}: {error:#}"));
        assert_eq!(fetch_head(&ours), fetch_head(&theirs), "{case}: FETCH_HEAD");
        assert_eq!(refs(&ours), refs(&theirs), "{case}: references");
    }
}

#[test]
fn negative_refspecs_leave_references_out_of_fetch_and_prune() {
    let base = Sandbox::new("fetch_negative_base");
    let work = layout(&base);
    // a stale copy that the negative refspec protects, and one it does not
    let main = run(&work, &["rev-parse", "origin/main"]).trim().to_string();
    let old_secret = run(&work, &["rev-parse", "origin/secret-a"]).trim().to_string();
    run(&work, &["update-ref", "refs/remotes/origin/secret-gone", &main]);
    run(&work, &["update-ref", "refs/remotes/origin/plain-gone", &main]);
    run(&work, &["config", "--add", "remote.origin.fetch", "^refs/heads/secret-*"]);
    run(&work, &["config", "remote.origin.prune", "true"]);
    let theirs_box = Sandbox::new("fetch_negative_git");
    let ours_box = Sandbox::new("fetch_negative_native");
    copy_tree(&base.root, &theirs_box.root);
    copy_tree(&base.root, &ours_box.root);
    let theirs = theirs_box.path(&["work"]);
    let ours = ours_box.path(&["work"]);
    run(&theirs, &["fetch", "--quiet"]);
    let git = engine();
    let location = git.open(&ours).unwrap();
    git.fetch(&location, &Cancel::new(), None).unwrap();
    let after = refs(&theirs);
    assert!(
        after.contains(&format!("origin/secret-a {old_secret}")),
        "Git leaves the excluded reference as it was: {after}"
    );
    assert!(after.contains("origin/secret-gone "), "and does not prune it: {after}");
    assert!(!after.contains("origin/plain-gone"), "but prunes the other one: {after}");
    assert_eq!(refs(&ours), after, "references");
    assert_eq!(fetch_head(&ours), fetch_head(&theirs), "FETCH_HEAD");
}

#[test]
fn a_relative_remote_path_is_read_from_the_worktree_not_from_the_apps_folder() {
    let sandbox = Sandbox::new("fetch_relative");
    let work = layout(&sandbox);
    assert_eq!(run(&work, &["config", "remote.origin.url"]).trim(), "../remote.git");
    let git = engine();
    let location = git.open(&work).unwrap();
    // the test process runs somewhere else (the crate's folder); the address means the sibling of the worktree
    git.fetch(&location, &Cancel::new(), None).unwrap();
    assert!(refs(&work).contains("refs/remotes/origin/secret-a"), "{}", refs(&work));
    let new = run(&work, &["rev-parse", "origin/main"]);
    let remote_main = run(&sandbox.path(&["remote.git"]), &["rev-parse", "main"]);
    assert_eq!(new, remote_main);
}

#[test]
fn settings_the_engine_does_not_honour_are_refused_by_name_before_anything_changes() {
    let sandbox = Sandbox::new("fetch_refused_settings");
    let work = layout(&sandbox);
    let git = engine();
    let location = git.open(&work).unwrap();
    let before = refs(&work);
    for (key, value, operation) in [
        ("protocol.file.allow", "never", "fetch"),
        ("protocol.allow", "never", "push"),
        ("fetch.fsckObjects", "true", "fetch"),
        ("transfer.fsckObjects", "true", "fetch"),
        ("push.recurseSubmodules", "on-demand", "push"),
    ] {
        run(&work, &["config", key, value]);
        let error = if operation == "fetch" {
            git.fetch(&location, &Cancel::new(), None).unwrap_err()
        } else {
            git.push(&location, "main", None, None).unwrap_err()
        };
        let refusal = sgd_core::network_refused(&error).unwrap_or_else(|| panic!("{key}: not refused: {error:#}"));
        assert!(refusal.setting.eq_ignore_ascii_case(key), "{key}: {}", refusal.setting);
        run(&work, &["config", "--unset", key]);
    }
    assert_eq!(refs(&work), before, "a refused operation changed references");
    // and with the settings gone both work
    git.fetch(&location, &Cancel::new(), None).unwrap();
}

/// Recheck: Git marks every `branch.<name>.merge` value for merge, in the order its reference list has them; ours marked
/// only the last one. Each case is compared, byte for byte, with Git on a copy of the same state.
#[test]
fn every_merge_value_of_the_branch_is_for_merge_like_in_git() {
    let base = Sandbox::new("fetch_merges_base");
    let work = layout(&base);
    run(&work, &["branch", "topic", "origin/feature"]);
    let cases: [(&str, &[&str], &[&str], &str); 6] = [
        // (name, remote.origin.fetch values, merge values in the file's order, branch.main.remote)
        ("two", &["+refs/heads/*:refs/remotes/origin/*"], &["refs/heads/secret-b", "refs/heads/feature"], "origin"),
        (
            "three",
            &["+refs/heads/*:refs/remotes/origin/*"],
            &["refs/heads/secret-b", "refs/heads/feature", "refs/heads/main"],
            "origin",
        ),
        (
            "outside the refspec",
            &["+refs/heads/feature:refs/remotes/origin/feature"],
            &["refs/heads/secret-b", "refs/heads/main"],
            "origin",
        ),
        (
            "one inside one outside",
            &["+refs/heads/feature:refs/remotes/origin/feature"],
            &["refs/heads/secret-a", "refs/heads/feature"],
            "origin",
        ),
        (
            "a merge the remote does not have",
            &["+refs/heads/*:refs/remotes/origin/*"],
            &["refs/heads/feature", "refs/heads/gone"],
            "origin",
        ),
        (
            "anonymous",
            &["+refs/heads/*:refs/remotes/origin/*"],
            &["refs/heads/secret-b", "refs/heads/feature", "refs/heads/main"],
            "../remote.git",
        ),
    ];
    for (case, fetch, merges, remote) in cases {
        let theirs_box = Sandbox::new(&format!("fetch_merges_git_{}", case.replace(' ', "_")));
        let ours_box = Sandbox::new(&format!("fetch_merges_native_{}", case.replace(' ', "_")));
        copy_tree(&base.root, &theirs_box.root);
        copy_tree(&base.root, &ours_box.root);
        for side in [theirs_box.path(&["work"]), ours_box.path(&["work"])] {
            run(&side, &["config", "--unset-all", "remote.origin.fetch"]);
            for value in fetch {
                run(&side, &["config", "--add", "remote.origin.fetch", value]);
            }
            run(&side, &["config", "branch.main.remote", remote]);
            run(&side, &["config", "--unset-all", "branch.main.merge"]);
            for merge in merges {
                run(&side, &["config", "--add", "branch.main.merge", merge]);
            }
        }
        let (theirs, ours) = (theirs_box.path(&["work"]), ours_box.path(&["work"]));
        run(&theirs, &["fetch", "--quiet"]);
        let git = engine();
        let location = git.open(&ours).unwrap();
        git.fetch(&location, &Cancel::new(), None).unwrap_or_else(|error| panic!("{case}: {error:#}"));
        assert_eq!(fetch_head(&ours), fetch_head(&theirs), "{case}: FETCH_HEAD");
        assert_eq!(refs(&ours), refs(&theirs), "{case}: references");
        if case != "a merge the remote does not have" && case != "outside the refspec" {
            // the marks themselves: every merge value without `not-for-merge`
            let marked = fetch_head(&ours).lines().filter(|line| !line.contains("not-for-merge")).count();
            assert_eq!(marked, merges.len(), "{case}: {}", fetch_head(&ours));
        }
    }
}

/// A `merge` with no value is Git's own fatal error: nothing is sent, nothing guessed, and FETCH_HEAD is left alone.
#[test]
fn a_merge_setting_without_a_value_stops_the_fetch_like_git() {
    let base = Sandbox::new("fetch_merge_novalue_base");
    let work = layout(&base);
    run(&work, &["fetch", "--quiet"]);
    let theirs_box = Sandbox::new("fetch_merge_novalue_git");
    let ours_box = Sandbox::new("fetch_merge_novalue_native");
    copy_tree(&base.root, &theirs_box.root);
    copy_tree(&base.root, &ours_box.root);
    for side in [theirs_box.path(&["work"]), ours_box.path(&["work"])] {
        let config = side.join(".git").join("config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str("[branch \"main\"]\n\tmerge\n");
        std::fs::write(&config, text).unwrap();
    }
    let (theirs, ours) = (theirs_box.path(&["work"]), ours_box.path(&["work"]));
    let before = fetch_head(&ours);
    let their_error = try_git(&theirs, &["fetch", "--quiet"]).unwrap_err();
    assert!(their_error.contains("missing value for 'branch.main.merge'"), "{their_error}");
    let git = engine();
    let location = git.open(&ours).unwrap();
    let error = format!("{:#}", git.fetch(&location, &Cancel::new(), None).unwrap_err());
    assert!(error.contains("missing value for 'branch.main.merge'"), "{error}");
    assert_eq!(fetch_head(&ours), before, "FETCH_HEAD was left alone");
    assert_eq!(fetch_head(&theirs), before);
}

/// N11: `remote.<name>.followRemoteHEAD` and `fetch.followRemoteHEAD` (Git 2.56): `warn` and `warn-if-not-<branch>` say
/// so when the remote's HEAD branch differs from the local `refs/remotes/<name>/HEAD` (and create it when it is missing),
/// the keywords are exact (anything else is "unrecognized ... ignored", then the default), and the remote's own setting
/// beats the `fetch.` one. Whether something is said, and about which branches, and the result are Git's; the words are ours.
#[test]
fn follow_remote_head_warn_and_the_fetch_wide_setting_are_git_s() {
    // (remote setting, fetch-wide setting, advice.fetchRemoteHEADWarn, where origin/HEAD points before: None = missing,
    // Some("feature") a branch, Some("#") a detached id)
    type Case = (Option<&'static str>, Option<&'static str>, Option<&'static str>, Option<&'static str>);
    let cases: [Case; 14] = [
        (Some("warn"), None, None, Some("feature")),
        (Some("warn"), None, Some("false"), Some("feature")),
        (Some("warn"), None, None, Some("main")),
        (Some("warn"), None, None, None),
        (Some("warn"), None, None, Some("#")),
        (Some("warn-if-not-main"), None, None, Some("feature")),
        (Some("warn-if-not-feature"), None, None, Some("feature")),
        (Some("warn-if-not-other"), None, None, Some("feature")),
        (None, Some("warn"), None, Some("feature")),
        (None, Some("always"), None, Some("feature")),
        // (Git writes the link again, and a line in its log)
        (Some("always"), None, None, Some("main")),
        (Some("never"), Some("always"), None, Some("feature")),
        (Some("WARN"), None, None, Some("feature")),
        (Some("bogus"), None, None, Some("feature")),
    ];
    let git = engine();
    for (index, (remote, wide, advice, before)) in cases.into_iter().enumerate() {
        let sandbox = Sandbox::new(&format!("fetch_follow_head_{index}"));
        let work = layout(&sandbox);
        let twin = sandbox.path(&["twin"]);
        for (copy, is_twin) in [(&work, false), (&twin, true)] {
            if is_twin {
                copy_tree(&work, copy);
            }
            let set = |key: &str, value: Option<&str>| {
                if let Some(value) = value {
                    run(copy, &["config", key, value]);
                }
            };
            set("remote.origin.followRemoteHEAD", remote);
            set("fetch.followRemoteHEAD", wide);
            set("advice.fetchRemoteHEADWarn", advice);
            match before {
                None => {
                    let _ = try_git(copy, &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"]);
                }
                Some("#") => {
                    let id = run(copy, &["rev-parse", "refs/remotes/origin/feature"]).trim().to_string();
                    let _ = try_git(copy, &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"]);
                    run(copy, &["update-ref", "--no-deref", "refs/remotes/origin/HEAD", &id]);
                }
                Some(branch) => {
                    run(copy, &["symbolic-ref", "refs/remotes/origin/HEAD", &format!("refs/remotes/origin/{branch}")]);
                }
            }
        }
        let output = common::command()
            .current_dir(&twin)
            .args(["fetch"])
            .env("LC_ALL", "C")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run Git");
        assert!(output.status.success(), "case {index}: Git failed");
        // what is said: the branch of the remote and the one noted here, whether it is explained, and unknown values
        let words = |text: &str, sentence: &str, explained: &str| -> (Vec<String>, bool, Vec<String>) {
            let text = text.replace("\r\n", "\n");
            let quoted = |line: &str| -> Vec<String> {
                let names = line.split('\'').skip(1).step_by(2).filter(|name| *name != "HEAD" && !name.is_empty());
                names.map(str::to_string).collect()
            };
            let mut names: Vec<String> = text.lines().filter(|line| line.contains(sentence)).flat_map(quoted).collect();
            names.sort();
            let unknown = text.lines().filter(|line| line.starts_with("warning: unrecognized"));
            (names, text.contains(explained), unknown.map(str::to_string).collect())
        };
        // the hints and the unrecognized-value warning go to standard error, the sentence to standard output
        let said = format!("{}\n{}", String::from_utf8_lossy(&output.stderr), String::from_utf8_lossy(&output.stdout));
        let mut theirs = words(&said, "'HEAD' at", "hint: Run");
        if let Some(id) = said.split_once("pointing to '").and_then(|(_, rest)| rest.split_once('\'')) {
            theirs.0.retain(|name| name != id.0); // (compared below)
        }
        let location = git.open(&work).unwrap();
        let notices = git.fetch_noticing(&location, None, &Cancel::new(), None).unwrap();
        let notices = notices.join("\n");
        let ours = words(&notices, "The default branch of", "followRemoteHEAD; with the value warn-if-not-");
        assert_eq!(
            said.contains("a detached HEAD"),
            notices.contains("a single commit is noted"),
            "case {index}: {notices}"
        );
        assert!(!notices.contains("git "), "case {index}: {notices}");
        let head = |copy: &Path| {
            let link = ["for-each-ref", "--format=%(refname) %(symref) %(objectname)", "refs/remotes/origin/HEAD"];
            // (what the fetches wrote in the reflog, without the times)
            let log = std::fs::read_to_string(copy.join(".git/logs/refs/remotes/origin/HEAD")).unwrap_or_default();
            let lines: Vec<String> = log
                .lines()
                .filter_map(|line| line.strip_suffix("\tfetch"))
                .map(|who| who.rsplitn(3, ' ').last().unwrap().to_string())
                .collect();
            (run(copy, &link), lines)
        };
        assert_eq!(theirs, ours, "case {index} ({remote:?}, {wide:?}, {advice:?}, {before:?}): the words");
        assert_eq!(head(&twin), head(&work), "case {index} ({remote:?}, {wide:?}, {advice:?}, {before:?}): the link");
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
