//! What counting history costs in memory without a commit-graph, next to Git's own peak for the same question: the
//! history's total, ahead/behind, the commits that are not pushed, the newest unpublished one. A measurement, not a check:
//! `SGD_COUNT_REPO=<a new folder> cargo test -p sgd_core --test native_count_memory -- --ignored --nocapture measure`
//! makes a history of `SGD_COUNT_COMMITS` (1,000,000) commits there once and asks each question in a process of its own.
//! Linux only: the peaks are `/proc/<process>/status`, looked at every millisecond, and the system's own `VmHWM`.
#![cfg(target_os = "linux")]

mod common;

use sgd_core::Git;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ASK: &str = "SGD_COUNT_ASK";

fn folder() -> PathBuf {
    PathBuf::from(std::env::var_os("SGD_COUNT_REPO").expect("set SGD_COUNT_REPO to a folder for the generated history"))
}

fn git(folder: &Path, arguments: &[&str]) -> String {
    let output = common::command().current_dir(folder).args(arguments).output().expect("run Git");
    assert!(output.status.success(), "{arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// One long line of commits with a merged side commit after every seventh, one small file, and messages of an ordinary
/// length. `origin/near` is 5 ahead of and 10 behind `main`, `origin/old` is half the history behind.
fn make(folder: &Path, commits: usize) {
    std::fs::create_dir_all(folder).unwrap();
    git(folder, &["init", "--quiet", "--initial-branch=main", "."]);
    let mut import = common::command()
        .current_dir(folder)
        .args(["fast-import", "--quiet", "--depth=10"])
        .stdin(Stdio::piped())
        .spawn()
        .expect("run Git");
    let mut out = BufWriter::new(import.stdin.take().unwrap());
    let mut mark = 0usize;
    let mut commit = |out: &mut BufWriter<_>, branch: &str, from: usize, merged: Option<usize>| -> usize {
        mark += 1;
        let body = format!(
            "Change number {mark} of the generated history\n\nIt says why in a line or two, as most messages do, with a number \
             of its own: {:x}.\n",
            (mark as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        );
        let when = 1_000_000_000 + mark * 60;
        write!(out, "commit {branch}\nmark :{mark}\n").unwrap();
        for role in ["author", "committer"] {
            writeln!(out, "{role} Person {} <person{}@example.com> {when} +0000", mark % 50, mark % 50).unwrap();
        }
        write!(out, "data {}\n{body}\n", body.len()).unwrap();
        if from > 0 {
            writeln!(out, "from :{from}").unwrap();
        } else {
            out.write_all(b"M 100644 inline a.txt\ndata 2\na\n\n").unwrap();
        }
        if let Some(other) = merged {
            writeln!(out, "merge :{other}").unwrap();
        }
        out.write_all(b"\n").unwrap();
        mark
    };
    let (mut tip, mut made, mut old, mut fork) = (0, 0, 0, 0);
    while made < commits {
        if made % 8 == 6 && made + 2 <= commits {
            let side = commit(&mut out, "refs/heads/side", tip, None);
            tip = commit(&mut out, "refs/heads/main", tip, Some(side));
            made += 2;
        } else {
            tip = commit(&mut out, "refs/heads/main", tip, None);
            made += 1;
        }
        if old == 0 && made >= commits / 2 {
            old = tip;
        }
        if fork == 0 && made + 10 >= commits {
            fork = tip;
        }
    }
    let mut near = fork;
    for _ in 0..5 {
        near = commit(&mut out, "refs/remotes/origin/near", near, None);
    }
    write!(out, "reset refs/remotes/origin/old\nfrom :{old}\n\n").unwrap();
    drop(out);
    assert!(import.wait().unwrap().success());
    git(folder, &["update-ref", "-d", "refs/heads/side"]);
    git(folder, &["reset", "--quiet", "--hard"]);
    for (key, value) in [
        ("remote.origin.url", "nowhere"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/near"),
        ("gc.auto", "0"),
    ] {
        git(folder, &["config", key, value]);
    }
    assert!(
        !folder.join(".git/objects/info/commit-graph").exists()
            && !folder.join(".git/objects/info/commit-graphs").exists()
    );
}

/// The peak of a process: (private, of files, both at once by the system) in MB, its time, and what it printed.
fn watch(mut command: Command) -> (f64, f64, f64, f64, String) {
    let start = Instant::now();
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
    let status = format!("/proc/{}/status", child.id());
    // (read while it runs: a full pipe would stop it)
    let mut pipe = child.stdout.take().unwrap();
    let output = std::thread::spawn(move || {
        let mut text = Vec::new();
        pipe.read_to_end(&mut text).unwrap();
        text
    });
    let (mut private, mut files, mut both) = (0, 0, 0);
    while child.try_wait().unwrap().is_none() {
        let text = std::fs::read_to_string(&status).unwrap_or_default();
        let of = |key: &str| -> u64 {
            text.lines().find_map(|line| line.strip_prefix(key)?.split_whitespace().next()?.parse().ok()).unwrap_or(0)
        };
        private = private.max(of("RssAnon:"));
        files = files.max(of("RssFile:"));
        both = both.max(of("VmHWM:"));
        std::thread::sleep(Duration::from_millis(1));
    }
    let took = start.elapsed().as_secs_f64();
    let output = output.join().unwrap();
    // (1: "no" of `merge-base --is-ancestor`)
    assert!(matches!(child.wait().unwrap().code(), Some(0 | 1)));
    let mb = |kb: u64| kb as f64 / 1024.0;
    (mb(private), mb(files), mb(both), took, String::from_utf8_lossy(&output).into_owned())
}

#[test]
#[ignore = "a measurement"]
fn measure() {
    let folder = folder();
    let commits = std::env::var("SGD_COUNT_COMMITS").ok().and_then(|text| text.parse().ok()).unwrap_or(1_000_000);
    if !folder.join(".git").exists() {
        make(&folder, commits);
    }
    let size = |ending: &str| -> u64 {
        let entries = std::fs::read_dir(folder.join(".git/objects/pack")).unwrap().flatten();
        entries.filter(|e| e.path().extension().is_some_and(|x| x == ending)).map(|e| e.metadata().unwrap().len()).sum()
    };
    println!("EVIDENCE|{commits} commits, packs {} MB, their indexes {} MB", size("pack") >> 20, size("idx") >> 20);
    let questions: [(&str, &str, &[&str]); 11] = [
        ("nothing", "near", &["rev-parse", "HEAD"]),
        ("count", "near", &["rev-list", "--count", "HEAD"]),
        ("status", "near", &["rev-list", "--count", "--left-right", "HEAD...origin/near"]),
        ("status", "old", &["rev-list", "--count", "--left-right", "HEAD...origin/old"]),
        ("unpushed", "near", &["rev-list", "--max-count=2001", "origin/near..HEAD"]),
        ("unpushed", "old", &["rev-list", "--max-count=2001", "origin/old..HEAD"]),
        ("outgoing", "old", &["rev-list", "--count", "origin/old..HEAD"]),
        // (5 aside, half the history ahead, half the history behind)
        ("pushed", "near", &["merge-base", "--is-ancestor", "HEAD", "origin/near"]),
        ("pushed", "old", &["merge-base", "--is-ancestor", "HEAD", "origin/old"]),
        ("behind", "near", &["merge-base", "--is-ancestor", "origin/old", "origin/near"]),
        ("published", "near", &["rev-list", "--max-count=1", "HEAD", "--not", "--remotes"]),
    ];
    // `SGD_COUNT_ONLY=unpushed-old,outgoing-old`: those questions only
    let only = std::env::var("SGD_COUNT_ONLY").unwrap_or_default();
    for (ask, upstream, arguments) in questions {
        if !only.is_empty() && !only.split(',').any(|one| one == format!("{ask}-{upstream}")) {
            continue;
        }
        git(&folder, &["config", "branch.main.merge", &format!("refs/heads/{upstream}")]);
        for round in 1..=3 {
            let mut theirs = common::command();
            theirs.current_dir(&folder).args(arguments);
            let mut ours = Command::new(std::env::current_exe().unwrap());
            ours.args(["--ignored", "--nocapture", "--exact", "answer"]).env(ASK, ask);
            for (who, command) in [("Git", theirs), ("the engine", ours)] {
                let (private, files, both, took, said) = watch(command);
                let said = match said.split_once("ANSWER ") {
                    Some((_, answer)) => answer.lines().next().unwrap().to_string(),
                    None if said.lines().count() > 1 => format!("{} lines", said.lines().count()),
                    None => said.trim().replace('\t', " "),
                };
                println!(
                    "EVIDENCE|{ask}, {upstream}, round {round}: {who}: private {private:.0} MB, files {files:.0} MB, together \
                     {both:.0} MB, {took:.2} s: {said}"
                );
            }
        }
    }
}

/// One question, in the process `measure` starts.
#[test]
#[ignore = "run by `measure`"]
fn answer() {
    let Ok(ask) = std::env::var(ASK) else { return };
    let git: Git = common::native(vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())]);
    let location = git.open(&folder()).unwrap();
    let start = Instant::now();
    let said = match ask.as_str() {
        "nothing" => String::new(),
        "count" => {
            let head = git.read_sync_tips(&location).unwrap().head.unwrap();
            git.count_commits(&location, &head).unwrap().to_string()
        }
        "status" => {
            let status = git.status(&location).unwrap();
            format!("{} {}", status.ahead, status.behind)
        }
        "unpushed" => {
            let found = git.list_unpushed_commits(&location, 2000).unwrap();
            format!("{} {}", found.ids.len(), found.truncated)
        }
        "outgoing" => git.list_outgoing_commits(&location, 200).unwrap().count.to_string(),
        "pushed" => {
            let head = git.read_sync_tips(&location).unwrap().head.unwrap();
            format!("{:?}", git.is_on_upstream(&location, &head).unwrap())
        }
        "behind" => {
            let old = std::fs::read_to_string(folder().join(".git/refs/remotes/origin/old")).unwrap();
            format!("{:?}", git.is_on_upstream(&location, old.trim()).unwrap())
        }
        "published" => {
            let head = git.read_sync_tips(&location).unwrap().head.unwrap();
            let pending = git.read_pending_tip(&location, &head, true, &sgd_core::Cancel::new()).unwrap();
            format!("{}", pending.is_none())
        }
        other => panic!("{other}"),
    };
    println!("ANSWER {said} (in {:.2} s)", start.elapsed().as_secs_f64());
}
