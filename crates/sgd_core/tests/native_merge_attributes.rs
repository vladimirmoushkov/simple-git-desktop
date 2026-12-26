//! The merge attribute of a file both sides changed. Git reads it from the working folder's `.gitattributes`, committed or
//! not, `info/attributes` and the files outside, and `-merge` (the macro `binary` too) keeps our side as it is, in
//! conflict. Each case ends as with Git: the file, the index with its stages, the status, the state files and what is said.
//! Or it is refused by name with nothing changed; `refused` below says which.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::Cancel;
use std::path::Path;
use support::merges::{act, state};
use support::*;

const TEXT: &str = "one\ntwo\nthree\nfour\nfive\n";
const APART: &str = "one\ntwo\nthree\nfour\nfive side\n";
const SAME_LINE: &str = "one side\ntwo\nthree\nfour\nfive\n";
const MAIN: &str = "one main\ntwo\nthree\nfour\nfive\n";

/// A repository where `main` and `side` each changed a.txt, with `rule` in the attributes file of `place`.
fn fixture(d: &Path, rule: &str, place: &str, theirs: &[u8], both_add: bool) {
    if !both_add {
        write(d, "a.txt", TEXT);
    }
    write(d, "k.txt", "k\n");
    match place {
        "edited" => write(d, ".gitattributes", "# nothing\n"),
        "committed" | "deleted" => write(d, ".gitattributes", rule),
        _ => {}
    }
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0, &["commit", "-q", "-m", "one"]);
    git_ok(d, &["switch", "-q", "-c", "side"]);
    std::fs::write(d.join("a.txt"), theirs).unwrap();
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 1, &["commit", "-q", "-m", "side"]);
    git_ok(d, &["switch", "-q", "main"]);
    write(d, "a.txt", MAIN);
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 2, &["commit", "-q", "-m", "main"]);
    match place {
        "untracked" | "edited" => write(d, ".gitattributes", rule),
        "deleted" => std::fs::remove_file(d.join(".gitattributes")).unwrap(),
        "info" => {
            std::fs::create_dir_all(git_dir(d).join("info")).unwrap();
            std::fs::write(git_dir(d).join("info/attributes"), rule).unwrap();
        }
        _ => {}
    }
}

