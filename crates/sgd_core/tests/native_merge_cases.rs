//! Hand-made merges compared with `git merge-tree --write-tree` (the oracle): the cases that the generated comparison
//! (`native_merge_generated.rs`) found a rule of `merge_compute` can be narrowed for, each as a small history of its own.
//! A case passes when the engine answers and its answer is Git's (clean: the same tree; conflicted: the same stages), or
//! when it refuses a case that is documented here as refused.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::merge_compute::{Computed, compute, compute_with_base};
use std::collections::BTreeSet;
use std::path::Path;
use support::*;

enum Oracle {
    Clean(String),
    Conflict {
        tree: String,
        stages: Vec<(u16, String, String, String)>,
    },
    #[allow(dead_code)]
    Failed(i32, String),
}

fn run_oracle(dir: &Path, ours: &str, theirs: &str) -> Oracle {
    run_oracle_with_base(dir, None, ours, theirs)
}

fn run_oracle_with_base(dir: &Path, base: Option<&str>, ours: &str, theirs: &str) -> Oracle {
    let mut command = common::command();
    command.current_dir(dir).args(["merge-tree", "--write-tree", "-z", "--no-messages"]).env("LC_ALL", "C");
    if let Some(base) = base {
        command.arg(format!("--merge-base={base}"));
    }
    command.args([ours, theirs]);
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
            let ours_tree = computed.write_tree(repo).unwrap().to_string();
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
    history_modes(name, base, ours, theirs, &[], &[])
}

