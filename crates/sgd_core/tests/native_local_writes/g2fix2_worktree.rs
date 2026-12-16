//! G2 fix round 2 (findings N1, N2, N3, N6): what is on the disk decides, not a fold of the names. Each case is run
//! with Git and with this engine on two copies of one repository; when Git refuses, this engine refuses and changes
//! nothing, and when both succeed the results are the same.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;
use std::path::Path;

fn commit_all(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

/// Git's switch to `target` in one copy, ours in the other; the verdict as the module's contract says.
fn switch_both(what: &str, pair: &Pair, target: &str) -> (bool, bool) {
    let oracle = git_try(&pair.git, &["switch", "-q", target]);
    let before = snapshot(&pair.native);
    let ours = switch_branch(&native(), &pair.location(), target, &Cancel::new());
    evidence(&format!("g2fix2 worktree {what}"), format!("git {}; ours {}", oracle.ok(), ours.is_ok()));
    if oracle.ok() {
        match &ours {
            Ok(()) => assert_same(what, pair),
            Err(error) => {
                assert!(is_unsupported(error) || !is_partial(error), "{what}: {error:#}");
                assert_eq!(snapshot(&pair.native), before, "{what}: a refusal changes nothing");
            }
        }
    } else {
        assert!(ours.is_err(), "{what}: Git refused ({}) and this engine went on", oracle.text());
        assert_eq!(snapshot(&pair.native), before, "{what}: a refusal changes nothing");
    }
    (oracle.ok(), ours.is_ok())
}

fn set_ignorecase(pair: &Pair, value: bool) {
    pair.both(|d| git_ok(d, &["config", "core.ignorecase", if value { "true" } else { "false" }]));
}

/// N1: the folder `d` becomes a file; an untracked file in it must survive (Git refuses).
#[test]
fn a_folder_that_becomes_a_file_never_takes_untracked_files_with_it() {
    for ignorecase in [true, false] {
        let sb = Sandbox::new(&format!("g2fix2_n1_{ignorecase}"));
        let pair = Pair::new(&sb);
        set_ignorecase(&pair, ignorecase);
        pair.both(|d| {
            write(d, "d/a.txt", "a\n");
            commit_all(d, T0 + 500, "folder");
            git_ok(d, &["switch", "-q", "-c", "t"]);
            git_ok(d, &["rm", "-q", "-r", "d"]);
            write(d, "d", "now a file\n");
            commit_all(d, T0 + 560, "file");
            git_ok(d, &["switch", "-q", "main"]);
            write(d, "d/u.txt", "mine\n");
        });
        let (git_ok_, ours_ok) = switch_both("N1 untracked file in the folder", &pair, "t");
        assert!(!git_ok_ && !ours_ok);
        assert_eq!(read(&pair.native, "d/u.txt"), "mine\n");
        // an embedded repository in it
        let sb2 = Sandbox::new(&format!("g2fix2_n1_repo_{ignorecase}"));
        let pair2 = Pair::new(&sb2);
        set_ignorecase(&pair2, ignorecase);
        pair2.both(|d| {
            write(d, "d/a.txt", "a\n");
            commit_all(d, T0 + 500, "folder");
            git_ok(d, &["switch", "-q", "-c", "t"]);
            git_ok(d, &["rm", "-q", "-r", "d"]);
            write(d, "d", "now a file\n");
            commit_all(d, T0 + 560, "file");
            git_ok(d, &["switch", "-q", "main"]);
            std::fs::create_dir_all(d.join("d/emb")).unwrap();
            git_ok(&d.join("d/emb"), &["init", "-q"]);
            write(d, "d/emb/x.txt", "x\n");
        });
        let _ = switch_both("N1 embedded repository in the folder", &pair2, "t");
        assert!(pair2.native.join("d/emb/x.txt").exists(), "the embedded repository's file is kept");
    }
}

fn disk_ignores_case(dir: &Path) -> bool {
    let probe = dir.join("CaseProbe.tmp");
    std::fs::write(&probe, "x").unwrap();
    let same = dir.join("caseprobe.tmp").exists();
    std::fs::remove_file(&probe).unwrap();
    same
}

/// N2: the target deletes `Docs/a.txt`, the disk has `docs/a.txt` with edits.
#[test]
fn a_file_whose_name_on_the_disk_has_other_capitals_is_not_deleted() {
    let sb = Sandbox::new("g2fix2_n2");
    let pair = Pair::new(&sb);
    if !disk_ignores_case(&pair.native) {
        evidence("g2fix2 worktree N2", "not run: this file system tells capitals apart");
        return;
    }
    set_ignorecase(&pair, true);
    pair.both(|d| {
        write(d, "Docs/a.txt", "a\n");
        commit_all(d, T0 + 500, "docs");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "Docs/a.txt"]);
        git_dated_ok(d, T0 + 560, &["commit", "-q", "-m", "no docs"]);
        git_ok(d, &["switch", "-q", "main"]);
        std::fs::rename(d.join("Docs"), d.join("tmp_docs")).unwrap();
        std::fs::rename(d.join("tmp_docs"), d.join("docs")).unwrap();
        write(d, "docs/a.txt", "my edit\n");
    });
    let (git, ours) = switch_both("N2 respelled folder with edits", &pair, "t");
    assert!(!git && !ours);
    assert_eq!(read(&pair.native, "docs/a.txt"), "my edit\n");
}

