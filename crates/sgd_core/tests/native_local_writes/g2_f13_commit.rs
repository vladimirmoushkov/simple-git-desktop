//! G2 finding 13: encoding attributes, strict signing, flush to disk (with its cost), and the identity's dots.

use super::g2_common::*;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{CommitRequest, commit, enable_flush_to_disk};

fn native_commit(pair: &Pair, message: &str, time: i64) -> anyhow::Result<sgd_core::native_write::CommitOutcome> {
    let request = CommitRequest { message: message.into(), default_identity: None };
    commit(&native_dated(time), &pair.location(), &request, &Cancel::new())
}

#[test]
fn a_working_tree_encoding_attribute_is_refused_like_a_filter() {
    use sgd_core::native_write::switch_branch;
    let sb = Sandbox::new("g2_f13_encoding");
    let pair = Pair::new(&sb);
    // the target branch brings the attribute and a file it applies to; libgit2 would write UTF-8 where Git converts
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "enc", "main"]);
        write(d, ".gitattributes", "*.txt working-tree-encoding=UTF-16LE\n");
        git_ok(d, &["add", ".gitattributes"]);
        git_dated_ok(d, T0 + 800, &["commit", "-q", "-m", "enc"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "enc", &Cancel::new()).expect_err("must refuse");
    assert!(is_unsupported(&error), "{error}");
    assert_eq!(snapshot(&pair.native), before);
    // the same attribute already in the working tree and index of the branch being left
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "enc"]);
    });
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "other", &Cancel::new()).expect_err("must refuse");
    assert!(is_unsupported(&error), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn an_invalid_signing_setting_stops_the_commit() {
    let sb = Sandbox::new("g2_f13_sign");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
        git_ok(d, &["config", "commit.gpgsign", "maybe"]);
    });
    let oracle = git_dated_try(&pair.git, T0 + 800, &["commit", "-q", "-m", "x"]);
    assert!(!oracle.ok(), "git: {}", oracle.text());
    let before = snapshot(&pair.native);
    let error = native_commit(&pair, "x", T0 + 800).expect_err("must not make an unsigned commit");
    assert!(is_unsupported(&error) || error.downcast_ref::<sgd_core::GitError>().is_some(), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn the_comment_character_only_matters_with_strip() {
    let sb = Sandbox::new("g2_f13_comment");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
        git_ok(d, &["config", "core.commentChar", "auto"]);
    });
    let (oracle, result) = commit_pair(&pair, "message", T0 + 810);
    assert!(oracle.ok(), "{}", oracle.text());
    result.expect("commentChar=auto is fine with the default cleanup");
    assert_same("commit with commentChar=auto", &pair);
    pair.both(|d| {
        write(d, "m.txt", "m\n");
        git_ok(d, &["add", "m.txt"]);
        git_ok(d, &["config", "commit.cleanup", "strip"]);
    });
    let before = snapshot(&pair.native);
    let error = native_commit(&pair, "again", T0 + 820).expect_err("strip needs a single-character comment char");
    assert!(is_unsupported(&error), "{error}");
    assert_eq!(snapshot(&pair.native), before);
}

#[test]
fn a_name_that_ends_in_a_dot_keeps_it() {
    let sb = Sandbox::new("g2_f13_dot");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "user.name", "John Smith Jr."]);
        write(d, "n.txt", "n\n");
        git_ok(d, &["add", "n.txt"]);
    });
    git_ok(&pair.git, &["commit", "-q", "-m", "dot"]);
    let request = CommitRequest { message: "dot".into(), default_identity: None };
    commit(&native(), &pair.location(), &request, &Cancel::new()).unwrap();
    let who = |d: &std::path::Path| git_ok(d, &["log", "-1", "--format=%an|%cn"]).trim().to_string();
    assert_eq!(who(&pair.native), "John Smith Jr.|John Smith Jr.");
    assert_eq!(who(&pair.native), who(&pair.git));
}

#[test]
fn the_flush_to_disk_timing_costs_what_the_evidence_says() {
    let sb = Sandbox::new("g2_f13_fsync");
    let pair = Pair::new(&sb);
    let rounds = 15usize;
    let mut results: Vec<(&str, Vec<f64>)> = Vec::new();
    // alternate off and on so that a drifting machine load hits both the same way; only the native commit is timed
    for (label, on) in [("warm-up", true), ("off", false), ("on", true), ("off", false), ("on", true)] {
        enable_flush_to_disk(on);
        let mut times = Vec::new();
        for n in 0..rounds {
            write(&pair.native, "f.txt", &format!("{label} {n} {}\n", results.len()));
            git_ok(&pair.native, &["add", "f.txt"]);
            let started = std::time::Instant::now();
            native_commit(&pair, &format!("{label} {n}"), T0 + 900 + (results.len() * rounds + n) as i64).unwrap();
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        results.push((label, times));
    }
    enable_flush_to_disk(true);
    let median = |label: &str| -> f64 {
        let mut all: Vec<f64> =
            results.iter().filter(|(l, _)| *l == label).flat_map(|(_, t)| t.iter().copied()).collect();
        all.sort_by(|a, b| a.partial_cmp(b).unwrap());
        all[all.len() / 2]
    };
    let (off, on) = (median("off"), median("on"));
    evidence(
        "g2 f13 median milliseconds per native commit (only the commit is timed, 30 commits each)",
        format!("flush off: {off:.1}; flush on: {on:.1}; extra: {:.1}", on - off),
    );
}