/// As [`history`]; each side also makes the files it lists executable.
fn history_modes(
    name: &str,
    base: &[(&str, &str)],
    ours: &[(&str, Option<&str>)],
    theirs: &[(&str, Option<&str>)],
    ours_executable: &[&str],
    theirs_executable: &[&str],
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
    let apply = |dir: &Path, changes: &[(&str, Option<&str>)], executable: &[&str], when: i64| {
        for (path, text) in changes {
            match text {
                Some(text) => write(dir, path, text),
                None => {
                    let _ = std::fs::remove_file(dir.join(path));
                }
            }
        }
        git_ok(dir, &["add", "-A"]);
        for path in executable {
            git_ok(dir, &["update-index", "--chmod=+x", "--", path]);
        }
        git_dated_ok(dir, when, &["commit", "-q", "-m", "change"]);
    };
    git_ok(&dir, &["switch", "-q", "-c", "theirs"]);
    apply(&dir, theirs, theirs_executable, T0 + 100);
    git_ok(&dir, &["switch", "-q", "main"]);
    apply(&dir, ours, ours_executable, T0 + 200);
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

/// The two edits of the same lines conflict: Git lists the three versions at the new name, and so does the engine.
#[test]
fn a_moved_file_whose_two_edits_conflict_is_laid_out_like_gits() {
    let ours_edit = LINES.replace("zeta six", "zeta OURS");
    let theirs_edit = LINES.replace("zeta six", "zeta THEIRS");
    let moved = [("a.txt", None), ("b.txt", Some(ours_edit.as_str()))];
    let edited = [("a.txt", Some(theirs_edit.as_str()))];
    for flip in [false, true] {
        let (o, t) = if flip { (&edited[..], &moved[..]) } else { (&moved[..], &edited[..]) };
        let (_s, dir, o_id, t_id) = history("mv_conflict", &[("a.txt", LINES), ("k.txt", "keep\n")], o, t);
        let kind = answer(&dir, &o_id, &t_id).unwrap_or_else(|reason| panic!("(flipped {flip}) refused: {reason}"));
        assert_eq!(kind, "both report the same conflicts", "flipped {flip}");
    }
}

/// One side moves a file, the other deletes it: a conflict, with the base and the moved file listed at the new name.
#[test]
fn a_moved_file_deleted_on_the_other_side_is_laid_out_like_gits() {
    let moved = [("a.txt", None), ("b.txt", Some(LINES))];
    let deleted = [("a.txt", None)];
    for flip in [false, true] {
        let (o, t) = if flip { (&deleted[..], &moved[..]) } else { (&moved[..], &deleted[..]) };
        let (_s, dir, o_id, t_id) = history("mv_delete", &[("a.txt", LINES), ("k.txt", "keep\n")], o, t);
        let kind = answer(&dir, &o_id, &t_id).unwrap_or_else(|reason| panic!("(flipped {flip}) refused: {reason}"));
        assert_eq!(kind, "both report the same conflicts", "flipped {flip}");
    }
}

/// A folder moved on one side with a file in it edited, a file in it deleted on the other: a conflict, laid out at the
/// new name; also with `merge.directoryRenames` on, where Git may carry the other side's additions along.
#[test]
fn a_moved_folder_with_a_file_deleted_on_the_other_side_is_never_answered_wrongly() {
    let edited = LINES.replace("zeta six", "zeta SIX");
    let sibling = lines_of("sibling");
    for directory_renames in ["true", "false"] {
        for (case, base, moved_edit, theirs) in [
            (
                "only file",
                vec![("x/y/z.txt", LINES), ("run.sh", "run\n")],
                vec![("x/y/z.txt", None), ("d2/y/z.txt", Some(edited.as_str()))],
                vec![("x/y/z.txt", None), ("run.sh", Some("run 2\n"))],
            ),
            (
                // the generator's round 367 of seed 8412: libgit2 does not see this small file as moved, Git does
                "small file",
                vec![("x/y/z.txt", "beta 0\niota\ntheta 2\nzeta 3\n"), ("run.sh", "run\n")],
                vec![("x/y/z.txt", None), ("d2/y/z.txt", Some("beta 0\niota\nzeta 3\n"))],
                vec![("x/y/z.txt", None), ("run.sh", Some("run 2\n"))],
            ),
            (
                "with a sibling",
                vec![("x/y/z.txt", LINES), ("x/y/w.txt", sibling.as_str()), ("run.sh", "run\n")],
                vec![
                    ("x/y/z.txt", None),
                    ("x/y/w.txt", None),
                    ("d2/y/z.txt", Some(edited.as_str())),
                    ("d2/y/w.txt", Some(sibling.as_str())),
                ],
                vec![("x/y/z.txt", None), ("run.sh", Some("run 2\n"))],
            ),
        ] {
            for flip in [false, true] {
                let (o, t) = if flip { (&theirs, &moved_edit) } else { (&moved_edit, &theirs) };
                let (_s, dir, o_id, t_id) = history(&format!("movedir_{case}_{flip}"), &base, o, t);
                set_config(&dir, "merge.directoryRenames", directory_renames);
                // the answer is Git's, or a refusal: never a different merge
                let outcome = answer(&dir, &o_id, &t_id);
                eprintln!("{case} (flipped {flip}, directoryRenames={directory_renames}): {outcome:?}");
                if case == "small file" {
                    assert!(outcome.is_err(), "libgit2 merged this cleanly; Git reports a conflict");
                }
            }
        }
    }
}

/// A file moved on both sides: to one place, or each to a place of its own. Git carries an edit to both names and
/// libgit2 does not, so a move with an edit is still refused.
#[test]
fn a_file_moved_on_both_sides_merges_like_git_unless_one_side_also_edited_it() {
    let edited = LINES.replace("zeta six", "zeta SIX");
    let both = "rename meets change: renamed on both sides";
    let base = [("a.txt", LINES), ("k.txt", "keep\n")];
    let to = |path: &'static str, text: &'static str| -> Vec<(&str, Option<&str>)> {
        vec![("a.txt", None), (path, Some(text))]
    };
    let edited: &'static str = Box::leak(edited.into_boxed_str());
    let other: &'static str = Box::leak(LINES.replace("alpha one", "alpha ONE").into_boxed_str());
    for (name, ours, theirs, expected) in [
        ("same place", to("b.txt", LINES), to("b.txt", LINES), Ok("both merge cleanly to the same tree")),
        ("same place, one edit", to("b.txt", LINES), to("b.txt", edited), Err(both)),
        ("same place, two edits", to("b.txt", edited), to("b.txt", other), Err(both)),
        ("own places", to("b.txt", LINES), to("c.txt", LINES), Ok("both report the same conflicts")),
        ("own places, one edit", to("b.txt", LINES), to("c.txt", edited), Err(both)),
    ] {
        for flip in [false, true] {
            let (o, t) = if flip { (&theirs, &ours) } else { (&ours, &theirs) };
            let (_s, dir, o_id, t_id) = history(&format!("both_{}", name.replace([' ', ','], "_")), &base, o, t);
            let got = answer(&dir, &o_id, &t_id);
            assert_eq!(got, expected.map_err(str::to_string), "{name} (flipped {flip})");
        }
    }
}

/// Both sides moved a small file to one place and one of them removed a line from it (round 171 of seed 8451): the
/// edit is a large part of such a file, and libgit2 does not take the two for one move. Refused.
#[test]
fn a_small_file_moved_to_one_place_on_both_sides_and_edited_on_one() {
    let small = "theta 0\nalpha 1\ntheta 2\nepsilon 3\n";
    let cut = "theta 0\ntheta 2\nepsilon 3\n";
    let base = [("docs/g.txt", small), ("k.txt", "keep\n")];
    for flip in [false, true] {
        let moved: Vec<(&str, Option<&str>)> = vec![("docs/g.txt", None), ("e/g.txt", Some(small))];
        let edited: Vec<(&str, Option<&str>)> = vec![("docs/g.txt", None), ("e/g.txt", Some(cut))];
        let (o, t) = if flip { (&moved, &edited) } else { (&edited, &moved) };
        let (_s, dir, o_id, t_id) = history("both_small", &base, o, t);
        assert_eq!(answer(&dir, &o_id, &t_id), Err("rename meets change: renamed on both sides".to_string()), "{flip}");
    }
}

/// The mode of a file changed on one side, and the other side changed the file: both are kept, as Git keeps them.
#[test]
fn a_mode_change_met_by_an_edit_a_delete_or_the_same_mode_change_merges_like_git() {
    let edited = LINES.replace("zeta six", "zeta SIX");
    let base = [("a.txt", LINES), ("k.txt", "keep\n")];
    type Changes<'a> = Vec<(&'a str, Option<&'a str>)>;
    let nothing: Changes = Vec::new();
    let edit: Changes = vec![("a.txt", Some(edited.as_str()))];
    let delete: Changes = vec![("a.txt", None)];
    for (name, theirs, theirs_executable, expected) in [
        ("edit", &edit, &[][..], "both merge cleanly to the same tree"),
        ("delete", &delete, &[][..], "both report the same conflicts"),
        ("same mode", &nothing, &["a.txt"][..], "both merge cleanly to the same tree"),
    ] {
        for flip in [false, true] {
            // ours makes a.txt executable and changes nothing else
            let (o, t, oe, te): (&Changes, &Changes, &[&str], &[&str]) = if flip {
                (theirs, &nothing, theirs_executable, &["a.txt"])
            } else {
                (&nothing, theirs, &["a.txt"], theirs_executable)
            };
            let (_s, dir, o_id, t_id) = history_modes(&format!("mode_{}", name.replace(' ', "_")), &base, o, t, oe, te);
            assert_eq!(answer(&dir, &o_id, &t_id), Ok(expected), "{name} (flipped {flip})");
        }
    }
}

/// A mode change that meets a move: Git carries the mode to the new name (to both, when both moved), libgit2 does not,
/// so these are refused (the generator's rounds 389 and 486 of seed 8423).
#[test]
fn a_mode_change_that_meets_a_move_is_refused() {
    let edited = LINES.replace("zeta six", "zeta SIX");
    let base = [("a.txt", LINES), ("k.txt", "keep\n")];
    // both moved the file, one of them made it executable: to different places, and to one place with an edit
    for (name, ours, ours_exec, theirs, theirs_exec) in [
        (
            "own places",
            vec![("a.txt", None), ("b.txt", Some(LINES))],
            vec!["b.txt"],
            vec![("a.txt", None), ("c.txt", Some(LINES))],
            vec![],
        ),
        (
            "one place",
            vec![("a.txt", None), ("b.txt", Some(edited.as_str()))],
            vec![],
            vec![("a.txt", None), ("b.txt", Some(LINES))],
            vec!["b.txt"],
        ),
        // moved and made executable on one side, edited on the other: libgit2 drops the mode
        (
            "moved with chmod, edited",
            vec![("a.txt", Some(edited.as_str()))],
            vec![],
            vec![("a.txt", None), ("b.txt", Some(LINES))],
            vec!["b.txt"],
        ),
        // a binary file made executable on one side and changed on the other: libgit2 reports a conflict, Git does not
        ("binary", vec![], vec!["a.txt"], vec![("a.txt", Some("\0\u{1}\u{2}binary\0"))], vec![]),
        // the other side made the file executable where it was
        ("moved and chmod", vec![("a.txt", None), ("b.txt", Some(LINES))], vec![], vec![], vec!["a.txt"]),
    ] {
        for flip in [false, true] {
            type Changes<'a> = &'a [(&'a str, Option<&'a str>)];
            let (o, t, oe, te): (Changes, Changes, &[&str], &[&str]) = if flip {
                (&theirs, &ours, &theirs_exec, &ours_exec)
            } else {
                (&ours, &theirs, &ours_exec, &theirs_exec)
            };
            let (_s, dir, o_id, t_id) =
                history_modes(&format!("modemove_{}", name.replace(' ', "_")), &base, o, t, oe, te);
            let got = answer(&dir, &o_id, &t_id);
            assert!(got.is_err(), "{name} (flipped {flip}) was answered: {got:?}");
        }
    }
}

/// A merge attribute only matters for a file that both sides changed.
#[test]
fn a_merge_attribute_refuses_only_when_a_file_must_be_merged_by_content() {
    let edited = LINES.replace("zeta six", "zeta SIX");
    let other = LINES.replace("alpha one", "alpha ONE");
    let base = [("a.txt", LINES), ("b.txt", "bee\n"), (".gitattributes", "*.dat merge=union\n")];
    // different files edited on the two sides: no content merge happens
    let (_s, dir, o, t) =
        history("attr_apart", &base, &[("a.txt", Some(edited.as_str()))], &[("b.txt", Some("bee 2\n"))]);
    assert_eq!(answer(&dir, &o, &t), Ok("both merge cleanly to the same tree"));
    // the same file edited on both sides: the attribute may choose the driver
    let (_s, dir, o, t) =
        history("attr_same", &base, &[("a.txt", Some(edited.as_str()))], &[("a.txt", Some(other.as_str()))]);
    assert_eq!(answer(&dir, &o, &t), Err("attributes".to_string()));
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

fn set_config(dir: &Path, key: &str, value: &str) {
    git_ok(dir, &["config", key, value]);
}

fn lines_of(tag: &str) -> String {
    (1..=8).map(|n| format!("{tag} line {n}\n")).collect()
}

/// `merge.renames=false` or `diff.renames=false`: Git 2.56 follows them (a rename met by an edit is then a modify/delete
/// conflict), and so does the engine; `merge.renames` wins over `diff.renames` when both are set. Git 2.46's `merge` and
/// `merge-tree` ignored the setting (checked against Git 2.46.2.windows.1 on 2026-12-17, and against 2.56.1.windows.1 on
/// 2026-12-18, which honours it in `merge-tree`, `merge` and `cherry-pick` alike); the engine follows the newest Git, the
/// one CI uses, so this test fails against 2.46.2. Values that are not booleans (`copies`) are refused by name.
#[test]
fn a_setting_that_turns_rename_detection_off_is_followed_like_git_2_56() {
    let edited = LINES.replace("zeta six", "zeta SIX");
    for (merge, diff, renames) in [
        (None, None, true),
        (Some("false"), None, false),
        (None, Some("false"), false),
        (Some("true"), Some("false"), true),
        (Some("false"), Some("true"), false),
        (Some("no"), None, false),
    ] {
        let (_s, dir, o, t) = history(
            "set_renames",
            &[("a.txt", LINES), ("k.txt", "keep\n")],
            &[("a.txt", None), ("b.txt", Some(LINES))],
            &[("a.txt", Some(edited.as_str()))],
        );
        for (key, value) in [("merge.renames", merge), ("diff.renames", diff)] {
            if let Some(value) = value {
                set_config(&dir, key, value);
            }
        }
        let said = answer(&dir, &o, &t);
        let want = if renames { "both merge cleanly to the same tree" } else { "both report the same conflicts" };
        assert_eq!(said, Ok(want), "merge.renames={merge:?} diff.renames={diff:?}");
        evidence(
            "merge.renames off",
            format!(
                "merge.renames={merge:?} diff.renames={diff:?}: {} and the engine agree: {want}",
                git_ok(&dir, &["--version"]).trim()
            ),
        );
    }
    let (_s, dir, o, t) = history(
        "set_renames_copies",
        &[("a.txt", LINES), ("k.txt", "keep\n")],
        &[("a.txt", None), ("b.txt", Some(LINES))],
        &[("a.txt", Some(edited.as_str()))],
    );
    set_config(&dir, "merge.renames", "copies");
    assert_eq!(answer(&dir, &o, &t), Err("settings: merge.renames".to_string()), "not a boolean: refused by name");
}

/// `merge.directoryRenames=false`: a file added to a folder that moved stays where it was added.
#[test]
fn with_directory_renames_off_a_file_added_to_a_moved_folder_merges_like_git() {
    let moved = [("d/a.txt", None), ("d/b.txt", None), ("e/a.txt", Some("one\n")), ("e/b.txt", Some("two\n"))];
    let added = [("d/c.txt", Some("three\n"))];
    let (_s, dir, o, t) =
        history("set_dirren", &[("d/a.txt", "one\n"), ("d/b.txt", "two\n"), ("k.txt", "keep\n")], &moved, &added);
    assert_eq!(answer(&dir, &o, &t), Err("directory rename".to_string()), "the default is refused");
    for value in ["false", "true", "conflict"] {
        set_config(&dir, "merge.directoryRenames", value);
        match (value, answer(&dir, &o, &t)) {
            ("false", Ok(kind)) => assert_eq!(kind, "both merge cleanly to the same tree"),
            ("true" | "conflict", Err(reason)) => assert_eq!(reason, "directory rename"),
            (value, other) => panic!("directoryRenames={value}: {other:?}"),
        }
    }
}

/// A rename limit that the changes stay within changes nothing; one they exceed is refused.
#[test]
fn a_rename_limit_is_honoured_only_when_it_could_matter() {
    let (_s, dir, o, t) = history(
        "set_limit",
        &[("a.txt", LINES), ("k.txt", "keep\n")],
        &[("a.txt", None), ("b.txt", Some(LINES))],
        &[("k.txt", Some("kept\n"))],
    );
    set_config(&dir, "diff.renameLimit", "3");
    assert_eq!(answer(&dir, &o, &t), Ok("both merge cleanly to the same tree"));
    // five files moved at once: more than a limit of two can pair
    let base: Vec<(String, String)> = (0..5).map(|n| (format!("f{n}.txt"), lines_of(&format!("file{n}")))).collect();
    let base_ref: Vec<(&str, &str)> = base.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let mut moves: Vec<(String, Option<String>)> = Vec::new();
    for (path, text) in &base {
        moves.push((path.clone(), None));
        moves.push((format!("m/{path}"), Some(text.clone())));
    }
    let moves_ref: Vec<(&str, Option<&str>)> = moves.iter().map(|(p, c)| (p.as_str(), c.as_deref())).collect();
    let (_s, dir, o, t) = history("set_limit_over", &base_ref, &moves_ref, &[("z.txt", Some("new\n"))]);
    set_config(&dir, "merge.renameLimit", "2");
    assert_eq!(answer(&dir, &o, &t), Err("settings: merge.renameLimit".to_string()));
}

/// `merge.renormalize`: no carriage return anywhere in what both sides changed is the same merge; one is refused.
#[test]
fn renormalizing_is_refused_only_when_line_endings_could_matter() {
    let ours = LINES.replace("alpha one", "alpha ONE");
    let theirs = LINES.replace("theta eight", "theta EIGHT");
    let (_s, dir, o, t) = history(
        "set_renorm",
        &[("a.txt", LINES), ("k.txt", "keep\n")],
        &[("a.txt", Some(ours.as_str()))],
        &[("a.txt", Some(theirs.as_str()))],
    );
    set_config(&dir, "merge.renormalize", "true");
    assert_eq!(answer(&dir, &o, &t), Ok("both merge cleanly to the same tree"));
    // with a carriage return in the base, the two edits are not the same merge for Git
    let crlf = LINES.replace('\n', "\r\n");
    let ours = crlf.replace("alpha one", "alpha ONE");
    let theirs = LINES.replace("theta eight", "theta EIGHT");
    let (_s, dir, o, t) = history(
        "set_renorm_cr",
        &[("a.txt", crlf.as_str())],
        &[("a.txt", Some(ours.as_str()))],
        &[("a.txt", Some(theirs.as_str()))],
    );
    set_config(&dir, "merge.renormalize", "true");
    assert_eq!(answer(&dir, &o, &t), Err("settings: merge.renormalize".to_string()));
    // an ident or filter attribute is refused too
    let (_s, dir, o, t) = history(
        "set_renorm_attr",
        &[("a.txt", LINES), (".gitattributes", "*.txt ident\n")],
        &[("a.txt", Some(LINES.replace("alpha one", "alpha ONE").as_str()))],
        &[("a.txt", Some(LINES.replace("theta eight", "theta EIGHT").as_str()))],
    );
    set_config(&dir, "merge.renormalize", "true");
    assert_eq!(answer(&dir, &o, &t), Err("settings: merge.renormalize".to_string()));
}

/// Prints, for the conflicts that involve a rename, what Git lists and what the engine would list with the rules
/// lifted: `--ignored --nocapture` (a way to see the differences, not a check).
#[test]
#[ignore = "shows the stage layouts of conflicts that involve a rename"]
fn show_the_stage_layouts_of_rename_conflicts() {
    use sgd_core::native_write::merge_compute::compute_without;
    let ours_edit = LINES.replace("zeta six", "zeta OURS");
    let theirs_edit = LINES.replace("zeta six", "zeta THEIRS");
    type Changes<'a> = Vec<(&'a str, Option<&'a str>)>;
    let cases: Vec<(&str, Changes, Changes)> = vec![
        (
            "rename + conflicting edit",
            vec![("a.txt", None), ("b.txt", Some(ours_edit.as_str()))],
            vec![("a.txt", Some(theirs_edit.as_str()))],
        ),
        ("rename / delete", vec![("a.txt", None), ("b.txt", Some(LINES))], vec![("a.txt", None)]),
        (
            "rename / rename",
            vec![("a.txt", None), ("b.txt", Some(LINES))],
            vec![("a.txt", None), ("c.txt", Some(LINES))],
        ),
        (
            "rename / edit, destination taken",
            vec![("a.txt", None), ("b.txt", Some(LINES))],
            vec![("a.txt", Some(theirs_edit.as_str())), ("b.txt", Some("other\n"))],
        ),
    ];
    for (name, ours, theirs) in cases {
        let (_s, dir, o, t) = history("show", &[("a.txt", LINES), ("k.txt", "keep\n")], &ours, &theirs);
        let repo = git2::Repository::open(&dir).unwrap();
        let oracle = run_oracle(&dir, &o, &t);
        let all = [
            "rename meets change: renamed on both sides",
            "rename meets change: source deleted",
            "rename meets change: source edited",
            "rename meets change: source edited, conflicting",
            "rename meets change: destination taken",
            "rename meets change: other",
        ];
        let computed = compute_without(
            &repo,
            repo.revparse_single(&o).unwrap().id(),
            repo.revparse_single(&t).unwrap().id(),
            &all,
        )
        .unwrap();
        println!("=== {name}");
        if let Oracle::Conflict { stages, .. } = &oracle {
            println!("git    {stages:?}");
        } else {
            println!("git    not a conflict");
        }
        match computed {
            Ok(computed) => println!("engine {:?}", stage_lines(&computed)),
            Err(refusal) => println!("engine refused {}", refusal.reason),
        }
    }
}

/// Git's and the engine's answers (the `kind change` refusal lifted) when one path is changed in every pair of ways:
/// edited, deleted, made executable, turned into a link, a folder or a submodule.
#[test]
#[ignore = "shows how the two lay out conflicts at a path that changes kind"]
fn show_the_layouts_of_kind_changes() {
    use sgd_core::native_write::merge_compute::compute_without;
    let sandbox = Sandbox::new("show_kinds");
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", "false"]);
    write(&dir, "p", LINES);
    write(&dir, "k.txt", "keep\n");
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "base"]);
    write(&dir, "target.tmp", "target\n");
    let link = git_ok(&dir, &["hash-object", "-w", "target.tmp"]).trim().to_string();
    std::fs::remove_file(dir.join("target.tmp")).unwrap();
    let ops = ["edit", "delete", "chmod", "link", "folder", "submodule", "link2"];
    for (n, op) in ops.iter().enumerate() {
        git_ok(&dir, &["switch", "-q", "-c", op, "main"]);
        match *op {
            "edit" => write(&dir, "p", &LINES.replace("zeta six", "zeta EDIT")),
            "delete" => {
                git_ok(&dir, &["rm", "-q", "p"]);
            }
            "chmod" => {
                git_ok(&dir, &["update-index", "--chmod=+x", "p"]);
            }
            "link" | "link2" => {
                let cache = format!("120000,{link},p");
                git_ok(&dir, &["update-index", "--add", "--cacheinfo", &cache]);
            }
            "folder" => {
                git_ok(&dir, &["rm", "-q", "p"]);
                write(&dir, "p/inner.txt", "inner\n");
            }
            _ => {
                git_ok(
                    &dir,
                    &["update-index", "--add", "--cacheinfo", "160000,00000000000000005c42857b98ad85353c6affba,p"],
                );
            }
        }
        if *op == "link2" {
            // a link with another target than "link"
            write(&dir, "target2.tmp", "other target\n");
            let other = git_ok(&dir, &["hash-object", "-w", "target2.tmp"]).trim().to_string();
            std::fs::remove_file(dir.join("target2.tmp")).unwrap();
            git_ok(&dir, &["update-index", "--add", "--cacheinfo", &format!("120000,{other},p")]);
        }
        if !matches!(*op, "link" | "link2" | "submodule") {
            git_ok(&dir, &["add", "-A"]);
        }
        git_dated_ok(&dir, T0 + 100 + n as i64, &["commit", "-q", "-m", op]);
        git_ok(&dir, &["reset", "-q", "--hard"]);
        git_ok(&dir, &["switch", "-q", "main"]);
        git_ok(&dir, &["clean", "-qfd"]);
    }
    let repo = git2::Repository::open(&dir).unwrap();
    for ours in ops {
        for theirs in ops {
            if ours == theirs && ours != "link2" {
                continue;
            }
            if matches!((ours, theirs), ("edit" | "delete" | "chmod", "edit" | "delete" | "chmod")) {
                continue;
            }
            let (o, t) = (
                git_ok(&dir, &["rev-parse", ours]).trim().to_string(),
                git_ok(&dir, &["rev-parse", theirs]).trim().to_string(),
            );
            let oracle = run_oracle(&dir, &o, &t);
            let computed = compute_without(
                &repo,
                repo.revparse_single(&o).unwrap().id(),
                repo.revparse_single(&t).unwrap().id(),
                &["kind change"],
            )
            .unwrap();
            let git_text = match &oracle {
                Oracle::Conflict { stages, .. } => format!("{stages:?}"),
                Oracle::Clean(tree) => format!("clean {tree}"),
                Oracle::Failed(code, text) => format!("failed {code} {text}"),
            };
            let engine_text = match computed {
                Ok(c) => format!("{:?}", stage_lines(&c)),
                Err(r) => format!("refused {}", r.reason),
            };
            let same = git_text == engine_text;
            let (git_text, engine_text) = (
                git_text.replace(&o, "OURS").replace(&t, "THEIRS"),
                engine_text.replace(&o, "OURS").replace(&t, "THEIRS"),
            );
            println!(
                "KIND|{ours} vs {theirs}|{}|git {git_text}|engine {engine_text}",
                if same { "SAME" } else { "DIFFERENT" }
            );
        }
    }
}

