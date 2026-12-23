//! A remote whose name is not UTF-8 text, and one whose fetch rule writes to an unusual place, count where a branch must
//! belong to one remote: the engine chooses as Git does, refuses as Git does, or refuses by name. It never takes another
//! remote as if the odd one were not there.
#![cfg(target_os = "linux")]

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use sgd_core::native_write::{create_branch, switch_branch};
use std::path::{Path, PathBuf};
use support::*;

/// A repository at `one`, with the commit `two` as the tracking references `refs`, and `config` at the end of its settings.
fn repository(sandbox: &Sandbox, name: &str, refs: &[&[u8]], config: &[u8]) -> PathBuf {
    let folder = sandbox.path(name);
    std::fs::create_dir_all(&folder).unwrap();
    git_ok(&folder, &["init", "-q", "--initial-branch=main"]);
    write(&folder, "a.txt", "a\n");
    git_ok(&folder, &["add", "."]);
    git_dated_ok(&folder, T0, &["commit", "-q", "-m", "one"]);
    write(&folder, "a.txt", "b\n");
    git_dated_ok(&folder, T0, &["commit", "-q", "-a", "-m", "two"]);
    let two = git_ok(&folder, &["rev-parse", "HEAD"]).trim().to_string();
    git_ok(&folder, &["reset", "-q", "--hard", "HEAD~1"]);
    let mut packed = b"# pack-refs with: peeled fully-peeled sorted \n".to_vec();
    let mut refs = refs.to_vec();
    refs.sort();
    for reference in refs {
        packed.extend([two.as_bytes(), b" ", reference, b"\n"].concat());
    }
    std::fs::write(folder.join(".git/packed-refs"), packed).unwrap();
    let file = folder.join(".git/config");
    let before = std::fs::read(&file).unwrap();
    std::fs::write(&file, [before.as_slice(), config].concat()).unwrap();
    folder
}

fn remote(name: &[u8], to: &[u8]) -> Vec<u8> {
    let rule = [b"\tfetch = +refs/heads/*:refs/remotes/", to, b"/*\n"].concat();
    [b"[remote \"", name, b"\"]\n\turl = /nowhere\n", &rule].concat()
}

/// What an operation can change: the settings, HEAD and the branches.
fn state(folder: &Path) -> (String, String, String) {
    (
        std::fs::read(folder.join(".git/config")).unwrap().escape_ascii().to_string(),
        std::fs::read_to_string(folder.join(".git/HEAD")).unwrap(),
        git_ok(folder, &["for-each-ref", "refs/heads"]),
    )
}

