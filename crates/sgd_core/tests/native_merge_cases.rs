//! Hand-made merges compared with `git merge-tree --write-tree` (the oracle): the cases that the generated comparison
//! (`native_merge_generated.rs`) found a rule of `merge_compute` can be narrowed for, each as a small history of its own.
//! A case passes when the engine answers and its answer is Git's (clean: the same tree; conflicted: the same stages), or
//! when it refuses a case that is documented here as refused.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::merge_compute::{Computed, compute};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use support::*;

enum Oracle {
    Clean(String),
    Conflict { tree: String, stages: Vec<(u16, String, String, String)> },
    Failed(i32, String),
}

fn run_oracle(dir: &Path, ours: &str, theirs: &str) -> Oracle {
    let mut command = Command::new(common::git_executable());
    command
        .current_dir(dir)
        .args(["merge-tree", "--write-tree", "-z", "--no-messages", ours, theirs])
        .env("LC_ALL", "C");
    for (k, v) in base_variables() {
        command.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().expect("start git merge-tree");
    let code = output.status.code().unwrap_or(-1);
    let raw = String::from_utf8_lossy(&output.stdout).into_owned();
    match code {
        0 => Oracle::Clean(raw.trim_end_matches('\0').trim().to_string()),
        1 => {
            let mut parts = raw.split('\0');
            let tree = parts.next().unwrap_or("").to_string();
            let mut stages = Vec::new();
            for record in parts {
                if record.is_empty() {
                    break;
                }
                // `<mode> <object> <stage>\t<path>`
                let Some((head, path)) = record.split_once('\t') else { continue };
                let fields: Vec<&str> = head.split(' ').collect();
                if fields.len() == 3 {
                    stages.push((
                        fields[2].parse().unwrap_or(9),
                        fields[0].to_string(),
                        fields[1].to_string(),
                        path.to_string(),
                    ));
                }
            }
            stages.sort_by(|a, b| (&a.3, a.0).cmp(&(&b.3, b.0)));
            Oracle::Conflict { tree, stages }
        }
        other => Oracle::Failed(other, String::from_utf8_lossy(&output.stderr).trim().to_string()),
    }
}

fn mode_text(mode: u32) -> String {
    format!("{mode:06o}")
}

/// Compares an answer of the engine with Git's. `Ok` names the kind of agreement, `Err` the difference.
fn judge(oracle: &Oracle, dir: &Path, repo: &git2::Repository, computed: Computed) -> Result<&'static str, String> {
    match oracle {
        Oracle::Failed(..) => Err("git failed and the engine answered".to_string()),
        Oracle::Clean(tree) => {
            if !computed.is_clean() {
                return Err(format!(
                    "git merges cleanly, the engine reports conflicts in {:?}",
                    computed.conflicts.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>()
                ));
            }
            let mut index = computed.index;
            let ours_tree = index.write_tree_to(repo).unwrap().to_string();
            if &ours_tree != tree {
                return Err(format!("both merge cleanly to different trees: git {tree}, engine {ours_tree}"));
            }
            Ok("both merge cleanly to the same tree")
        }
        Oracle::Conflict { tree, stages } => {
            let engine_stages = stage_lines(&computed);
            if computed.is_clean() {
                return Err("git reports conflicts, the engine merges cleanly".to_string());
            }
            if &engine_stages != stages {
                return Err(format!("conflict entries differ:\n  git    {stages:?}\n  engine {engine_stages:?}"));
            }
            // the clean part equals Git's tree without the conflicted paths
            let conflicted: BTreeSet<String> = stages.iter().map(|s| s.3.clone()).collect();
            let git_clean = tree_entries(dir, tree, &conflicted);
            let engine_clean: Vec<(String, String, String)> = computed
                .entries
                .iter()
                .filter(|e| e.stage == 0)
                .map(|e| (String::from_utf8_lossy(&e.path).into_owned(), mode_text(e.mode), e.id.to_string()))
                .filter(|(p, _, _)| !conflicted.contains(p))
                .collect();
            if git_clean != engine_clean {
                return Err(format!("the clean part differs:\n  git    {git_clean:?}\n  engine {engine_clean:?}"));
            }
            Ok("both report the same conflicts")
        }
    }
}

fn stage_lines(computed: &Computed) -> Vec<(u16, String, String, String)> {
    let mut lines: Vec<(u16, String, String, String)> = computed
        .entries
        .iter()
        .filter(|e| e.stage != 0)
        .map(|e| (e.stage, mode_text(e.mode), e.id.to_string(), String::from_utf8_lossy(&e.path).into_owned()))
        .collect();
    lines.sort_by(|a, b| (&a.3, a.0).cmp(&(&b.3, b.0)));
    lines
}

fn tree_entries(dir: &Path, tree: &str, skip: &BTreeSet<String>) -> Vec<(String, String, String)> {
    let listing = git_ok(dir, &["ls-tree", "-r", "-z", tree]);
    let mut out: Vec<(String, String, String)> = listing
        .split('\0')
        .filter(|r| !r.is_empty())
        .filter_map(|r| {
            let (head, path) = r.split_once('\t')?;
            let fields: Vec<&str> = head.split(' ').collect();
            Some((path.to_string(), fields[0].to_string(), fields[2].to_string()))
        })
        .filter(|(p, _, _)| !skip.contains(p))
        .collect();
    out.sort();
    out
}