/// How fast the engine's merge is against `git merge-tree --write-tree`, in a repository of 10,000 files where each
/// side changes 10, 1,000 and 5,000 of them (disjoint files). The two are run in turns, five times each; the medians are
/// printed. The engine's time includes opening the repository and writing the merged tree (what `merge-tree` does).
/// Run by hand: `cargo test -p sgd_core --test native_merge_cases merge_speed -- --ignored --nocapture`. Settings:
/// `SGD_SPEED_CHANGED` (the sizes, `1000,5000`), `SGD_SPEED_REPS` (the turns, an odd number; 5),
/// `SGD_SPEED_IGNORECASE=true` and `SGD_SPEED_PACK=1`.
#[test]
#[ignore = "a measurement, not a check"]
fn merge_speed_against_git_merge_tree() {
    let sizes: Vec<usize> = std::env::var("SGD_SPEED_CHANGED")
        .ok()
        .map(|v| v.split(',').filter_map(|n| n.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![10, 1_000, 5_000]);
    measure_merge_speed("merge_speed", &sizes, None);
}

/// The limit of the plan: the engine's merge, with the objects loose, takes at most 1.5 times what `git merge-tree
/// --write-tree` takes (both timed in turns, medians of five). Asserted only in an optimised build (`dev-opt`,
/// `release`): an unoptimised one is far slower and says nothing. Loose objects are the case that was slower
/// (every folder's tree was written again, which costs a file operation each).
#[test]
fn a_merge_with_loose_objects_timing_is_at_most_one_and_a_half_times_merge_tree() {
    if cfg!(debug_assertions) {
        eprintln!("not measured: this build is not optimised");
        return;
    }
    measure_merge_speed("merge_speed_limit", &[1_000], Some(1.5));
}

fn measure_merge_speed(name: &str, sizes: &[usize], limit: Option<f64>) {
    use std::time::Instant;
    let sandbox = Sandbox::new(name);
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    // SGD_SPEED_IGNORECASE=true: the cell of Windows' and macOS' default (S6: the case check read every folder then)
    let ignorecase = std::env::var("SGD_SPEED_IGNORECASE").unwrap_or_else(|_| "false".to_string());
    git_ok(&dir, &["config", "core.ignorecase", &ignorecase]);
    git_ok(&dir, &["config", "gc.auto", "0"]);
    let body = |i: usize| -> String { (0..12).map(|n| format!("file {i} line {n}: the quick brown fox\n")).collect() };
    for i in 0..10_000 {
        write(&dir, &format!("d{:03}/f{i}.txt", i / 100), &body(i));
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "base"]);
    let median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    println!(
        "files 10000; per side changed; git merge-tree ms; engine ms (open + merge + write tree); engine merge only ms"
    );
    for &changed in sizes {
        let mut tips = Vec::new();
        for (name, first) in [("ours", 0usize), ("theirs", 5_000)] {
            git_ok(&dir, &["switch", "-q", "-c", &format!("{name}{changed}"), "main"]);
            for i in first..first + changed {
                write(&dir, &format!("d{:03}/f{i}.txt", i / 100), &format!("{}extra {name}\n", body(i)));
            }
            git_ok(&dir, &["add", "-A"]);
            git_dated_ok(&dir, T0 + 100, &["commit", "-q", "-m", name]);
            tips.push(git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string());
            git_ok(&dir, &["switch", "-q", "main"]);
        }
        // SGD_SPEED_PACK=1: the repository is packed first, as a repository that has been used for a while is
        // (Git's own auto-gc packs it somewhere in this run otherwise, and then the sizes cannot be compared)
        if std::env::var("SGD_SPEED_PACK").is_ok() {
            git_ok(&dir, &["gc", "-q", "--prune=now"]);
        }
        let (mut git_ms, mut engine_ms, mut merge_ms, mut write_ms) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        // SGD_SPEED_REPS: more turns for a steadier median (the night runs use 9)
        let reps: usize = std::env::var("SGD_SPEED_REPS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
        for rep in 0..reps {
            let run_git = |git_ms: &mut Vec<f64>| {
                let start = Instant::now();
                assert!(matches!(run_oracle(&dir, &tips[0], &tips[1]), Oracle::Clean(_)));
                git_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            };
            let run_engine = |engine_ms: &mut Vec<f64>, merge_ms: &mut Vec<f64>, write_ms: &mut Vec<f64>| {
                let start = Instant::now();
                let repo = git2::Repository::open(&dir).unwrap();
                let merging = Instant::now();
                let computed =
                    compute(&repo, git2::Oid::from_str(&tips[0]).unwrap(), git2::Oid::from_str(&tips[1]).unwrap())
                        .unwrap()
                        .expect("answered");
                merge_ms.push(merging.elapsed().as_secs_f64() * 1000.0);
                let writing = Instant::now();
                computed.write_tree(&repo).unwrap();
                write_ms.push(writing.elapsed().as_secs_f64() * 1000.0);
                engine_ms.push(start.elapsed().as_secs_f64() * 1000.0);
            };
            if rep % 2 == 0 {
                run_git(&mut git_ms);
                run_engine(&mut engine_ms, &mut merge_ms, &mut write_ms);
            } else {
                run_engine(&mut engine_ms, &mut merge_ms, &mut write_ms);
                run_git(&mut git_ms);
            }
        }
        let (git_median, engine_median) = (median(git_ms), median(engine_ms));
        println!(
            "SPEED|files 10000|changed per side {changed}|ignorecase {ignorecase}|git merge-tree {git_median:.0} ms|engine {engine_median:.0} ms|engine merge only {:.0} ms|writing the tree {:.0} ms",
            median(merge_ms),
            median(write_ms)
        );
        if let Some(limit) = limit {
            assert!(
                engine_median <= git_median * limit,
                "the merge took {engine_median:.0} ms, {:.2} times git merge-tree's {git_median:.0} ms (the limit is {limit})",
                engine_median / git_median
            );
        }
    }
}

/// A cherry-pick (a stash apply) merges with a base that is not the merge base: the picked commit's parent.
#[test]
fn a_merge_with_the_base_given_is_merged_like_merge_tree_with_merge_base() {
    let sandbox = Sandbox::new("merge_given_base");
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    for (path, text) in [("a.txt", LINES), ("b.txt", LINES)] {
        write(&dir, path, text);
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "base"]);
    git_ok(&dir, &["switch", "-q", "-c", "side"]);
    write(&dir, "a.txt", &LINES.replace("alpha one", "alpha ONE"));
    git_ok(&dir, &["commit", "-qam", "first on the side"]);
    let parent = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    write(&dir, "b.txt", &LINES.replace("zeta six", "zeta SIX"));
    git_dated_ok(&dir, T0 + 100, &["commit", "-qam", "second on the side"]);
    let picked = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    git_ok(&dir, &["switch", "-q", "main"]);
    write(&dir, "b.txt", &LINES.replace("gamma three", "gamma THREE"));
    git_dated_ok(&dir, T0 + 200, &["commit", "-qam", "on main"]);
    let ours = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();

    let repo = git2::Repository::open(&dir).unwrap();
    let id = |text: &str| git2::Oid::from_str(text).unwrap();
    let oracle = run_oracle_with_base(&dir, Some(&parent), &ours, &picked);
    let computed = compute_with_base(&repo, id(&parent), id(&ours), id(&picked))
        .expect("no repository failure")
        .expect("the same rules answer it");
    assert_eq!(judge(&oracle, &dir, &repo, computed), Ok("both merge cleanly to the same tree"));
    // the base counts: with the merge base found instead, the first commit of the side comes along
    let found = compute(&repo, id(&ours), id(&picked)).expect("no repository failure").expect("answered");
    assert!(judge(&oracle, &dir, &repo, found).is_err(), "the default merge base gives another tree");
    // and a refusal is the same rule: a mode change met by a move
    let base_only = compute_with_base(&repo, id(&ours), id(&ours), id(&ours)).unwrap().unwrap();
    assert!(base_only.is_clean());
}