#[test]
fn a_merge_attribute_is_followed_wherever_git_reads_it() {
    let mut wrong = Vec::new();
    let (mut cases, mut refusals) = (0, 0);
    // (the rule, followed for a clean merge and for a conflict)
    for (rule, followed) in [
        ("*.txt merge=binary\n", true),
        ("*.txt -merge\n", true),
        ("*.txt binary\n", true),
        ("[attr]mine -merge\n*.txt mine\n", true),
        ("[attr]binary -diff\n*.txt binary\n", true),
        ("*.txt merge\n", true),
        ("*.txt merge=text\n", true),
        ("*.txt merge=nobody\n", true),
        ("*.txt merge=union\n", true),
        ("*.txt -merge\na.txt !merge\n", true),
        ("*.dat -merge\n", true),
        ("*.txt text\n", true),
        ("*.txt conflict-marker-size=9\n", false),
    ] {
        for place in ["untracked", "edited", "committed", "deleted", "info"] {
            for (edits, theirs) in [("apart", APART), ("same line", SAME_LINE)] {
                for (what, renormalize, pick) in
                    [("merge", false, false), ("merge, renormalize", true, false), ("pick", false, true)]
                {
                    cases += 1;
                    let name = format!("{rule:?}, {place}, {edits}, {what}");
                    let sb = Sandbox::new("merge_attributes");
                    let pair = Pair::empty(&sb);
                    pair.both(|d| {
                        fixture(d, rule, place, theirs.as_bytes(), false);
                        if renormalize {
                            git_ok(d, &["config", "merge.renormalize", "true"]);
                        }
                    });
                    match act(&pair, pick) {
                        Err(difference) => wrong.push(format!("{name}: {difference}")),
                        Ok(false) => {}
                        Ok(true) => {
                            refusals += 1;
                            if followed && !renormalize {
                                wrong.push(format!("{name}: refused"));
                            }
                        }
                    }
                }
            }
        }
    }
    println!("EVIDENCE|merge attributes|{cases} cases, {refusals} refused by name");
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The same outcome for a file whose content is binary, and for a file both sides added.
#[test]
fn a_file_that_is_not_merged_keeps_our_side_and_all_stages() {
    let mut wrong = Vec::new();
    for (name, rule, theirs, both_add) in [
        ("binary content", "", b"one\0side\n".as_slice(), false),
        ("binary content, merge set", "*.txt merge\n", b"one\0side\n", false),
        ("binary content, union", "*.txt merge=union\n", b"one\0side\n", false),
        ("added on both sides", "", SAME_LINE.as_bytes(), true),
        ("added on both sides, -merge", "*.txt -merge\n", SAME_LINE.as_bytes(), true),
        ("added on both sides, binary content", "", b"\0", true),
    ] {
        for pick in [false, true] {
            let sb = Sandbox::new("merge_not_merged");
            let pair = Pair::empty(&sb);
            pair.both(|d| fixture(d, rule, "committed", theirs, both_add));
            match act(&pair, pick) {
                Ok(false) => {}
                Ok(true) => wrong.push(format!("{name}, pick {pick}: refused")),
                Err(difference) => wrong.push(format!("{name}, pick {pick}: {difference}")),
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Edits far apart in a file with a NUL, which a text merge would join: Git makes a conflict of it when the NUL is in the
/// first 8,000 bytes of a version, and merges it as text when it comes later. The merge is the one built from the changed
/// folders.
#[test]
fn a_file_with_a_nul_is_not_merged_as_text_when_the_edits_are_apart() {
    let text = |first: &str, last: &str, nul: Option<usize>| {
        let mut bytes = format!("{first}\n{}{last}\n", "a line of the middle\n".repeat(600)).into_bytes();
        if let Some(at) = nul {
            bytes[at] = 0;
        }
        bytes
    };
    for (at, binary) in [(100, true), (7_999, true), (8_000, false), (12_000, false)] {
        // the versions that have it: all three, or one side alone (added by it, near its own edit or not)
        for (name, [base, ours, theirs]) in
            [("all", [true; 3]), ("ours", [false, true, false]), ("theirs", [false, false, true])]
        {
            for rule in ["", "*.txt merge\n", "*.txt merge=union\n"] {
                for pick in [false, true] {
                    let case = format!("NUL at {at} in {name}, {rule:?}, pick {pick}");
                    let sb = Sandbox::new("merge_nul_apart");
                    let pair = Pair::empty(&sb);
                    let has = |there: bool| there.then_some(at);
                    pair.both(|d| {
                        let put = |bytes: Vec<u8>, branch: &str, when: i64| {
                            std::fs::write(d.join("a.txt"), bytes).unwrap();
                            git_ok(d, &["add", "-A"]);
                            git_dated_ok(d, T0 + when, &["commit", "-q", "-m", branch]);
                        };
                        write(d, ".gitattributes", rule);
                        put(text("first", "last", has(base)), "one", 0);
                        git_ok(d, &["switch", "-q", "-c", "side"]);
                        put(text("first", "last of side", has(theirs)), "side", 1);
                        git_ok(d, &["switch", "-q", "main"]);
                        // (as long as before: the NUL stays at its place)
                        put(text("FIRST", "last", has(ours)), "main", 2);
                    });
                    let repo = git2::Repository::open(&pair.native).unwrap();
                    let id = |name: &str| repo.revparse_single(name).unwrap().id();
                    let computed = sgd_core::native_write::merge_compute::compute(&repo, id("main"), id("side"));
                    let computed = computed.unwrap().unwrap_or_else(|refusal| panic!("{case}: {refusal}"));
                    // (a rule sends the merge to libgit2's own, which has the drivers)
                    assert_eq!(computed.from_changes, rule.is_empty(), "{case}");
                    assert_eq!(computed.is_clean(), !binary, "{case}");
                    assert_eq!(act(&pair, pick), Ok(false), "{case}");
                    let unmerged = git_ok(&pair.git, &["ls-files", "-u"]);
                    assert_eq!(unmerged.lines().count(), if binary { 3 } else { 0 }, "fixture, {case}");
                }
            }
        }
    }
}

/// A link both sides changed is in conflict with Git, whatever an attribute says: its target is no text to merge. The
/// computed merge has Git's three stages, or is refused by name; so do merge, cherry-pick and stash apply end.
#[cfg(target_os = "linux")]
#[test]
fn a_link_both_sides_changed_is_never_merged() {
    const LINES: [&str; 3] = ["1\n2\n3\n4\n5", "x\n2\n3\n4\n5", "1\n2\n3\n4\ny"];
    // (base, ours, theirs): one line, lines whose changes are apart, added by both, a file on one side
    let links = [
        ("one line", Some("l:a"), "l:b", "l:c"),
        ("lines", Some("l:1\n2\n3\n4\n5"), "l:x\n2\n3\n4\n5", "l:1\n2\n3\n4\ny"),
        ("added", None, "l:b", "l:c"),
        ("against a file", Some("l:a"), "f:b", "l:c"),
        ("a file before", Some("f:a"), "l:b", "f:c"),
    ];
    let put = |d: &Path, what: &str| {
        let _ = std::fs::remove_file(d.join("l"));
        match what.split_once(':').unwrap() {
            ("l", target) => std::os::unix::fs::symlink(target, d.join("l")).unwrap(),
            (_, text) => std::fs::write(d.join("l"), text).unwrap(),
        }
        git_ok(d, &["add", "-A"]);
    };
    let (mut wrong, mut named) = (Vec::new(), std::collections::BTreeMap::<String, usize>::new());
    for rule in ["", "* merge=union\n", "* merge=text\n", "* merge\n", "* text\n", "* -merge\n"] {
        for default in ["", "union"] {
            for (kind, base, ours, theirs) in links {
                for way in ["merge", "pick", "stash"] {
                    let case = format!("{kind}, {rule:?}, merge.default={default:?}, {way}");
                    let sb = Sandbox::new("merge_link_both");
                    let pair = Pair::empty(&sb);
                    pair.both(|d| {
                        let commit = |when: i64| git_dated_ok(d, T0 + when, &["commit", "-q", "-m", "link"]);
                        write(d, ".gitattributes", rule);
                        git_ok(d, &["add", "-A"]);
                        commit(0);
                        if let Some(base) = base {
                            put(d, base);
                            commit(1);
                        }
                        git_ok(d, &["switch", "-q", "-c", "side"]);
                        put(d, theirs);
                        if way == "stash" {
                            git_dated_ok(d, T0 + 2, &["stash", "push", "-q"]);
                        } else {
                            commit(2);
                        }
                        git_ok(d, &["switch", "-q", "main"]);
                        put(d, ours);
                        commit(3);
                        if !default.is_empty() {
                            git_ok(d, &["config", "merge.default", default]);
                        }
                    });
                    if way == "stash" {
                        let before = state(&pair.native);
                        let by_git = git_dated_try(&pair.git, T0 + 9, &["stash", "apply", "stash@{0}"]);
                        assert_ne!(by_git.code, 0, "fixture: Git has a conflict, {case}");
                        let (engine, at) = (native_dated(T0 + 9), pair.location());
                        let stash = engine.stashes(&at).unwrap().remove(0);
                        let applied = engine.apply_stash(&at, &stash, false, &Cancel::new());
                        if applied.is_ok() || state(&pair.native) != before {
                            wrong.push(format!("{case}: {applied:?}"));
                        }
                        continue;
                    }
                    if way == "merge" {
                        let repo = git2::Repository::open(&pair.native).unwrap();
                        let id = |name: &str| repo.revparse_single(name).unwrap().id();
                        match sgd_core::native_write::merge_compute::compute(&repo, id("main"), id("side")).unwrap() {
                            Ok(computed) if computed.is_clean() => wrong.push(format!("{case}: computed as clean")),
                            Ok(_) => *named.entry(format!("{kind}: Git's conflict")).or_default() += 1,
                            Err(refusal) => *named.entry(format!("{kind}: {}", refusal.reason)).or_default() += 1,
                        }
                        // the ordinary link, without a rule that joins texts, is not refused by the computation
                        if kind == "one line"
                            && !rule.contains("union")
                            && (default.is_empty() || rule.contains("merge"))
                        {
                            let answer = sgd_core::native_write::merge_compute::compute(&repo, id("main"), id("side"));
                            match answer.unwrap() {
                                Ok(computed)
                                    if computed.entries.iter().filter(|entry| entry.stage != 0).count() == 3 => {}
                                Ok(_) => wrong.push(format!("{case}: not Git's three stages")),
                                Err(refusal) => wrong.push(format!("{case}: refused, {refusal}")),
                            }
                        }
                    }
                    if let Err(difference) = act(&pair, way == "pick") {
                        wrong.push(format!("{case}: {difference}"));
                    }
                    assert_ne!(git_ok(&pair.git, &["ls-files", "-u"]), "", "fixture: Git has a conflict, {case}");
                }
            }
        }
    }
    println!("EVIDENCE|links both sides changed|{named:?}");
    let first: Vec<&str> = wrong.iter().map(|text| text.lines().next().unwrap_or_default()).collect();
    assert!(wrong.is_empty(), "{} wrong:\n{}\n\n{}", wrong.len(), first.join("\n"), wrong[0]);
    // several merge bases: libgit2 merges those first, and a target it joined there is the base of the merge it answers
    let joined = "x\n2\n3\n4\ny";
    for rule in ["", "* merge=union\n"] {
        for (ours, theirs) in [(joined, "z"), (joined, LINES[0]), (LINES[0], "z"), (joined, joined), ("w", "z")] {
            let case = format!("several bases, {rule:?}, {ours:?} and {theirs:?}");
            let sb = Sandbox::new("merge_link_bases");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                let commit = |when: i64| git_dated_ok(d, T0 + when, &["commit", "-q", "--allow-empty", "-m", "link"]);
                write(d, ".gitattributes", rule);
                put(d, &format!("l:{}", LINES[0]));
                commit(0);
                git_ok(d, &["switch", "-q", "-c", "side"]);
                put(d, &format!("l:{}", LINES[2]));
                commit(1);
                git_ok(d, &["switch", "-q", "main"]);
                put(d, &format!("l:{}", LINES[1]));
                commit(2);
                let (main, side) = (head_id(d), git_ok(d, &["rev-parse", "side"]).trim().to_string());
                for (branch, other, target, when) in [("side", &main, theirs, 3), ("main", &side, ours, 4)] {
                    git_ok(d, &["switch", "-q", branch]);
                    git_try(d, &["merge", "-q", "--no-commit", "-s", "ours", other]);
                    put(d, &format!("l:{target}"));
                    commit(when);
                }
            });
            act(&pair, false).unwrap_or_else(|difference| panic!("{case}: {difference}"));
            let repo = git2::Repository::open(&pair.native).unwrap();
            let id = |name: &str| repo.revparse_single(name).unwrap().id();
            if ours == theirs {
                continue;
            }
            // (after `act` main may have moved: the merge is computed from what it was)
            let answer = sgd_core::native_write::merge_compute::compute(&repo, id("main"), id("side")).unwrap();
            let refusal = answer.err().unwrap_or_else(|| panic!("{case}: not refused"));
            // (a rule is refused for its own sake, before that)
            let expected = if rule.is_empty() { "link" } else { "attributes" };
            assert!(["link", expected].contains(&refusal.reason), "{case}: {refusal}");
        }
    }
}

/// With merge.renormalize Git reads the attributes while it compares files for a rename, and writes the files of the result
/// by those it read then: a .gitattributes the merge brings is not followed for them (they get LF here, where the rule asks
/// for CRLF). The engine would follow it, so such a merge is refused by name. Without the setting both follow it.
#[test]
fn renormalize_with_an_attributes_file_that_the_merge_brings_is_refused() {
    for renormalize in [false, true] {
        for folder in ["", "d/", "e/f/"] {
            for pick in [false, true] {
                let case = format!("renormalize {renormalize}, {folder:?}, pick {pick}");
                let sb = Sandbox::new("merge_renormalize_brought");
                let pair = Pair::empty(&sb);
                pair.both(|d| {
                    let commit = |when: i64| {
                        git_ok(d, &["add", "-A"]);
                        git_dated_ok(d, T0 + when, &["commit", "-q", "-m", "c"]);
                    };
                    write(d, "old.dat", &"a line that stays\nand another\n".repeat(20));
                    write(d, "e/f/k.txt", "k\n");
                    commit(0);
                    git_ok(d, &["switch", "-q", "-c", "side"]);
                    std::fs::remove_file(d.join("old.dat")).unwrap();
                    write(d, "new.dat", &("one more\n".to_string() + &"a line that stays\nand another\n".repeat(20)));
                    write(d, &format!("{folder}n.txt"), "n\n");
                    write(d, &format!("{folder}.gitattributes"), "*.txt text eol=crlf\n");
                    commit(1);
                    git_ok(d, &["switch", "-q", "main"]);
                    write(d, "old.dat", &("a line that stays\nand another\n".repeat(20) + "ours\n"));
                    commit(2);
                    git_ok(d, &["config", "merge.renormalize", if renormalize { "true" } else { "false" }]);
                });
                assert_eq!(act(&pair, pick), Ok(renormalize), "{case}");
            }
        }
    }
}

/// One side changed only the mode, the other the content: nothing is merged by content, so no attribute matters.
#[cfg(unix)]
#[test]
fn a_mode_change_beside_an_edit_is_no_conflict_whatever_the_attribute() {
    for rule in ["", "*.txt -merge\n", "*.txt binary\n", "*.txt merge=union\n"] {
        for default in ["", "binary"] {
            for main_edits in [false, true] {
                let sb = Sandbox::new("merge_mode_beside_edit");
                let pair = Pair::empty(&sb);
                pair.both(|d| {
                    fixture(d, rule, "committed", APART.as_bytes(), false);
                    let base = git_ok(d, &["merge-base", "main", "side"]).trim().to_string();
                    // the branch that does not edit starts again from the base and changes the mode
                    let branch = if main_edits { "side" } else { "main" };
                    git_ok(d, &["switch", "-q", "-C", branch, &base]);
                    git_ok(d, &["update-index", "--chmod=+x", "a.txt"]);
                    git_dated_ok(d, T0 + 3, &["commit", "-q", "-m", "mode"]);
                    git_ok(d, &["reset", "-q", "--hard"]);
                    git_ok(d, &["switch", "-q", "main"]);
                    if !default.is_empty() {
                        git_ok(d, &["config", "merge.default", default]);
                    }
                });
                assert_eq!(
                    act(&pair, false),
                    Ok(false),
                    "{rule:?}, merge.default={default:?}, main edits {main_edits}"
                );
                assert_eq!(git_ok(&pair.git, &["ls-files", "-u"]), "", "fixture: Git merges it");
            }
        }
    }
}

/// `merge.default` names one of Git's own ways to merge.
#[test]
fn a_built_in_default_is_followed() {
    for default in ["binary", "union", "text"] {
        for theirs in [APART, SAME_LINE] {
            for rule in ["", "*.txt merge\n", "*.txt -merge\n"] {
                let sb = Sandbox::new("merge_default_built_in");
                let pair = Pair::empty(&sb);
                pair.both(|d| {
                    fixture(d, rule, "committed", theirs.as_bytes(), false);
                    git_ok(d, &["config", "merge.default", default]);
                });
                assert_eq!(act(&pair, false), Ok(false), "merge.default={default}, {rule:?}");
            }
        }
    }
}

/// With several merge bases Git merges those first; a file with such an attribute is refused by name then.
#[test]
fn a_criss_cross_merge_with_a_merge_attribute_is_as_git_or_refused() {
    let mut refused = Vec::new();
    for rule in ["*.txt -merge\n", "*.txt binary\n", "*.txt merge=union\n", "*.dat -merge\n", ""] {
        for place in ["untracked", "committed"] {
            let sb = Sandbox::new("merge_attributes_cross");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                fixture(d, rule, place, APART.as_bytes(), false);
                if place == "untracked" {
                    std::fs::remove_file(d.join(".gitattributes")).unwrap();
                }
                // each side takes the other's first change, and then changes a line of its own
                let (main, side) = (head_id(d), git_ok(d, &["rev-parse", "side"]).trim().to_string());
                let merged = "one main\ntwo\nthree\nfour\nfive side\n";
                for (branch, other, when, line) in [("main", &side, 10, "two"), ("side", &main, 20, "five")] {
                    git_ok(d, &["switch", "-q", branch]);
                    git_try(d, &["merge", "-q", "--no-commit", "-s", "ours", other]);
                    write(d, "a.txt", merged);
                    git_dated_ok(d, T0 + when, &["commit", "-q", "-am", "crossed"]);
                    write(d, "a.txt", &merged.replace(line, &format!("{line} {branch}")));
                    git_dated_ok(d, T0 + when + 1, &["commit", "-q", "-am", "more"]);
                }
                git_ok(d, &["switch", "-q", "main"]);
                if place == "untracked" {
                    write(d, ".gitattributes", rule);
                }
            });
            let bases = git_ok(&pair.git, &["merge-base", "--all", "main", "side"]);
            assert_eq!(bases.lines().count(), 2, "fixture: two merge bases");
            match act(&pair, false) {
                Ok(true) => refused.push((rule, place)),
                Ok(false) => {}
                Err(difference) => panic!("{rule:?}, {place}: {difference}"),
            }
        }
    }
    println!("EVIDENCE|merge attributes, criss-cross|refused by name: {refused:?}");
    // no rule for the file: merged as Git merges it
    assert!(!refused.iter().any(|(rule, _)| rule.is_empty()), "{refused:?}");
}

/// A stash apply that would need such a file merged is refused as every conflict of a stash is, with nothing changed; one
/// that merges is Git's.
#[test]
fn a_stash_apply_follows_a_merge_attribute() {
    for rule in ["*.txt -merge\n", "*.txt binary\n", "*.txt merge=union\n", "*.txt merge\n"] {
        for place in ["untracked", "committed", "info"] {
            let sb = Sandbox::new("merge_attributes_stash");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                fixture(d, rule, place, APART.as_bytes(), false);
                write(d, "a.txt", &MAIN.replace("five", "five stashed"));
                git_dated_ok(d, T0 + 5, &["stash", "push", "-q", "--", "a.txt"]);
                write(d, "a.txt", &MAIN.replace("two", "two later"));
                git_dated_ok(d, T0 + 6, &["commit", "-q", "-m", "later", "--", "a.txt"]);
            });
            let before = state(&pair.native);
            let by_git = git_dated_try(&pair.git, T0 + 9, &["stash", "apply", "--index", "stash@{0}"]);
            let engine = native_dated(T0 + 9);
            let at = pair.location();
            let stash = engine.stashes(&at).unwrap().remove(0);
            let ours = engine.apply_stash(&at, &stash, false, &Cancel::new());
            let native = state(&pair.native);
            let name = format!("{rule:?}, {place}");
            let merges = rule.contains("union") || rule.contains("merge\n") && !rule.contains("-merge");
            assert_eq!(by_git.code == 0, merges, "{name}: Git {}", by_git.text());
            match ours {
                Ok(_) => assert_eq!(state(&pair.git), native, "{name}"),
                Err(error) => {
                    assert!(!merges, "{name}: {error:#}");
                    assert!(sgd_core::unsupported(&error).is_some(), "{name}: {error:#}");
                    assert_eq!(support::merges::plain_words(&error.to_string()), Ok(()), "{name}");
                    assert_eq!(before, native, "{name}: {error:#}");
                }
            }
        }
    }
}

