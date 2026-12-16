//! A generated comparison with Git: random small working folders and random picks (files and lines), the same action
//! in two copies of a disposable repository, then the index, the objects, the status and the working files compared
//! (the working files must not change at all).
//!
//! `STAGING_SEED` sets the seed (printed at the start; the default is the clock), `STAGING_ROUNDS` the number of rounds
//! (40 by default, the evidence run uses 1,000 or more), `STAGING_ONLY=<n>` runs round `n` alone (every round derives
//! its own generator from the seed and its number, so a failure is reproduced with the two numbers printed with it).

use crate::compare::*;
use crate::lines::{changed_lines, patch_of, pick_of, request};
use crate::support::*;
use sgd_core::{Cancel, Change, DiffKind};
use std::path::Path;

struct Rng(u64);

impl Rng {
    fn new(seed: u64, round: u64) -> Rng {
        let mut rng = Rng(seed ^ round.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        rng.next();
        rng
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const NAMES: [&str; 12] = [
    "a.txt",
    "b.txt",
    "g.txt",
    "d/f1.txt",
    "d/e/f2.txt",
    "d/e/f3.txt",
    "sp ace.txt",
    "é/ü.txt",
    "x/y/z.txt",
    "-dash",
    "k.txt",
    "m.txt",
];

/// Rules for line ends and `ident`, in the forms Git reads: quoted patterns, `!` lines, a rule taken back, `ident`.
fn random_attributes(rng: &mut Rng) -> Option<String> {
    const RULES: [&str; 14] = [
        "* text=auto\n",
        "*.txt text\n",
        "*.txt -text\n",
        "* text eol=lf\n",
        "\"a.txt\" text\n",
        "\"sp ace.txt\" -text\n",
        "\"d/e/f2.txt\" text eol=crlf\n",
        "*.txt text\n!*.txt\n",
        "*.txt text\n*.txt !text\n",
        "* text ident\n",
        "*.txt ident\n",
        "d/* eol=crlf\n",
        "[a-b].txt text=auto\n",
        "*.txt text eol=crlf\n!b.txt\n",
    ];
    if rng.chance(35) {
        return None;
    }
    let mut text = String::new();
    for _ in 0..1 + rng.below(2) {
        text.push_str(RULES[rng.below(RULES.len())]);
    }
    Some(text)
}

const WORDS: [&str; 8] = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta"];

fn random_text(rng: &mut Rng) -> Vec<u8> {
    let count = rng.below(22);
    let eol: &[u8] = if rng.chance(15) { b"\r\n" } else { b"\n" };
    let mut out = Vec::new();
    for n in 0..count {
        let keyword = match rng.below(14) {
            0 => " $Id$",
            1 => " $Id: stale $",
            _ => "",
        };
        let line =
            format!("{} {}{}{keyword}", WORDS[rng.below(WORDS.len())], n, if rng.chance(10) { "\tx" } else { "" });
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(eol);
    }
    if count > 0 && rng.chance(12) {
        // a last line without a newline
        out.truncate(out.len() - eol.len());
    }
    out
}

/// Random edits of a text: replaced, inserted and deleted lines.
fn edited(rng: &mut Rng, text: &[u8]) -> Vec<u8> {
    let eol: &[u8] = if text.windows(2).any(|w| w == b"\r\n") { b"\r\n" } else { b"\n" };
    let mut lines: Vec<Vec<u8>> = text.split_inclusive(|b| *b == b'\n').map(|l| l.to_vec()).collect();
    let edits = 1 + rng.below(5);
    for _ in 0..edits {
        let at = rng.below(lines.len() + 1);
        match rng.below(3) {
            0 if at < lines.len() => {
                let mut line = format!("{} changed {}", WORDS[rng.below(WORDS.len())], rng.below(100)).into_bytes();
                line.extend_from_slice(eol);
                lines[at] = line;
            }
            1 => {
                let mut line = format!("inserted {}", rng.below(100)).into_bytes();
                line.extend_from_slice(eol);
                lines.insert(at, line);
            }
            _ if at < lines.len() => {
                lines.remove(at);
            }
            _ => {}
        }
    }
    lines.concat()
}

fn write_bytes(dir: &Path, name: &str, bytes: &[u8]) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

fn reset(dir: &Path) {
    git_ok(dir, &["reset", "-q", "--hard", "HEAD"]);
    git_ok(dir, &["clean", "-fdxq"]);
    let _ = std::fs::remove_file(dir.join(".git").join("info").join("exclude"));
}

/// Ignore rules that libgit2 reads differently from Git (a `!` rule that takes back one inside a folder's `*`, a rule
/// that ends in a slash, a nested file that takes a rule back, `info/exclude`): the files they are about, and which
/// of them to name in a request.
/// A label, the rule files (path, text) and the files and folders the round names.
type IgnoreSetup = (&'static str, &'static [(&'static str, &'static str)], &'static [&'static str]);

const IGNORE_SETUPS: [IgnoreSetup; 5] = [
    ("logs/* !.gitkeep", &[(".gitignore", "logs/*\n!.gitkeep\n")], &["logs/a.log", "logs/.gitkeep", "logs/d/x.log"]),
    ("bin/* !tool.sh", &[(".gitignore", "bin/*\n!tool.sh\n")], &["bin/tool.sh", "bin/other", "bin"]),
    ("*/", &[(".gitignore", "*/\n")], &["gen/x.txt", "top.dat", "gen"]),
    (
        "nested takes back",
        &[(".gitignore", "*.tmp\n"), ("sub/.gitignore", "!keep.tmp\n")],
        &["top.tmp", "sub/keep.tmp", "sub/other.tmp", "sub"],
    ),
    ("info/exclude", &[(".git/info/exclude", "ign/\n*.bak\n")], &["ign/a.txt", "x.bak", "y.txt", "ign"]),
];

/// What a round did, printed when the round panics (the failure message alone does not say how it got there).
#[derive(Default)]
struct RoundLog(Vec<String>);

impl RoundLog {
    fn push(&mut self, line: String) {
        self.0.push(line);
    }
}

impl Drop for RoundLog {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("THE ROUND DID: {}", self.0.join("; "));
        }
    }
}