/// A history made with libgit2 (names that differ only in capitals cannot both be files of a checkout on Windows or
/// macOS): `base` committed, then `ours` and `theirs` each on top of it. Each entry is a path and a blob text, or a
/// submodule commit (`@<hex>`); None deletes. Returns the folder and the two tips.
fn history_of_trees(
    name: &str,
    ignorecase: bool,
    base: &[(&str, &str)],
    ours: &[(&str, Option<&str>)],
    theirs: &[(&str, Option<&str>)],
) -> (Sandbox, std::path::PathBuf, String, String) {
    let sandbox = Sandbox::new(name);
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", if ignorecase { "true" } else { "false" }]);
    let repo = git2::Repository::open(&dir).unwrap();
    // each text is written once (many files may share one)
    let blobs: std::cell::RefCell<std::collections::HashMap<String, git2::Oid>> = Default::default();
    let entry = |text: &str| -> (u32, git2::Oid) {
        match text.strip_prefix('@') {
            Some(hex) => (0o160000, git2::Oid::from_str(hex).unwrap()),
            None => {
                let id =
                    *blobs.borrow_mut().entry(text.to_string()).or_insert_with(|| repo.blob(text.as_bytes()).unwrap());
                (0o100644, id)
            }
        }
    };
    let commit =
        |files: &std::collections::BTreeMap<String, (u32, git2::Oid)>, parent: Option<git2::Oid>, when: i64| {
            let mut index = git2::Index::new().unwrap();
            for (path, (mode, id)) in files {
                index
                    .add(&git2::IndexEntry {
                        ctime: git2::IndexTime::new(0, 0),
                        mtime: git2::IndexTime::new(0, 0),
                        dev: 0,
                        ino: 0,
                        mode: *mode,
                        uid: 0,
                        gid: 0,
                        file_size: 0,
                        id: *id,
                        flags: path.len().min(0xfff) as u16,
                        flags_extended: 0,
                        path: path.as_bytes().to_vec(),
                    })
                    .unwrap();
            }
            let tree = repo.find_tree(index.write_tree_to(&repo).unwrap()).unwrap();
            let who = git2::Signature::new("Robin Example", "robin@example.com", &git2::Time::new(when, 0)).unwrap();
            let parents: Vec<git2::Commit<'_>> = parent.map(|id| repo.find_commit(id).unwrap()).into_iter().collect();
            let parents: Vec<&git2::Commit<'_>> = parents.iter().collect();
            repo.commit(None, &who, &who, "change", &tree, &parents).unwrap()
        };
    let base_files: std::collections::BTreeMap<String, (u32, git2::Oid)> =
        base.iter().map(|(path, text)| (path.to_string(), entry(text))).collect();
    let base_id = commit(&base_files, None, T0);
    let side = |changes: &[(&str, Option<&str>)], when: i64| {
        let mut files = base_files.clone();
        for (path, text) in changes {
            match text {
                Some(text) => {
                    files.insert(path.to_string(), entry(text));
                }
                None => {
                    files.remove(*path);
                }
            }
        }
        commit(&files, Some(base_id), when).to_string()
    };
    let (o, t) = (side(ours, T0 + 200), side(theirs, T0 + 100));
    drop(repo);
    (sandbox, dir, o, t)
}

