//! Which files a write refuses because Git would convert them (`filter`, `working-tree-encoding`): the attributes are
//! read the way Git reads them (quoted patterns, lines Git ignores, the direction of the command), and an attribute
//! that cannot be read is a refusal, never "no filter".

use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::index_txn::IndexTxn;
use sgd_core::native_write::switch_branch;
use std::path::Path;

/// Commits everything with a date that depends only on how many commits the history has, so the oracle's repository
/// and ours get the same ids.
fn commit_all(dir: &Path, message: &str) {
    let count: i64 = git_ok(dir, &["rev-list", "--all", "--count"]).trim().parse().unwrap_or(0);
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 5000 + count * 10, &["commit", "-q", "-m", message]);
}

/// `main` holds `.gitattributes` with `rules`; the branch `attr` is one commit ahead with `files` added.
fn branch_with(pair: &Pair, rules: &str, files: &[(&str, &str)]) {
    pair.both(|d| {
        write(d, ".gitattributes", rules);
        commit_all(d, "attributes");
        git_ok(d, &["switch", "-q", "-c", "attr"]);
        for (name, text) in files {
            write(d, name, text);
        }
        commit_all(d, "files");
        git_ok(d, &["switch", "-q", "main"]);
    });
}

fn refused(error: &anyhow::Error) -> String {
    sgd_core::unsupported(error)
        .unwrap_or_else(|| panic!("an Unsupported refusal was expected, got: {error:#}"))
        .requirement
        .clone()
}

fn switch_refused(pair: &Pair) -> String {
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "attr", &Cancel::new()).expect_err("must refuse");
    let reason = refused(&error);
    assert_eq!(snapshot(&pair.native), before, "a refusal changes nothing");
    reason
}

fn switch_matches_git(pair: &Pair, what: &str) {
    git_ok(&pair.git, &["switch", "-q", "attr"]);
    switch_branch(&native(), &pair.location(), "attr", &Cancel::new()).expect("the switch");
    assert_same(what, pair);
}

/// A filter that is only named does nothing: the settings have a command for `own`.
fn own_filter(pair: &Pair) {
    pair.both(|d| git_ok(d, &["config", "filter.own.clean", "cat"]));
}

/// A working file Git's checkout sees as filtered: `smudge` upper-cases it, so the oracle shows which rules applied.
fn upper_case_filter(pair: &Pair) {
    pair.both(|d| {
        git_ok(d, &["config", "filter.up.smudge", "tr a-z A-Z"]);
        git_ok(d, &["config", "filter.up.clean", "tr a-z A-Z"]);
    });
}

// ----- switch -----

#[test]
fn a_quoted_pattern_with_a_filter_refuses_the_switch() {
    let sb = Sandbox::new("g2_attr_quoted");
    let pair = Pair::new(&sb);
    own_filter(&pair);
    branch_with(&pair, "\"my file.txt\" filter=own\n", &[("my file.txt", "payload\n")]);
    let reason = switch_refused(&pair);
    assert!(reason.contains("filter") && reason.contains("my file.txt"), "{reason}");
    assert!(!pair.native.join("my file.txt").exists());
}

#[test]
fn a_filter_in_a_folder_above_the_file_refuses_the_switch_whether_or_not_the_rules_change() {
    for rules_change in [false, true] {
        let sb = Sandbox::new("g2_attr_parent");
        let pair = Pair::new(&sb);
        own_filter(&pair);
        pair.both(|d| {
            if !rules_change {
                write(d, "sub/.gitattributes", "*.big filter=own\n");
                commit_all(d, "rules");
            }
            git_ok(d, &["switch", "-q", "-c", "attr"]);
            if rules_change {
                write(d, "sub/.gitattributes", "*.big filter=own\n");
            }
            write(d, "sub/deep/x.big", "payload\n");
            commit_all(d, "files");
            git_ok(d, &["switch", "-q", "main"]);
        });
        let reason = switch_refused(&pair);
        assert!(reason.contains("filter"), "rules_change={rules_change}: {reason}");
    }
}

#[test]
fn lines_git_ignores_do_not_refuse_the_switch() {
    for (name, rules) in [
        ("negated", "!*.big filter=lfs\n"),
        ("note", "*.big filter=lfs # note\n"),
        ("comment", "# *.big filter=lfs\n"),
        ("only_unset", "*.big -filter\n"),
    ] {
        let sb = Sandbox::new(&format!("g2_attr_ignored_{name}"));
        let pair = Pair::new(&sb);
        branch_with(&pair, rules, &[("payload.big", "payload\n")]);
        switch_matches_git(&pair, name);
        assert_eq!(read(&pair.native, "payload.big"), "payload\n", "{name}: the file is written as it is");
    }
}