/// A history: `base` files, then `ours` and `theirs` each a list of (path, Some(text) | None for removed, mode-less).
fn history(
    name: &str,
    base: &[(&str, &str)],
    ours: &[(&str, Option<&str>)],
    theirs: &[(&str, Option<&str>)],
) -> (Sandbox, std::path::PathBuf, String, String) {
    let sandbox = Sandbox::new(name);
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", "false"]);
    for (path, text) in base {
        write(&dir, path, text);
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "base"]);
    let apply = |dir: &Path, changes: &[(&str, Option<&str>)], when: i64| {
        for (path, text) in changes {
            match text {
                Some(text) => write(dir, path, text),
                None => {
                    let _ = std::fs::remove_file(dir.join(path));
                }
            }
        }
        git_ok(dir, &["add", "-A"]);
        git_dated_ok(dir, when, &["commit", "-q", "-m", "change"]);
    };
    git_ok(&dir, &["switch", "-q", "-c", "theirs"]);
    apply(&dir, theirs, T0 + 100);
    git_ok(&dir, &["switch", "-q", "main"]);
    apply(&dir, ours, T0 + 200);
    let o = git_ok(&dir, &["rev-parse", "main"]).trim().to_string();
    let t = git_ok(&dir, &["rev-parse", "theirs"]).trim().to_string();
    (sandbox, dir, o, t)
}

/// What the engine answers for a history, against Git's. `Err(reason)` is a refusal; `Ok(kind)` an agreement.
fn answer(dir: &Path, ours: &str, theirs: &str) -> Result<&'static str, String> {
    let repo = git2::Repository::open(dir).unwrap();
    let oracle = run_oracle(dir, ours, theirs);
    let computed = compute(&repo, repo.revparse_single(ours).unwrap().id(), repo.revparse_single(theirs).unwrap().id())
        .expect("no repository failure");
    match computed {
        Err(refusal) => Err(refusal.reason.to_string()),
        Ok(computed) => match judge(&oracle, dir, &repo, computed) {
            Ok(kind) => Ok(kind),
            Err(difference) => panic!("the engine answered and differs from Git: {difference}"),
        },
    }
}

const LINES: &str = "alpha one\nbeta two\ngamma three\ndelta four\nepsilon five\nzeta six\neta seven\ntheta eight\n";

/// One side moves a file (unchanged or a little edited), the other edits it elsewhere: Git carries the edit along.
#[test]
fn a_file_moved_on_one_side_and_edited_on_the_other_merges_like_git() {
    let edited = LINES.replace("zeta six", "zeta SIX");
    let moved_and_touched = LINES.replace("alpha one", "alpha ONE");
    for (name, ours, theirs) in [
        ("move", vec![("a.txt", None), ("b.txt", Some(LINES))], vec![("a.txt", Some(edited.as_str()))]),
        (
            "move edited",
            vec![("a.txt", None), ("b.txt", Some(moved_and_touched.as_str()))],
            vec![("a.txt", Some(edited.as_str()))],
        ),
        ("move into folder", vec![("a.txt", None), ("d/a.txt", Some(LINES))], vec![("a.txt", Some(edited.as_str()))]),
    ] {
        for flip in [false, true] {
            let (o, t) = if flip { (&theirs, &ours) } else { (&ours, &theirs) };
            let (_sandbox, dir, o_id, t_id) =
                history(&format!("mv_{}", name.replace(' ', "_")), &[("a.txt", LINES), ("k.txt", "keep\n")], o, t);
            let kind =
                answer(&dir, &o_id, &t_id).unwrap_or_else(|reason| panic!("{name} (flipped {flip}) refused: {reason}"));
            assert_eq!(kind, "both merge cleanly to the same tree", "{name} (flipped {flip})");
        }
    }
}

/// The two edits of the same lines conflict: the engine either gives Git's conflict or refuses; it never differs.
#[test]
fn a_moved_file_whose_two_edits_conflict_is_never_answered_differently() {
    let ours_edit = LINES.replace("zeta six", "zeta OURS");
    let theirs_edit = LINES.replace("zeta six", "zeta THEIRS");
    let (_s, dir, o, t) = history(
        "mv_conflict",
        &[("a.txt", LINES), ("k.txt", "keep\n")],
        &[("a.txt", None), ("b.txt", Some(ours_edit.as_str()))],
        &[("a.txt", Some(theirs_edit.as_str()))],
    );
    let _ = answer(&dir, &o, &t);
}

/// A rename that is close to the threshold, an edit on the other side, is refused (the two measures may differ there).
#[test]
fn a_rename_near_the_similarity_threshold_is_refused() {
    let barely: String =
        LINES.lines().take(4).map(|l| format!("{l}\n")).collect::<String>() + "new one\nnew two\nnew three\nnew four\n";
    let (_s, dir, o, t) = history(
        "mv_near",
        &[("a.txt", LINES)],
        &[("a.txt", None), ("b.txt", Some(barely.as_str()))],
        &[("a.txt", Some(LINES.replace("zeta six", "zeta SIX").as_str()))],
    );
    if let Err(reason) = answer(&dir, &o, &t) {
        assert!(reason.starts_with("rename meets change"), "{reason}");
    }
}