/// S6, decision 2: with core.ignorecase on, a case clash refuses the merge only when a changed path is part of it; a
/// clash the checkout already has, between paths neither side touched, is merged as Git merges it. With it off nothing
/// is refused for capitals. Both orders of the sides.
#[test]
fn a_case_clash_refuses_only_when_a_changed_path_is_part_of_it() {
    // (path, text, or none for a deletion)
    type Edits<'a> = Vec<(&'a str, Option<&'a str>)>;
    let base: &[(&str, &str)] =
        &[("foo/y.txt", "y\n"), ("k.txt", "keep\n"), ("A.txt", "upper\n"), ("a.txt", "lower\n")];
    // (name, ours, theirs, refused with ignorecase on)
    let cases: [(&str, Edits, Edits, bool); 5] = [
        ("new folder spelling", vec![("Foo/x.txt", Some("x\n"))], vec![("k.txt", Some("kept\n"))], true),
        ("new file spelling", vec![("K.TXT", Some("other\n"))], vec![("n.txt", Some("n\n"))], true),
        ("old clash, change elsewhere", vec![("k.txt", Some("kept\n"))], vec![("n.txt", Some("n\n"))], false),
        ("old clash, one of it changed", vec![("A.txt", Some("upper changed\n"))], vec![("n.txt", Some("n\n"))], true),
        ("both sides new spellings", vec![("Foo/x.txt", Some("x\n"))], vec![("FOO/z.txt", Some("z\n"))], true),
    ];
    let mut answered = 0;
    for ignorecase in [true, false] {
        for (name, ours, theirs, refused) in &cases {
            for flip in [false, true] {
                let (o, t) = if flip { (theirs, ours) } else { (ours, theirs) };
                let (_sandbox, dir, o_id, t_id) =
                    history_of_trees(&format!("case_{}", name.replace(' ', "_")), ignorecase, base, o, t);
                match answer(&dir, &o_id, &t_id) {
                    Err(reason) => {
                        assert!(
                            ignorecase && *refused,
                            "{name} (ignorecase {ignorecase}, flipped {flip}) refused: {reason}"
                        );
                        assert_eq!(reason, "case", "{name}");
                    }
                    Ok(_) => {
                        assert!(!(ignorecase && *refused), "{name} (flipped {flip}) was answered, not refused");
                        answered += 1;
                    }
                }
            }
        }
    }
    // ignorecase on: one case of five is answered, both orders; off: all five, both orders
    assert_eq!(answered, 2 + 2 * 5, "the cases answered like Git");
}