#[test]
fn with_sha256_names() {
    // (which attributes hold does not depend on the names, and these take longest)
    common::again_with_sha256_names(&["renormalize_"]);
}

/// A folder that neither side changed and that cannot be read: what its attributes file sets is not known, nor whether a
/// moved folder left files in it. That was taken for "nothing". Now the merge is refused where the answer depends on it,
/// and says which object is missing; nothing is changed.
#[test]
fn a_folder_that_cannot_be_read_is_not_an_empty_one() {
    for (name, theirs, setting) in
        [("renormalize", APART, Some(("merge.renormalize", "true"))), ("a conflict's markers", SAME_LINE, None)]
    {
        for is_damaged in [false, true] {
            let sb = Sandbox::new("merge_unread_folder");
            let d = sb.path("work");
            std::fs::create_dir_all(&d).unwrap();
            git_ok(&d, &["init", "-q", "--initial-branch=main"]);
            write(&d, "quiet/in/k.txt", "k\n");
            fixture(&d, "", "none", theirs.as_bytes(), false);
            if let Some((key, value)) = setting {
                git_ok(&d, &["config", key, value]);
            }
            let folder = git_ok(&d, &["rev-parse", "HEAD:quiet/in"]).trim().to_string();
            if is_damaged {
                std::fs::remove_file(git_dir(&d).join("objects").join(&folder[..2]).join(&folder[2..])).unwrap();
            }
            let before = (git_ok(&d, &["rev-parse", "HEAD"]), std::fs::read(git_dir(&d).join("index")).unwrap());
            let head = before.0.trim().to_string();
            let merged = native_dated(T0 + 9).merge_branch(&location(&d), "main", &head, "side", None, &Cancel::new());
            let said = merged.err().map(|error| format!("{error:#}")).unwrap_or_default();
            println!("EVIDENCE|{name}, damaged {is_damaged}: {said}");
            assert_eq!(said.contains(&folder), is_damaged, "{name}: {said}");
            if is_damaged {
                let after = (git_ok(&d, &["rev-parse", "HEAD"]), std::fs::read(git_dir(&d).join("index")).unwrap());
                assert!(before == after && std::fs::read_to_string(d.join("a.txt")).unwrap() == MAIN, "{name}");
                assert!(!git_dir(&d).join("MERGE_HEAD").exists(), "{name}");
            }
        }
    }
}