enum Expected {
    /// Both do it, with the same result.
    Same,
    /// Both refuse with this in the message.
    Refused(&'static str),
    /// Git does it; the engine refuses with this in the message.
    ByName(&'static str),
}
use Expected::*;

fn compare(case: &str, refs: &[&[u8]], config: &[u8], switch: bool, expected: Expected) {
    let sandbox = Sandbox::new("odd_remotes");
    let sides = ["git", "native"].map(|name| repository(&sandbox, name, refs, config));
    let before = state(&sides[1]);
    let folders = ["w-git", "w-native"].map(|name| sandbox.path(name));
    let out = match switch {
        true => git_try(&sides[0], &["switch", "side"]),
        false => git_try(&sides[0], &["worktree", "add", "-b", "new", folders[0].to_str().unwrap(), "origin/side"]),
    };
    let (git, location) = (native(), location(&sides[1]));
    let result = match switch {
        true => switch_branch(&git, &location, "side", &Cancel::new()),
        false => git.add_worktree(&location, &folders[1], "new", Some("origin/side"), None, &Cancel::new()),
    };
    if let Same = expected {
        assert!(out.ok(), "{case}: {}", out.text());
        result.unwrap_or_else(|error| panic!("{case}: {error:#}"));
        assert_eq!(state(&sides[1]), state(&sides[0]), "{case}");
        return;
    }
    let error = format!("{:#}", result.expect_err(case));
    let (git_does_it, named) = match expected {
        ByName(named) => (true, named),
        Refused(named) => (false, named),
        Same => unreachable!(),
    };
    assert_eq!(out.ok(), git_does_it, "{case}: {}", out.text());
    assert!(error.contains(named), "{case}: {error}");
    assert_eq!(state(&sides[1]), before, "{case}: something changed");
    assert!(!folders[1].exists(), "{case}");
}

const ORIGIN_SIDE: &[u8] = b"refs/remotes/origin/side";
const ODD_SIDE: &[u8] = b"refs/remotes/o\xe9/side";

#[test]
fn a_switch_counts_a_remote_whose_name_is_not_utf8() {
    let both = [remote(b"origin", b"origin"), remote(b"o\xe9", b"o\xe9")].concat();
    let preferred = [both.as_slice(), b"[checkout]\n\tdefaultRemote = origin\n"].concat();
    compare("both have it", &[ORIGIN_SIDE, ODD_SIDE], &both, true, Refused("'side' matched multiple (2)"));
    compare("one is preferred", &[ORIGIN_SIDE, ODD_SIDE], &preferred, true, Same);
    compare("only the odd one has it", &[ODD_SIDE], &both, true, ByName("o\\xe9"));
    compare("the odd one does not have it", &[ORIGIN_SIDE], &both, true, Same);
    compare("nobody has it", &[], &both, true, Refused("invalid reference: side"));
}

#[test]
fn a_switch_finds_the_tracking_reference_by_the_fetch_rule() {
    let config = [remote(b"origin", b"origin"), remote(b"two", b"other")].concat();
    let refs: [&[u8]; 2] = [ORIGIN_SIDE, b"refs/remotes/other/side"];
    compare("both have it", &refs, &config, true, Refused("'side' matched multiple (2)"));
    compare("only the unusual one has it", &refs[1..], &config, true, Same);
    // (a reference in the usual place that no rule writes is nobody's)
    compare("a leftover", &[b"refs/remotes/two/side"], &config, true, Refused("invalid reference: side"));
}

#[test]
fn a_new_worktree_counts_a_remote_whose_name_is_not_utf8() {
    let both = [remote(b"origin", b"origin"), remote(b"o\xe9", b"origin")].concat();
    compare("both write it", &[ORIGIN_SIDE], &both, false, Refused("refs/remotes/origin/side"));
    compare("only the odd one writes it", &[ORIGIN_SIDE], &remote(b"o\xe9", b"origin"), false, ByName("o\\xe9"));
    let apart = [remote(b"origin", b"origin"), remote(b"o\xe9", b"o\xe9")].concat();
    compare("the odd one writes elsewhere", &[ORIGIN_SIDE], &apart, false, Same);
}

/// A negative rule (`^refs/heads/side`) beside a tracking reference that is still there from before. Git leaves the branch out
/// when it asks by the tracking reference; asked by the branch's own name, only beside a rule that names it without a `*`.
#[test]
fn a_negative_rule_leaves_out_what_git_leaves_out() {
    for pattern in [b"^refs/heads/side".as_slice(), b"^refs/heads/s*"] {
        let refs: [&[u8]; 2] = [ORIGIN_SIDE, b"refs/remotes/two/side"];
        let two = [remote(b"two", b"two"), two_rule(pattern)].concat();
        let both = [remote(b"origin", b"origin"), two.clone()].concat();
        compare("a switch, both have it", &refs, &both, true, Refused("'side' matched multiple (2)"));
        compare("a switch, only that one has it", &refs[1..], &both, true, Same);
        let named =
            [remote(b"origin", b"origin"), two_rule(b"refs/heads/side:refs/remotes/two/side"), two_rule(pattern)];
        compare("a switch, a rule names the branch", &refs, &named.concat(), true, Same);
        compare("only a rule that names it", &refs[1..], &named.concat(), true, Refused("invalid reference: side"));
        for shared in [
            [remote(b"origin", b"origin"), remote(b"two", b"origin"), two_rule(pattern)],
            [remote(b"origin", b"origin"), two_rule(pattern), remote(b"two", b"origin")],
        ] {
            compare("a new worktree", &[ORIGIN_SIDE], &shared.concat(), false, Same);
        }
    }
}

/// `branch.autoSetupMerge` decides what a branch follows that a switch makes from a remote's.
#[test]
fn a_switch_that_makes_a_branch_honours_auto_setup_merge() {
    let two: &[u8] = b"refs/remotes/two/side";
    for mode in ["", " = true", " = false", " = 0", " =", " = always", " = simple", " = inherit"] {
        let setting = format!("[branch]\n\tautoSetupMerge{mode}\n");
        compare(mode, &[two], &[&remote(b"two", b"two"), setting.as_bytes()].concat(), true, Same);
    }
    // (with a word it does not know no Git command runs)
    let sandbox = Sandbox::new("odd_remotes_mode");
    let bad = b"[branch]\n\tautoSetupMerge = perhaps\n";
    let folder = repository(&sandbox, "native", &[two], &[&remote(b"two", b"two"), bad.as_slice()].concat());
    let error = switch_branch(&native(), &location(&folder), "side", &Cancel::new()).unwrap_err();
    assert!(format!("{error:#}").contains("bad boolean config value 'perhaps'"), "{error:#}");
    assert!(!folder.join(".git/refs/heads/side").exists());
}

fn two_rule(pattern: &[u8]) -> Vec<u8> {
    [b"[remote \"two\"]\n\tfetch = ", pattern, b"\n"].concat()
}

/// `branch.autoSetupMerge=inherit` with a branch that follows such a remote: Git copies the name. It was taken for "follows
/// nothing", and the new branch silently followed nothing.
#[test]
fn a_new_branch_does_not_pass_over_an_inherited_remote_that_is_not_utf8() {
    let follows =
        b"[branch]\n\tautoSetupMerge = inherit\n[branch \"main\"]\n\tremote = o\xe9\n\tmerge = refs/heads/main\n";
    let sandbox = Sandbox::new("odd_remotes_inherit");
    let folder = repository(&sandbox, "native", &[], &[remote(b"o\xe9", b"o\xe9").as_slice(), follows].concat());
    let before = state(&folder);
    let error = format!("{:#}", create_branch(&native(), &location(&folder), "new", &Cancel::new()).unwrap_err());
    assert!(error.contains("branch.main.remote"), "{error}");
    assert_eq!(state(&folder), before);
}