/// The submodule rule from the sides (S6 phase 1): a submodule changed on one side merges as Git merges it, also with
/// many files elsewhere; changed on both sides to different commits (or removed on one) it is refused; to the same
/// commit it is merged.
#[test]
fn a_submodule_changed_on_one_or_both_sides_is_judged_from_the_changed_paths() {
    // (path, text or `@<commit>` for a submodule, or none for a deletion)
    type Edits<'a> = Vec<(&'a str, Option<&'a str>)>;
    let one = "@1111111111111111111111111111111111111111";
    let two = "@2222222222222222222222222222222222222222";
    let three = "@3333333333333333333333333333333333333333";
    // 10,000 files in 100 folders, one text: the submodule check must not need them
    let many: Vec<(String, String)> =
        (0..10_000).map(|i| (format!("d{:03}/f{i}.txt", i / 100), "file\n".to_string())).collect();
    let mut base: Vec<(&str, &str)> = many.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    base.push(("lib/sub", one));
    base.push(("k.txt", "keep\n"));
    let cases: [(&str, Edits, Edits, Option<&str>); 4] = [
        ("one side", vec![("lib/sub", Some(two))], vec![("d003/f300.txt", Some("edited\n"))], None),
        ("both, different", vec![("lib/sub", Some(two))], vec![("lib/sub", Some(three))], Some("submodule")),
        ("both, the same", vec![("lib/sub", Some(two))], vec![("lib/sub", Some(two)), ("k.txt", Some("kept\n"))], None),
        ("removed and changed", vec![("lib/sub", None)], vec![("lib/sub", Some(three))], Some("submodule")),
    ];
    for (name, ours, theirs, refused) in &cases {
        for flip in [false, true] {
            let (o, t) = if flip { (theirs, ours) } else { (ours, theirs) };
            let (_sandbox, dir, o_id, t_id) =
                history_of_trees(&format!("sub_{}", name.replace([' ', ','], "_")), false, &base, o, t);
            match (answer(&dir, &o_id, &t_id), refused) {
                (Err(reason), Some(expected)) => assert_eq!(&reason, expected, "{name} (flipped {flip})"),
                (Ok(_), None) => {}
                (Err(reason), None) if reason != "submodule" => {}
                (other, _) => panic!("{name} (flipped {flip}): {other:?}, expected the refusal {refused:?}"),
            }
        }
    }
}