/// N3: an untracked `É.txt` and a target that adds `é.txt`; `C.TXT` and `c.txt` with `core.ignorecase=false`.
#[test]
fn an_untracked_file_is_not_overwritten_by_a_name_with_other_capitals() {
    for (ignorecase, existing, added) in
        [(true, "É.txt", "é.txt"), (false, "C.TXT", "c.txt"), (false, "É.txt", "é.txt")]
    {
        let sb = Sandbox::new(&format!("g2fix2_n3_{ignorecase}_{}", existing.len()));
        let pair = Pair::new(&sb);
        if !disk_ignores_case(&pair.native) {
            evidence("g2fix2 worktree N3", "not run: this file system tells capitals apart");
            return;
        }
        set_ignorecase(&pair, ignorecase);
        pair.both(|d| {
            git_ok(d, &["switch", "-q", "-c", "t"]);
            write(d, added, "from the branch\n");
            commit_all(d, T0 + 500, "adds");
            git_ok(d, &["switch", "-q", "main"]);
            write(d, existing, "mine\n");
        });
        let (git, ours) = switch_both(&format!("N3 {existing} and {added}, ignorecase {ignorecase}"), &pair, "t");
        if !git {
            assert!(!ours);
        }
        // whichever way Git went, nothing of ours is gone: the text is in some file of the folder
        let found = std::fs::read_dir(&pair.native)
            .unwrap()
            .flatten()
            .any(|e| std::fs::read_to_string(e.path()).is_ok_and(|t| t == "mine\n"));
        if !ours {
            assert!(found, "my file is still there");
        }
    }
}

/// N6: the target changes `.gitattributes` from `eol=lf` to `eol=crlf`.
#[test]
fn a_switch_that_changes_the_line_ending_rules_of_a_file_it_writes_is_refused() {
    let sb = Sandbox::new("g2fix2_n6");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, ".gitattributes", "*.txt text eol=lf\n");
        commit_all(d, T0 + 500, "lf");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        write(d, ".gitattributes", "*.txt text eol=crlf\n");
        write(d, "w.txt", "one\ntwo\n");
        commit_all(d, T0 + 560, "crlf");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let before = snapshot(&pair.native);
    let result = switch_branch(&native(), &pair.location(), "t", &Cancel::new());
    let error = result.expect_err("refused");
    assert!(is_unsupported(&error), "{error:#}");
    assert_eq!(snapshot(&pair.native), before);
}

// ----- libgit2 and Git read conversion rules differently (second recheck, findings 1 and 2) -----

/// `main` has `main_rules` as its `.gitattributes` (none when empty); `t` has `topic_rules` and adds `files`. With
/// `autocrlf` set, the working files are made after the commits. Either the switch is refused with nothing changed, or
/// it leaves exactly what Git leaves.
fn rules_case(what: &str, main_rules: &str, topic_rules: &str, files: &[(&str, &str)], autocrlf: bool, unstaged: &str) {
    let sb = Sandbox::new(&format!("g2fix2_rules_{}", what.replace([' ', '"', '!', '*', '.'], "_")));
    let pair = Pair::new(&sb);
    pair.both(|d| {
        if !main_rules.is_empty() {
            write(d, ".gitattributes", main_rules);
            commit_all(d, T0 + 500, "rules");
        }
        git_ok(d, &["switch", "-q", "-c", "t"]);
        if !topic_rules.is_empty() {
            write(d, ".gitattributes", topic_rules);
        }
        for (name, text) in files {
            write(d, name, text);
        }
        commit_all(d, T0 + 560, "topic");
        git_ok(d, &["switch", "-q", "main"]);
        if autocrlf {
            git_ok(d, &["config", "core.autocrlf", "true"]);
        }
        if !unstaged.is_empty() {
            write(d, ".gitattributes", unstaged);
        }
    });
    let (git_went, ours_went) = switch_both(&format!("rules {what}"), &pair, "t");
    assert!(git_went, "{what}: Git is expected to switch ({})", "oracle");
    if !ours_went {
        evidence(&format!("g2fix2 worktree rules {what}"), "refused");
    }
}

#[test]
fn a_switch_never_writes_files_by_other_line_ending_rules_than_gits() {
    let crlf = "one\r\ntwo\r\n";
    let lf = "one\ntwo\n";
    // finding 1: the rules change between the branches
    rules_case("crlf to lf", "* text eol=crlf\n", "* text eol=lf\n", &[("w.txt", lf)], false, "");
    rules_case("text off with autocrlf", "", "*.txt -text\n", &[("w.txt", crlf)], true, "");
    rules_case(
        "rule arrives with the target",
        "",
        "* text eol=crlf\n",
        &[(".editorconfig", lf), ("w.txt", lf)],
        false,
        "",
    );
    // finding 1: an unstaged rule in the working .gitattributes (Git ignores it, libgit2 applies it)
    rules_case(
        "unstaged working rule",
        "*.md text\n",
        "*.md text\n",
        &[("w.txt", lf)],
        false,
        "*.md text\n*.txt eol=crlf\n",
    );
    // finding 2: quoted patterns and a negated line, unchanged between the branches
    rules_case(
        "quoted eol",
        "\"toggle.txt\" text eol=crlf\n",
        "\"toggle.txt\" text eol=crlf\n",
        &[("toggle.txt", lf)],
        false,
        "",
    );
    rules_case(
        "quoted ident",
        "\"toggle.txt\" ident\n",
        "\"toggle.txt\" ident\n",
        &[("toggle.txt", "$Id$\n")],
        false,
        "",
    );
    rules_case(
        "quoted text with autocrlf",
        "\"toggle.txt\" -text\n",
        "\"toggle.txt\" -text\n",
        &[("toggle.txt", lf)],
        true,
        "",
    );
    rules_case("negated line", "* text\n!*.md -text\n", "* text\n!*.md -text\n", &[("r.md", lf)], true, "");
    rules_case("comment line", "# note\n*.txt eol=crlf\n", "# note\n*.txt eol=crlf\n", &[("w.txt", lf)], false, "");
}