#[test]
fn a_switch_reads_the_index_before_the_working_file() {
    // The index (the target's, here the same as HEAD's) has no rule; the working file gained one that is not staged.
    // Git writes the file unconverted, and so does the engine: it does not refuse for a rule Git does not use.
    let sb = Sandbox::new("g2_attr_index_first_open");
    let pair = Pair::new(&sb);
    upper_case_filter(&pair);
    branch_with(&pair, "*.txt text\n", &[("payload.big", "payload\n")]);
    pair.both(|d| write(d, ".gitattributes", "*.txt text\n*.big filter=up\n"));
    switch_matches_git(&pair, "working file has a rule the index lacks");
    assert_eq!(read(&pair.git, "payload.big"), "payload\n", "Git ignored the working file's rule");

    // The index has the rule, the working file dropped it: Git converts (the oracle shows it), the engine refuses.
    let sb = Sandbox::new("g2_attr_index_first_closed");
    let pair = Pair::new(&sb);
    upper_case_filter(&pair);
    branch_with(&pair, "*.big filter=up\n", &[("payload.big", "payload\n")]);
    pair.both(|d| write(d, ".gitattributes", "*.txt text\n"));
    git_ok(&pair.git, &["switch", "-q", "attr"]);
    assert_eq!(read(&pair.git, "payload.big"), "PAYLOAD\n", "Git used the index's rule");
    git_ok(&pair.git, &["switch", "-q", "main"]);
    assert!(switch_refused(&pair).contains("filter"));
}

#[test]
fn a_gitattributes_that_cannot_be_read_refuses_the_switch() {
    let sb = Sandbox::new("g2_attr_unreadable");
    let pair = Pair::new(&sb);
    // A .gitattributes with a NUL byte is a file the reader declines (Git reads it as text up to the NUL); it is in the
    // index of the target, which is where a switch reads it first.
    pair.both(|d| {
        std::fs::write(d.join(".gitattributes"), b"*.txt text\0\n").unwrap();
        commit_all(d, "attributes");
        git_ok(d, &["switch", "-q", "-c", "attr"]);
        write(d, "payload.big", "payload\n");
        commit_all(d, "files");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let reason = switch_refused(&pair);
    assert!(reason.contains("could not be read the way Git reads them"), "{reason}");
}

// ----- staging -----

fn stage(dir: &Path, path: &str, git: &sgd_core::Git) -> anyhow::Result<()> {
    let mut txn = IndexTxn::begin(dir, "test")?;
    txn.stage_paths(git, "test", &[path])?;
    txn.commit().map_err(|e| anyhow::anyhow!("{e}"))
}

fn ls_files(dir: &Path) -> String {
    git_ok(dir, &["ls-files", "-s"])
}

#[test]
fn a_quoted_pattern_with_a_filter_refuses_staging() {
    let sb = Sandbox::new("g2_attr_stage_quoted");
    let pair = Pair::new(&sb);
    own_filter(&pair);
    pair.both(|d| {
        write(d, ".gitattributes", "\"my file.txt\" filter=own\n");
        commit_all(d, "rules");
        write(d, "my file.txt", "payload\n");
    });
    let before = snapshot(&pair.native);
    let error = stage(&pair.native, "my file.txt", &native()).expect_err("must refuse");
    assert!(refused(&error).contains("filter"), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn lines_git_ignores_do_not_refuse_staging() {
    for (name, rules) in [("negated", "!*.big filter=lfs\n"), ("note", "*.big filter=lfs # note\n")] {
        let sb = Sandbox::new(&format!("g2_attr_stage_ignored_{name}"));
        let pair = Pair::new(&sb);
        pair.both(|d| {
            write(d, ".gitattributes", rules);
            commit_all(d, "rules");
            write(d, "payload.big", "payload\n");
        });
        git_ok(&pair.git, &["add", "payload.big"]);
        stage(&pair.native, "payload.big", &native()).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(ls_files(&pair.native), ls_files(&pair.git), "{name}");
    }
}

#[test]
fn staging_reads_the_working_file_before_the_index() {
    // The committed rule is gone from the working file: `git add` does not convert, and the engine does not refuse.
    let sb = Sandbox::new("g2_attr_stage_file_first_open");
    let pair = Pair::new(&sb);
    upper_case_filter(&pair);
    pair.both(|d| {
        write(d, ".gitattributes", "*.big filter=up\n");
        commit_all(d, "rules");
        write(d, ".gitattributes", "*.txt text\n");
        write(d, "payload.big", "payload\n");
    });
    git_ok(&pair.git, &["add", "payload.big"]);
    stage(&pair.native, "payload.big", &native()).expect("staged");
    assert_eq!(ls_files(&pair.native), ls_files(&pair.git));
    assert_eq!(git_ok(&pair.git, &["show", ":payload.big"]), "payload\n");

    // The rule is only in the working file: `git add` converts (the oracle shows it), the engine refuses.
    let sb = Sandbox::new("g2_attr_stage_file_first_closed");
    let pair = Pair::new(&sb);
    upper_case_filter(&pair);
    pair.both(|d| {
        write(d, ".gitattributes", "*.big filter=up\n");
        write(d, "payload.big", "payload\n");
    });
    git_ok(&pair.git, &["add", "payload.big"]);
    assert_eq!(git_ok(&pair.git, &["show", ":payload.big"]), "PAYLOAD\n", "Git converted");
    let before = snapshot(&pair.native);
    let error = stage(&pair.native, "payload.big", &native()).expect_err("must refuse");
    assert!(refused(&error).contains("filter"), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn a_gitattributes_that_cannot_be_read_refuses_staging() {
    let sb = Sandbox::new("g2_attr_stage_unreadable");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        std::fs::write(d.join(".gitattributes"), b"*.txt text\0\n").unwrap();
        write(d, "payload.big", "payload\n");
    });
    let error = stage(&pair.native, "payload.big", &native()).expect_err("must refuse");
    assert!(refused(&error).contains("could not be read the way Git reads them"), "{error}");
}