/// One round. Returns what it did, for the evidence.
fn round(rig: &Rig, seed: u64, number: u64) -> String {
    let mut rng = Rng::new(seed, number);
    let mut log = RoundLog::default();
    // the base: committed files
    let mut base: Vec<(&str, Vec<u8>)> = Vec::new();
    for name in NAMES {
        if rng.chance(55) {
            base.push((name, random_text(&mut rng)));
        }
    }
    // how line ends are treated this round: core.autocrlf and a .gitattributes
    let auto = ["false", "false", "true", "input"][rng.below(4)];
    let attributes = random_attributes(&mut rng);
    // a rule that is changed in the working folder after the commit and not staged: `git add` reads the file
    let working_attributes = if rng.chance(20) { Some(random_attributes(&mut rng)) } else { None };
    // Lines are not staged in a file whose rules include `ident`, or when the attributes file is only in the index
    // (deleted, not staged): the comparison that cuts the lines declines both, by name.
    let uses_ident = [&attributes, working_attributes.as_ref().unwrap_or(&None)]
        .iter()
        .any(|a| a.as_ref().is_some_and(|text| text.contains("ident")))
        || (attributes.is_some() && matches!(working_attributes, Some(None)));
    log.push(format!("autocrlf={auto} attributes={attributes:?} unstaged attributes={working_attributes:?}"));
    rig.both(|d| {
        reset(d);
        git_ok(d, &["config", "core.autocrlf", auto]);
        for name in NAMES {
            let _ = std::fs::remove_file(d.join(name));
        }
        match &attributes {
            Some(text) => write_bytes(d, ".gitattributes", text.as_bytes()),
            None => {
                let _ = std::fs::remove_file(d.join(".gitattributes"));
            }
        }
        for (name, bytes) in &base {
            write_bytes(d, name, bytes);
        }
    });
    rig.both(|d| {
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 10_000 + number as i64, &["commit", "-q", "--allow-empty", "-m", "base"]);
    });
    if let Some(text) = &working_attributes {
        rig.both(|d| match text {
            Some(text) => write_bytes(d, ".gitattributes", text.as_bytes()),
            None => {
                let _ = std::fs::remove_file(d.join(".gitattributes"));
            }
        });
    }
    // ignore rules, and some of the files they are about named in one request (ignored files too: Git's hint)
    if rng.chance(30) {
        let (label, rules, files) = IGNORE_SETUPS[rng.below(IGNORE_SETUPS.len())];
        rig.both(|d| {
            for (file, text) in rules {
                let _ = std::fs::create_dir_all(d.join(file).parent().unwrap());
                write_bytes(d, file, text.as_bytes());
            }
            for file in files {
                if !file.contains('/') && !file.contains('.') {
                    continue; // a folder name: asked as it is, not created as a file
                }
                write_bytes(d, file, b"line\n");
            }
        });
        let named: Vec<Change> = files.iter().filter(|_| rng.chance(65)).map(|f| plain(f)).collect();
        if !named.is_empty() {
            log.push(format!(
                "ignore {label}: stage {}",
                named.iter().map(|c| c.path.as_str()).collect::<Vec<_>>().join(",")
            ));
            let (g, n) = rig.run_stage(&named);
            assert_eq!(g, n, "seed {seed} round {number}: stage named files with rules '{label}': {named:?}");
        }
    }
    // the working folder: edits, deletions, new files, renames, a folder where a file was
    let mut touched: Vec<String> = Vec::new();
    for (name, bytes) in &base {
        match rng.below(10) {
            0..=3 => {
                let new = edited(&mut rng, bytes);
                rig.both(|d| write_bytes(d, name, &new));
                touched.push(name.to_string());
            }
            4 => {
                rig.both(|d| std::fs::remove_file(d.join(name)).unwrap());
                touched.push(name.to_string());
            }
            5 if !bytes.is_empty() => {
                let to = format!("moved/{}", name.replace('/', "_"));
                let renamed = edited(&mut rng, bytes);
                rig.both(|d| {
                    std::fs::remove_file(d.join(name)).unwrap();
                    write_bytes(d, &to, &renamed);
                });
                touched.push(name.to_string());
                touched.push(to);
            }
            _ => {}
        }
    }
    for name in NAMES {
        if !base.iter().any(|(n, _)| n == &name) && rng.chance(25) {
            let bytes = random_text(&mut rng);
            rig.both(|d| write_bytes(d, name, &bytes));
            touched.push(name.to_string());
        }
    }
    if touched.is_empty() {
        let bytes = random_text(&mut rng);
        rig.both(|d| write_bytes(d, "k.txt", &bytes));
        touched.push("k.txt".into());
    }
    // a few operations
    for step in 0..1 + rng.below(4) {
        let status = rig.oracle.status(&location(&rig.pair.git)).unwrap().changes;
        if status.is_empty() {
            break;
        }
        let what = format!("seed {seed} round {number} step {step}");
        let before = worktree_files(&rig.pair.native);
        match rng.below(10) {
            0..=2 => {
                // stage some files
                let chosen: Vec<_> = status
                    .iter()
                    .filter(|c| c.is_untracked || c.worktree_code != '.')
                    .filter(|_| rng.chance(60))
                    .cloned()
                    .collect();
                if chosen.is_empty() {
                    continue;
                }
                log.push(format!("stage {}", chosen.iter().map(|c| c.path.as_str()).collect::<Vec<_>>().join(",")));
                let (g, n) = rig.run_stage(&chosen);
                assert_eq!(g, n, "{what}: stage {chosen:?}");
            }
            3..=4 => {
                let chosen: Vec<_> =
                    status.iter().filter(|c| c.is_staged()).filter(|_| rng.chance(60)).cloned().collect();
                if chosen.is_empty() {
                    continue;
                }
                log.push(format!("unstage {}", chosen.iter().map(|c| c.path.as_str()).collect::<Vec<_>>().join(",")));
                let (g, n) = rig.run_unstage(&chosen);
                assert_eq!(g, n, "{what}: unstage {chosen:?}");
            }
            _ => {
                // lines of one file (not where `ident` applies: staging lines of such a file is refused by name)
                if uses_ident {
                    continue;
                }
                let unstage = rng.chance(35);
                let candidates: Vec<_> = status
                    .iter()
                    .filter(|c| {
                        if unstage {
                            c.is_staged() && c.index_code == 'M'
                        } else {
                            (c.is_untracked || c.worktree_code == 'M') && !c.is_unmerged
                        }
                    })
                    .collect();
                if candidates.is_empty() {
                    continue;
                }
                let file = candidates[rng.below(candidates.len())];
                let kind = if unstage {
                    DiffKind::Index
                } else if file.is_untracked {
                    DiffKind::Untracked
                } else {
                    DiffKind::Worktree
                };
                let all = changed_lines(&patch_of(&rig.pair.git, &file.path, kind));
                if all.is_empty() {
                    continue;
                }
                let density = 20 + rng.below(70) as u64;
                let mut mask: Vec<bool> = all.iter().map(|_| rng.chance(density)).collect();
                if !mask.iter().any(|m| *m) {
                    mask[rng.below(all.len())] = true;
                }
                let pick = pick_of(&all, |n| mask[n]);
                log.push(format!(
                    "{} lines {}/{} of {}",
                    if unstage { "unstage" } else { "stage" },
                    pick.len(),
                    all.len(),
                    file.path
                ));
                let g = outcome(rig.oracle.apply_lines(
                    &location(&rig.pair.git),
                    &request(&rig.pair.git, &file.path, kind),
                    &pick,
                ));
                let n = outcome(rig.native.apply_lines(
                    &location(&rig.pair.native),
                    &request(&rig.pair.native, &file.path, kind),
                    &pick,
                ));
                assert_eq!(g, n, "{what}: lines of {}", file.path);
            }
        }
        assert_eq!(before, worktree_files(&rig.pair.native), "{what}: a working file changed");
    }
    if number.is_multiple_of(25) {
        // stat data are set where Git sets them (before `light` forgets them), and the refs and reflogs are the same
        assert_eq!(
            normalized_debug(&rig.pair.git),
            normalized_debug(&rig.pair.native),
            "seed {seed} round {number}: index entries and their stat data"
        );
        evidence("staging", format!("seed {seed} round {number}: index entries, stat data set as Git sets them"));
    }
    assert_same_light(&rig.pair, &format!("seed {seed} round {number}"));
    let _ = Cancel::new();
    log.0.join("; ")
}

#[test]
fn generated_comparison_with_git() {
    let seed: u64 = std::env::var("STAGING_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 & 0xffff_ffff
    });
    let rounds: u64 = std::env::var("STAGING_ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(40);
    let only: Option<u64> = std::env::var("STAGING_ONLY").ok().and_then(|s| s.parse().ok());
    evidence("staging-random", format!("seed={seed} rounds={}", if only.is_some() { 1 } else { rounds }));
    let rig = Rig::based("random");
    let started = std::time::Instant::now();
    let range = match only {
        Some(n) => n..n + 1,
        None => 0..rounds,
    };
    let mut done: u64 = 0;
    for number in range {
        let what = round(&rig, seed, number);
        done += 1;
        if done.is_multiple_of(50) || only.is_some() {
            evidence(
                "staging-random",
                format!("round {number}: {what}; {done} rounds in {:.0}s", started.elapsed().as_secs_f64()),
            );
        }
    }
    evidence(
        "staging-random",
        format!("seed={seed}: {done} rounds equal to Git's, in {:.0}s", started.elapsed().as_secs_f64()),
    );
}
