//! Hand-made merges compared with `git merge-tree --write-tree` (the oracle): the cases that the generated comparison
//! (`native_merge_generated.rs`) found a rule of `merge_compute` can be narrowed for, each as a small history of its own.
//! A case passes when the engine answers and its answer is Git's (clean: the same tree; conflicted: the same stages), or
//! when it refuses a case that is documented here as refused.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::merge_compute::{Computed, Route, compute, compute_by, compute_with_base};
use std::collections::BTreeSet;
use std::path::Path;
use support::*;

enum Oracle {
    Clean(String),
    Conflict {
        tree: String,
        stages: Vec<(u16, String, String, String)>,
        /// The names Git was given for the two sides.
        sides: [String; 2],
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
            Oracle::Conflict { tree, stages, sides: [ours.to_string(), theirs.to_string()] }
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
        Oracle::Conflict { tree, stages, sides } => {
            let engine_stages = stage_lines(repo, &computed, sides);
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
                .files(repo)
                .unwrap()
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

/// The conflict stages. `sides` are the names Git was given for the two sides: they are at the markers in a moved file that
/// met another.
fn stage_lines(
    repo: &git2::Repository,
    computed: &Computed,
    sides: &[String; 2],
) -> Vec<(u16, String, String, String)> {
    let mut lines: Vec<(u16, String, String, String)> = computed
        .laid_out(repo, &sides[0], &sides[1])
        .unwrap()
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
            // (the file too, or it differs from the commit where files have modes)
            common::make_executable(&dir.join(path)).unwrap();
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

/// A file moved on both sides: to one place, or each to a place of its own, where an edit goes to both names. To one place
/// with an edit is still refused.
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
        ("own places, one edit", to("b.txt", LINES), to("c.txt", edited), Ok("both report the same conflicts")),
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

/// Both sides made the same mode change to a binary file, with the content left alone or changed alike: nothing is left to
/// merge. With another content or another mode on one side it is refused, as Git and libgit2 part there.
#[test]
fn a_binary_file_both_sides_made_executable_alike_merges_like_git() {
    let (old, new, other) = ("\0\u{1}\u{2}binary\0", "\0\u{1}\u{2}binary 2\0", "\0\u{1}\u{2}binary 3\0");
    let base = [("a.bin", old), ("k.txt", "keep\n")];
    let clean = Ok("both merge cleanly to the same tree");
    let refused = Err("mode change");
    for (name, ours, theirs, their_mode, expected) in [
        ("untouched", old, old, true, clean),
        ("changed alike", new, new, true, clean),
        ("changed on one side", new, old, true, refused),
        ("changed on both", new, other, true, refused),
        ("one mode", new, new, false, refused),
        ("one mode, one edit", old, new, false, refused),
    ] {
        for flip in [false, true] {
            // (a content that is the base's is no change)
            let text = |text: &'static str| if text == old { vec![] } else { vec![("a.bin", Some(text))] };
            let their_exec: &[&str] = if their_mode { &["a.bin"] } else { &[] };
            let ((o, oe), (t, te)) = match flip {
                false => ((text(ours), &["a.bin"][..]), (text(theirs), their_exec)),
                true => ((text(theirs), their_exec), (text(ours), &["a.bin"][..])),
            };
            let (_s, dir, o_id, t_id) = history_modes("binary_modes", &base, &o, &t, oe, te);
            assert_eq!(answer(&dir, &o_id, &t_id), expected.map_err(str::to_string), "{name} (flipped {flip})");
        }
    }
}

/// A mode change that meets a move: Git carries the mode to the new name, libgit2 does not, so these are refused, but for a
/// file that each side moved to a place of its own, where both names get the mode (the generator's rounds 389 and 486 of seed 8423).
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
            if name == "own places" {
                assert_eq!(got, Ok("both report the same conflicts"), "{name} (flipped {flip})");
            } else {
                assert!(got.is_err(), "{name} (flipped {flip}) was answered: {got:?}");
            }
        }
    }
}

/// A merge attribute only matters for a file that both sides changed, and only the rule for that file: a rule for others in
/// the same `.gitattributes` refuses nothing. (`native_merge_attributes.rs` has the rules that are followed.)
#[test]
fn a_merge_attribute_for_other_files_refuses_nothing() {
    let edited = LINES.replace("zeta six", "zeta SIX");
    let other = LINES.replace("alpha one", "alpha ONE");
    let base = [("a.txt", LINES), ("b.txt", "bee\n"), (".gitattributes", "*.dat merge=union\n")];
    // different files edited on the two sides: no content merge happens
    let (_s, dir, o, t) =
        history("attr_apart", &base, &[("a.txt", Some(edited.as_str()))], &[("b.txt", Some("bee 2\n"))]);
    assert_eq!(answer(&dir, &o, &t), Ok("both merge cleanly to the same tree"));
    // the same file edited on both sides, a rule for other files
    let (_s, dir, o, t) =
        history("attr_same", &base, &[("a.txt", Some(edited.as_str()))], &[("a.txt", Some(other.as_str()))]);
    assert_eq!(answer(&dir, &o, &t), Ok("both merge cleanly to the same tree"));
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
            Ok(computed) => println!("engine {:?}", stage_lines(&repo, &computed, &[o.clone(), t.clone()])),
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
                Ok(c) => format!("{:?}", stage_lines(&repo, &c, &[o.clone(), t.clone()])),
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
/// `SGD_SPEED_IGNORECASE=true` and `SGD_SPEED_PACK=1`. `SIMPLE_GIT_DESKTOP_MERGE_ROUTE=whole` measures libgit2's merge of
/// the whole trees in the same build; the line printed names the route that was taken.
#[test]
#[ignore = "a measurement, not a check"]
fn merge_speed_against_git_merge_tree() {
    let sizes: Vec<usize> = std::env::var("SGD_SPEED_CHANGED")
        .ok()
        .map(|v| v.split(',').filter_map(|n| n.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![10, 1_000, 5_000]);
    // SGD_SPEED_IGNORECASE=true: the cell of Windows' and macOS' default (S6: the case check read every folder then)
    let ignorecase = std::env::var("SGD_SPEED_IGNORECASE").unwrap_or_else(|_| "false".to_string());
    measure_merge_speed("merge_speed", &sizes, None, &ignorecase);
}

/// The limit of the plan: the engine's merge, with the objects loose, takes at most 1.5 times what `git merge-tree
/// --write-tree` takes (both timed in turns, medians of five). Asserted only in an optimised build (`dev-opt`,
/// `release`): an unoptimised one is far slower and says nothing. Loose objects are the case that was slower
/// (every folder's tree was written again, which costs a file operation each).
#[test]
#[cfg_attr(windows, ignore = "making its files takes eight minutes there")]
fn a_merge_with_loose_objects_timing_is_at_most_one_and_a_half_times_merge_tree() {
    if cfg!(debug_assertions) {
        eprintln!("not measured: this build is not optimised");
        return;
    }
    // core.ignorecase on is the default of Windows and macOS
    for ignorecase in ["false", "true"] {
        measure_merge_speed("merge_speed_limit", &[1_000], Some(1.5), ignorecase);
    }
}

fn measure_merge_speed(name: &str, sizes: &[usize], limit: Option<f64>, ignorecase: &str) {
    use std::time::Instant;
    let sandbox = Sandbox::new(name);
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", ignorecase]);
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
        let route = std::cell::Cell::new("");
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
                let computed = compute(&repo, common::oid(&tips[0]), common::oid(&tips[1])).unwrap().expect("answered");
                merge_ms.push(merging.elapsed().as_secs_f64() * 1000.0);
                let writing = Instant::now();
                computed.write_tree(&repo).unwrap();
                write_ms.push(writing.elapsed().as_secs_f64() * 1000.0);
                engine_ms.push(start.elapsed().as_secs_f64() * 1000.0);
                route.set(if computed.from_changes { "changed folders" } else { "whole trees" });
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
            "SPEED|files 10000|changed per side {changed}|ignorecase {ignorecase}|route {}|git merge-tree {git_median:.0} ms|engine {engine_median:.0} ms|engine merge only {:.0} ms|writing the tree {:.0} ms",
            route.get(),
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

/// A merge with 1,000 conflicts in 100 folders, the whole of it against `git merge` (the medians in ms). Each folder has its
/// own `.gitattributes`, so attributes that are read again for every file show.
fn measure_conflicts(ignorecase: &str, reps: usize) -> (f64, f64) {
    let sandbox = Sandbox::new("merge_conflicts_speed");
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", ignorecase]);
    git_ok(&dir, &["config", "gc.auto", "0"]);
    let body = |i: usize, five: &str| -> String {
        (0..12).map(|n| format!("file {i} line {n}: {}\n", if n == 5 { five } else { "the quick fox" })).collect()
    };
    let files = |five: &str| {
        for i in 0..1_000 {
            write(&dir, &format!("d{:03}/f{i}.txt", i / 10), &body(i, five));
        }
    };
    files("base");
    for folder in 0..100 {
        write(&dir, &format!("d{folder:03}/.gitattributes"), "*.dat -merge\n*.bin binary\n");
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "base"]);
    git_ok(&dir, &["branch", "-q", "side"]);
    for branch in ["side", "main"] {
        git_ok(&dir, &["switch", "-q", branch]);
        files(branch);
        git_ok(&dir, &["add", "-A"]);
        git_dated_ok(&dir, T0 + 100, &["commit", "-q", "-m", branch]);
    }
    let (main, side) = (head_id(&dir), git_ok(&dir, &["rev-parse", "side"]).trim().to_string());
    let mut times = [Vec::new(), Vec::new()];
    for turn in 0..2 * reps {
        let engine = (turn + turn / 2) % 2 == 1;
        git_ok(&dir, &["reset", "-q", "--hard", &main]);
        std::thread::sleep(std::time::Duration::from_millis(50));
        git_ok(&dir, &["update-index", "-q", "--refresh"]);
        let start = std::time::Instant::now();
        if engine {
            merge_or_pick(&dir, &main, &side, false).unwrap_err();
        } else {
            assert_eq!(git_dated_try(&dir, T0 + 5_000, &["merge", "-q", "--no-edit", "side"]).code, 1);
        }
        times[usize::from(engine)].push(start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(git_ok(&dir, &["diff", "--name-only", "--diff-filter=U"]).lines().count(), 1_000);
    }
    let [git, engine] = times.map(|mut v| {
        v.sort_by(f64::total_cmp);
        println!(
            "SPEED|1,000 conflicts|ignorecase {ignorecase}|least {:.1} most {:.1} of {reps}",
            v[0],
            v[v.len() - 1]
        );
        v[v.len() / 2]
    });
    println!(
        "SPEED|1,000 conflicts|ignorecase {ignorecase}|git merge {git:.1} ms|engine {engine:.1} ms|{:.2}",
        engine / git
    );
    (git, engine)
}

/// `SGD_SPEED_REPS`: the turns.
#[test]
#[ignore = "a measurement, not a check"]
fn conflicts_speed_against_git_merge() {
    let reps: usize = std::env::var("SGD_SPEED_REPS").ok().and_then(|v| v.parse().ok()).unwrap_or(15);
    for ignorecase in ["false", "true"] {
        measure_conflicts(ignorecase, reps);
    }
}

/// A path whose kind changes (file, link, submodule) while its id does not: the bytes of the file are the link's target,
/// and the submodule's commit has the blob's id. The other side changes the content. It is never "one side's content".
#[test]
fn a_change_of_kind_with_the_same_id_is_no_content_of_one_side() {
    let (_sandbox, dir) = {
        let sandbox = Sandbox::new("same_id_kinds");
        let dir = sandbox.path("r");
        std::fs::create_dir_all(&dir).unwrap();
        (sandbox, dir)
    };
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", "false"]);
    let repo = git2::Repository::open(&dir).unwrap();
    let (same, edited) = (repo.blob(b"target").unwrap(), repo.blob(b"other target").unwrap());
    let kinds = [0o100644, 0o100755, 0o120000, 0o160000];
    let (mut answered, mut refused) = (0, 0);
    for base in kinds {
        for changed in kinds {
            for other in kinds {
                for flip in [false, true] {
                    // one side has the base's id in another kind, the other side has another content
                    let side = |mode: u32, id| {
                        [("k.txt".to_string(), (0o100644, edited)), ("p".to_string(), (mode, id))].into()
                    };
                    let base_id = commit(&repo, &side(base, same), None, 0);
                    let one = commit(&repo, &side(changed, same), Some(base_id), 100);
                    let two = commit(&repo, &side(other, edited), Some(base_id), 200);
                    let (o, t) = if flip { (two, one) } else { (one, two) };
                    let case = format!("{base:o}, {changed:o} with the same id, {other:o} edited, flipped {flip}");
                    for route in [Route::Changed, Route::Whole] {
                        match compute_by(&repo, None, o, t, route).unwrap() {
                            Err(_) => refused += 1,
                            Ok(computed) => {
                                answered += 1;
                                let oracle = run_oracle(&dir, &o.to_string(), &t.to_string());
                                if let Err(difference) = judge(&oracle, &dir, &repo, computed) {
                                    panic!("{case}, {route:?}: {difference}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    println!("EVIDENCE|same id, another kind|{answered} answered as Git, {refused} refused by name");
    assert!(answered >= 32, "at least the changes of mode are merged: {answered}");
}

/// The whole merge (the computation, the guard, the checkout, the index and the commit) against `git merge`, in turns, with
/// `core.ignorecase` off and on: 10,000 files, loose objects; 1,000 files changed on each side and no conflict, then 20 on
/// each side and 0, 1, 10 and 50 conflicts. `SGD_SPEED_REPS`: the turns; `SGD_SPEED_PACK=1`: with the objects packed;
/// `SGD_SPEED_REST=1`: in a checkout at rest, whose index is a second newer than its files (else the files that the last turn
/// changed are racily clean in both).
#[test]
#[ignore = "a measurement, not a check"]
fn whole_merge_speed_against_git_merge() {
    let reps: usize = std::env::var("SGD_SPEED_REPS").ok().and_then(|v| v.parse().ok()).unwrap_or(31);
    for (changed, conflicts) in [(1_000, 0), (20, 0), (20, 1), (20, 10), (20, 50)] {
        for ignorecase in ["false", "true"] {
            measure_whole_merge(ignorecase, changed, conflicts, reps);
        }
    }
}

fn measure_whole_merge(ignorecase: &str, changed: usize, conflicts: usize, reps: usize) {
    let sandbox = Sandbox::new("whole_merge_speed");
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", ignorecase]);
    git_ok(&dir, &["config", "gc.auto", "0"]);
    let body = |i: usize| (0..12).map(|n| format!("file {i} line {n}: the quick brown fox\n")).collect::<String>();
    let put = |i: usize, text: &str| write(&dir, &format!("d{:03}/f{i}.txt", i / 100), text);
    for i in 0..10_000 {
        put(i, &body(i));
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "base"]);
    git_ok(&dir, &["branch", "-q", "side"]);
    for (branch, first) in [("side", 5_000), ("main", 0)] {
        git_ok(&dir, &["switch", "-q", branch]);
        for i in (first..first + changed).chain((0..conflicts).map(|n| 9_000 + n * 20)) {
            put(i, &format!("{}extra {branch}\n", body(i)));
        }
        git_ok(&dir, &["add", "-A"]);
        git_dated_ok(&dir, T0 + 100, &["commit", "-q", "-m", branch]);
    }
    let (main, side) = (head_id(&dir), git_ok(&dir, &["rev-parse", "side"]).trim().to_string());
    let packed = std::env::var("SGD_SPEED_PACK").is_ok();
    if packed {
        git_ok(&dir, &["gc", "-q", "--prune=now"]);
    }
    let rest = std::env::var("SGD_SPEED_REST").is_ok();
    let mut times = [Vec::new(), Vec::new()];
    for turn in 0..2 * reps {
        let engine = (turn + turn / 2) % 2 == 1;
        git_ok(&dir, &["reset", "-q", "--hard", &main]);
        // (the index is older than the next change: no entry is racily clean in either)
        std::thread::sleep(std::time::Duration::from_millis(if rest { 1100 } else { 50 }));
        git_ok(&dir, &["update-index", "-q", "--refresh"]);
        if rest {
            git_ok(&dir, &["update-index", "--force-write-index"]);
        }
        let start = std::time::Instant::now();
        let clean = if engine {
            merge_or_pick(&dir, &main, &side, false).is_ok()
        } else {
            git_dated_try(&dir, T0 + 5_000, &["merge", "-q", "--no-edit", "side"]).ok()
        };
        times[usize::from(engine)].push(start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(clean, conflicts == 0);
        assert_eq!(git_ok(&dir, &["diff", "--name-only", "--diff-filter=U"]).lines().count(), conflicts);
    }
    let [git, engine] = times.map(|mut v| {
        v.sort_by(f64::total_cmp);
        (v[v.len() / 2], v[v.len() / 4], v[0])
    });
    let ratio = engine.0 / git.0;
    println!(
        "SPEED|changed {changed}, conflicts {conflicts}, ignorecase {ignorecase}, packed {packed}, at rest {rest}|git merge {git:.1?} ms"
    );
    println!("SPEED|  engine {engine:.1?} ms (median, quarter, least of {reps})|{ratio:.2} times");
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
    git_dated_ok(&dir, T0 + 50, &["commit", "-qam", "first on the side"]);
    let parent = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    write(&dir, "b.txt", &LINES.replace("zeta six", "zeta SIX"));
    git_dated_ok(&dir, T0 + 100, &["commit", "-qam", "second on the side"]);
    let picked = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    git_ok(&dir, &["switch", "-q", "main"]);
    write(&dir, "b.txt", &LINES.replace("gamma three", "gamma THREE"));
    git_dated_ok(&dir, T0 + 200, &["commit", "-qam", "on main"]);
    let ours = git_ok(&dir, &["rev-parse", "HEAD"]).trim().to_string();

    let repo = git2::Repository::open(&dir).unwrap();
    let id = |text: &str| common::oid(text);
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
            Some(hex) => (0o160000, common::oid(hex)),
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

/// With core.ignorecase on, a name that differs only in capitals from another one refuses a merge that would write it, or
/// something in a folder of that name; a clash HEAD has already is merged as Git merges it. With it off nothing is refused
/// for capitals. The merge as computed is Git's in every case: the refusal is the move's, before anything is changed.
///
/// On a disk that ignores capitals `false` is a wrong setting: the new name is there already, as another file or folder, and
/// the move is refused for that, with nothing changed. What Git does with that setting there is not checked here.
#[test]
fn a_case_clash_refuses_only_when_the_merge_would_write_a_path_of_it() {
    // (path, text, or none for a deletion)
    type Edits<'a> = Vec<(&'a str, Option<&'a str>)>;
    let plain: &[(&str, &str)] = &[("foo/y.txt", "y\n"), ("k.txt", "keep\n"), ("p/q/a.txt", "a\n")];
    let clashing: &[(&str, &str)] = &[("k.txt", "keep\n"), ("A.txt", "upper\n"), ("a.txt", "lower\n")];
    // (name, base, ours, theirs, refused when `theirs` is merged into `ours`, and the other way round)
    #[allow(clippy::type_complexity)]
    let cases: [(&str, &[(&str, &str)], Edits, Edits, [bool; 2]); 7] = [
        ("new folder", plain, vec![("k.txt", Some("kept\n"))], vec![("Foo/x.txt", Some("x\n"))], [true, false]),
        ("new file", plain, vec![("n.txt", Some("n\n"))], vec![("K.TXT", Some("other\n"))], [true, false]),
        // in a folder only one side changed, which the merge does not read
        ("deep", plain, vec![("n.txt", Some("n\n"))], vec![("p/q/A.txt", Some("other\n"))], [true, false]),
        ("both new", plain, vec![("Foo/x.txt", Some("x\n"))], vec![("FOO/z.txt", Some("z\n"))], [true, true]),
        ("old, elsewhere", clashing, vec![("k.txt", Some("kept\n"))], vec![("n.txt", Some("n\n"))], [false, false]),
        ("old, one of it", clashing, vec![("n.txt", Some("n\n"))], vec![("A.txt", Some("changed\n"))], [true, false]),
        ("old, one goes", clashing, vec![("n.txt", Some("n\n"))], vec![("A.txt", None)], [false, false]),
    ];
    let disk_ignores_capitals = {
        let sandbox = Sandbox::new("case_probe");
        write(&sandbox.root, "Probe", "x");
        sandbox.path("pROBE").exists()
    };
    for ignorecase in [true, false] {
        for (name, base, ours, theirs, refused) in &cases {
            for flip in [false, true] {
                for pick in [false, true] {
                    let case = format!("{name}, ignorecase {ignorecase}, flipped {flip}, pick {pick}");
                    let (o, t) = if flip { (theirs, ours) } else { (ours, theirs) };
                    let (_sandbox, dir, o_id, t_id) = history_of_trees("case_clash", ignorecase, base, o, t);
                    assert_eq!(answer(&dir, &o_id, &t_id), Ok("both merge cleanly to the same tree"), "{case}");
                    // a checkout that has both names needs a disk that tells them apart
                    if disk_ignores_capitals && (*base == clashing || flip || *name == "both new") {
                        continue;
                    }
                    let Oracle::Clean(tree) = run_oracle(&dir, &o_id, &t_id) else { panic!("{case}: Git merges it") };
                    git_ok(&dir, &["checkout", "-q", "-f", "-B", "main", &o_id]);
                    git_ok(&dir, &["branch", "-q", "side", &t_id]);
                    let before = (snapshot(&dir), git_folder_files(&dir));
                    let clash = refused[usize::from(flip)];
                    let reason = if ignorecase { "only in capitals" } else { "spelled differently from the name" };
                    match (merge_or_pick(&dir, &o_id, &t_id, pick), clash && (ignorecase || disk_ignores_capitals)) {
                        (Err(error), true) => {
                            assert!(sgd_core::unsupported(&error).is_some(), "{case}: {error:#}");
                            let said = format!("{error:#}");
                            assert_eq!(support::merges::plain_words(&said), Ok(()), "{case}");
                            assert!(said.contains(reason), "{case}: {said}");
                            assert_eq!(before.1, git_folder_files(&dir), "{case}: a state file changed");
                            assert_eq!(before.0, snapshot(&dir), "{case}");
                        }
                        (Ok(()), false) => {
                            assert_eq!(git_ok(&dir, &["rev-parse", "HEAD^{tree}"]).trim(), tree, "{case}");
                            assert_eq!(git_ok(&dir, &["status", "--porcelain"]), "", "{case}");
                        }
                        (result, _) => panic!("{case}: {result:?}"),
                    }
                }
            }
        }
    }
}

/// A stash that brings such a name is refused the same way.
#[cfg(target_os = "linux")]
#[test]
fn a_stash_with_a_case_clash_is_not_applied() {
    for (ignorecase, stashed) in [(true, "Foo/x.txt"), (true, "K.TXT"), (true, "n.txt"), (false, "Foo/x.txt")] {
        let base = [("foo/y.txt", "y\n"), ("k.txt", "keep\n")];
        let (_sandbox, dir, o, _) = history_of_trees("case_stash", false, &base, &[("k.txt", Some("kept\n"))], &[]);
        git_ok(&dir, &["checkout", "-q", "-f", "-B", "main", &format!("{o}~1")]);
        write(&dir, stashed, "stashed\n");
        git_ok(&dir, &["add", "-A"]);
        git_dated_ok(&dir, T0 + 300, &["stash", "push", "-q"]);
        git_ok(&dir, &["reset", "-q", "--hard", &o]);
        git_ok(&dir, &["config", "core.ignorecase", if ignorecase { "true" } else { "false" }]);
        let before = snapshot(&dir);
        let (git, at) = (native_dated(T0 + 5_000), location(&dir));
        let stash = git.stashes(&at).unwrap().remove(0);
        let result = git.apply_stash(&at, &stash, false, &sgd_core::Cancel::new());
        if ignorecase && stashed != "n.txt" {
            let error = result.expect_err(stashed);
            assert!(sgd_core::unsupported(&error).is_some(), "{stashed}: {error:#}");
            assert!(format!("{error:#}").contains("only in capitals"), "{stashed}: {error:#}");
            assert_eq!(before, snapshot(&dir), "{stashed}");
        } else {
            result.unwrap_or_else(|error| panic!("{stashed}, ignorecase {ignorecase}: {error:#}"));
            assert_eq!(read(&dir, stashed), "stashed\n");
        }
    }
}

/// The files right in the Git folder with their bytes (HEAD, index, the state files).
fn git_folder_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(git_dir(dir))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .map(|entry| (entry.file_name().into_string().unwrap(), std::fs::read(entry.path()).unwrap()))
        .collect();
    files.sort();
    files
}

/// The engine's whole merge of `side`, or the cherry-pick of its commit, onto `main`.
fn merge_or_pick(dir: &Path, main: &str, side: &str, pick: bool) -> anyhow::Result<()> {
    let (git, place, cancel) = (native_dated(T0 + 5_000), location(dir), sgd_core::Cancel::new());
    if pick {
        git.cherry_pick(&place, &[side.to_string()], &Default::default(), None, &cancel).map(|_| ())
    } else {
        git.merge_branch(&place, "main", main, "side", None, &cancel)
    }
}

/// The files are written and then `AUTO_MERGE`, or the branch of a fast-forward, cannot be: the message says what was changed.
#[test]
fn a_merge_that_stops_after_its_files_says_that_they_were_written() {
    let base = [("a.txt", "a\n"), ("b.txt", "b\n")];
    for (case, ours, pick) in [
        ("merge", vec![("a.txt", Some("ours\n"))], false),
        ("pick", vec![("a.txt", Some("ours\n"))], true),
        ("fast-forward", vec![], false),
    ] {
        let (_sandbox, dir, o, t) =
            history_of_trees("stops_after_files", false, &base, &ours, &[("b.txt", Some("theirs\n"))]);
        let forward = ours.is_empty();
        // (`history_of_trees` commits both sides on the base)
        let main = if forward { git_ok(&dir, &["rev-parse", &format!("{t}^")]).trim().to_string() } else { o };
        git_ok(&dir, &["checkout", "-q", "-f", "-B", "main", &main]);
        git_ok(&dir, &["branch", "-q", "side", &t]);
        // a folder that is not empty stands where the file belongs
        let blocked = git_dir(&dir).join(if forward { "logs/refs/heads/main" } else { "AUTO_MERGE" });
        if blocked.is_file() {
            std::fs::remove_file(&blocked).unwrap();
        }
        write(&blocked, "in/the/way", "x");
        let error = merge_or_pick(&dir, &main, &t, pick).expect_err(case);
        let said = format!("{error:#}");
        assert_eq!(read(&dir, "b.txt"), "theirs\n", "{case}: {said}");
        assert_eq!(git_ok(&dir, &["rev-parse", "main"]).trim(), main, "{case}: {said}");
        assert!(sgd_core::native_write::partial_write(&error).is_some(), "{case}: {said}");
        let words = if forward { "the files and the index are already" } else { "The files were written" };
        assert!(said.contains(words), "{case}: {said}");
    }
}

/// The loose object of `id` in the repository at `dir`.
fn loose(dir: &Path, id: &str) -> std::path::PathBuf {
    git_dir(dir).join("objects").join(&id[..2]).join(&id[2..])
}

/// A folder only one side changed is taken by its id, as Git takes it: its trees are not read. They are taken away here,
/// and the merge is Git's all the same; a folder both sides changed is read, and without its tree there is no merge.
#[test]
fn a_folder_only_one_side_changed_is_not_read() {
    let base: Vec<(String, String)> = ["mine", "theirs", "both", "still"]
        .iter()
        .flat_map(|folder| {
            ["a.txt", "deep/b.txt"].map(|name| (format!("{folder}/{name}"), format!("{folder} {name}\n")))
        })
        .collect();
    let base: Vec<(&str, &str)> = base.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    // an edit, a deletion with an addition (a move, to Git), and one file each in the folder both changed
    let ours = [
        ("mine/a.txt", Some("ours\n")),
        ("mine/deep/b.txt", None),
        ("mine/deep/moved.txt", Some("mine deep/b.txt\n")),
        ("both/a.txt", Some("ours\n")),
    ];
    let theirs =
        [("theirs/deep/b.txt", Some("theirs\n")), ("theirs/new.txt", Some("n\n")), ("both/deep/b.txt", Some("t\n"))];
    let (_sandbox, dir, o, t) = history_of_trees("one_sided_unread", false, &base, &ours, &theirs);
    let Oracle::Clean(expected) = run_oracle(&dir, &o, &t) else { panic!("Git merges it") };
    let merged = || -> Result<String, String> {
        let repo = git2::Repository::open(&dir).unwrap();
        let id = |text: &str| common::oid(text);
        match compute(&repo, id(&o), id(&t)) {
            Ok(Ok(computed)) => Ok(computed.write_tree(&repo).unwrap().to_string()),
            Ok(Err(refusal)) => Err(refusal.to_string()),
            Err(error) => Err(format!("{error:#}")),
        }
    };
    let base_id = git_ok(&dir, &["merge-base", &o, &t]).trim().to_string();
    let mut trees: BTreeSet<String> = BTreeSet::new();
    for commit in [&o, &t, &base_id] {
        for folder in ["mine", "mine/deep", "theirs", "theirs/deep", "still", "still/deep"] {
            trees.insert(git_ok(&dir, &["rev-parse", &format!("{commit}:{folder}")]).trim().to_string());
        }
    }
    assert_eq!(trees.len(), 6 + 4, "two versions of the four changed folders, one of the others");
    let kept = git_ok(&dir, &["rev-parse", &format!("{o}:both")]).trim().to_string();
    for tree in &trees {
        std::fs::remove_file(loose(&dir, tree)).unwrap();
    }
    assert_eq!(merged(), Ok(expected), "merged without those folders");
    std::fs::remove_file(loose(&dir, &kept)).unwrap();
    assert!(merged().is_err(), "the folder both sides changed is needed");
}

/// A folder of the other side whose tree is missing or damaged: the merge does not read it, so the move to the result
/// has to stop, before it changes a file, the index, a reference or a state file.
#[test]
fn a_folder_that_cannot_be_read_stops_the_merge_and_the_pick_with_nothing_changed() {
    let base = [("mine/a.txt", "a\n"), ("theirs/a.txt", "a\n"), ("theirs/deep/b.txt", "b\n"), ("k.txt", "k\n")];
    let ours = [("mine/a.txt", Some("ours\n")), ("mine/new.txt", Some("n\n"))];
    let theirs = [("theirs/deep/b.txt", Some("theirs\n")), ("k.txt", Some("kept\n"))];
    for ignorecase in [false, true] {
        for damaged in [false, true] {
            for folder in ["theirs", "theirs/deep"] {
                for pick in [false, true] {
                    let case = format!("ignorecase {ignorecase}, damaged {damaged}, {folder}, pick {pick}");
                    let (_sandbox, dir, o, t) = history_of_trees("unread_folder", ignorecase, &base, &ours, &theirs);
                    git_ok(&dir, &["checkout", "-q", "-f", "-B", "main", &o]);
                    git_ok(&dir, &["branch", "-q", "side", &t]);
                    let before = (snapshot(&dir), git_folder_files(&dir));
                    let object = loose(&dir, git_ok(&dir, &["rev-parse", &format!("{t}:{folder}")]).trim());
                    let bytes = std::fs::read(&object).unwrap();
                    std::fs::remove_file(&object).unwrap();
                    if damaged {
                        std::fs::write(&object, &bytes[..bytes.len() / 2]).unwrap();
                    }
                    let result = merge_or_pick(&dir, &o, &t, pick);
                    let error = result.expect_err(&case);
                    if damaged {
                        std::fs::remove_file(&object).unwrap();
                    }
                    let said = format!("{error:#}");
                    assert!(said.to_lowercase().contains("nothing was changed"), "{case}: {said}");
                    // (the snapshot asks Git, so it needs the object again; the state files are looked at first)
                    let state = git_folder_files(&dir);
                    std::fs::write(&object, &bytes).unwrap();
                    let after = (snapshot(&dir), state);
                    assert_eq!(before, after, "{case}: {said}");
                }
            }
        }
    }
}

/// The same for a stash apply.
#[test]
fn a_folder_that_cannot_be_read_stops_a_stash_apply_with_nothing_changed() {
    let base = [("mine/a.txt", "a\n"), ("theirs/a.txt", "a\n"), ("theirs/deep/b.txt", "b\n")];
    for ignorecase in [false, true] {
        for damaged in [false, true] {
            for folder in ["theirs", "theirs/deep"] {
                let case = format!("ignorecase {ignorecase}, damaged {damaged}, {folder}");
                let ours = [("mine/a.txt", Some("ours\n"))];
                let (_sandbox, dir, o, _) = history_of_trees("unread_stash", ignorecase, &base, &ours, &[]);
                git_ok(&dir, &["checkout", "-q", "-f", "-B", "main", &format!("{o}~1")]);
                write(&dir, "theirs/deep/b.txt", "stashed\n");
                git_dated_ok(&dir, T0 + 300, &["stash", "push", "-q"]);
                git_ok(&dir, &["reset", "-q", "--hard", &o]);
                let before = (snapshot(&dir), git_folder_files(&dir));
                let (git, at) = (native_dated(T0 + 5_000), location(&dir));
                let stash = git.stashes(&at).unwrap().remove(0);
                let object = loose(&dir, git_ok(&dir, &["rev-parse", &format!("stash@{{0}}:{folder}")]).trim());
                let bytes = std::fs::read(&object).unwrap();
                std::fs::remove_file(&object).unwrap();
                if damaged {
                    std::fs::write(&object, &bytes[..bytes.len() / 2]).unwrap();
                }
                let error = git.apply_stash(&at, &stash, false, &sgd_core::Cancel::new()).expect_err(&case);
                let state = git_folder_files(&dir);
                let _ = std::fs::remove_file(&object);
                std::fs::write(&object, &bytes).unwrap();
                assert_eq!(before, (snapshot(&dir), state), "{case}: {error:#}");
            }
        }
    }
}

/// What only one side did in a folder of its own refuses no merge (Git does not look there): files that could each be the
/// rename of another, and more moves than the rename limit. Where the other side touched one of the files a move could
/// end at, the merge is refused as before.
#[test]
fn moves_inside_a_folder_only_one_side_changed_refuse_nothing() {
    let other = LINES.replace("zeta six", "zeta other");
    let base = [("p/s.txt", LINES), ("p/t.txt", other.as_str()), ("p/keep.txt", "keep\n"), ("k.txt", "k\n")];
    let similar = vec![("p/s.txt", None), ("p/one.txt", Some(LINES)), ("p/two.txt", Some(LINES))];
    let many = vec![
        ("p/s.txt", None),
        ("p/t.txt", None),
        ("p/one.txt", Some("quite another text\n")),
        ("p/two.txt", Some("and one more\n")),
    ];
    let elsewhere = vec![("k.txt", Some("kept\n"))];
    for (name, limit, ours, theirs, refused) in [
        ("similar files", None, similar.clone(), elsewhere.clone(), None),
        ("more moves than the limit", Some("1"), many, elsewhere, None),
        (
            "similar files, one end met",
            None,
            [similar, vec![("top.txt", Some(LINES))]].concat(),
            vec![("top.txt", Some("theirs\n"))],
            Some("similar files"),
        ),
    ] {
        for flip in [false, true] {
            let (o, t) = if flip { (&theirs, &ours) } else { (&ours, &theirs) };
            let (_sandbox, dir, o_id, t_id) = history_of_trees("one_sided_moves", false, &base, o, t);
            if let Some(limit) = limit {
                git_ok(&dir, &["config", "merge.renameLimit", limit]);
            }
            let said = answer(&dir, &o_id, &t_id);
            match refused {
                None => assert_eq!(said, Ok("both merge cleanly to the same tree"), "{name} (flipped {flip})"),
                Some(reason) => assert_eq!(said, Err(reason.to_string()), "{name} (flipped {flip})"),
            }
        }
    }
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

/// S6, phase 2 (twin C): the merge built from the changed folders (`Route::Changed`, the product's) against libgit2's
/// merge of the whole trees (`Route::Whole`, the route before S6), and both against `git merge-tree --write-tree`, on
/// random three-way histories: adds, deletes, mode changes, a file against a folder, links, submodules, names in other
/// capitals, and both sides changing one file, cleanly and in conflict. Half the histories give the merge base, half let
/// it be found; a third merge with `merge.renames=false`, where a file against a folder takes the new route too.
/// The files reported as merged by content are those Git says `Auto-merging` for.
/// `SGD_MERGE_CASES` sets the number of histories (300).
#[test]
fn the_merge_built_from_the_changed_folders_is_libgit2s_and_gits() {
    let cases: u64 = std::env::var("SGD_MERGE_CASES").ok().and_then(|text| text.parse().ok()).unwrap_or(300);
    let sandbox = Sandbox::new("merge_routes");
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", "false"]);
    let repo = git2::Repository::open(&dir).unwrap();
    let mut rng = Rng(0x0005_EED5_1234);
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    // the kinds of change in the histories the new route merged
    let mut kinds_taken: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    let mut both_differ = Vec::new();
    for case in 0..cases {
        let renames_off = case % 3 == 2;
        git_ok(&dir, &["config", "merge.renames", if renames_off { "false" } else { "true" }]);
        let base = random_files(&mut rng, &repo);
        // the files of eight lines, where edits of other lines merge cleanly
        let eight_lines = repo.blob(edited(9, 0).as_bytes()).unwrap();
        let shared = base.keys().filter(|path| base[*path] == (0o100644, eight_lines)).cloned().collect::<Vec<_>>();
        let mut sides = [base.clone(), base.clone()];
        for (n, side) in sides.iter_mut().enumerate() {
            for _ in 0..1 + rng.below(3) {
                mutate(&mut rng, &repo, side);
            }
            // both sides edit one file: other lines (clean) or the same line (a conflict)
            if !shared.is_empty() && rng.below(4) != 0 {
                let path = &shared[(case as usize) % shared.len()];
                if side.get(path).is_some_and(|(mode, _)| *mode == 0o100644) {
                    let line = if rng.below(3) == 0 { 4 } else { 2 + 4 * n };
                    side.insert(path.clone(), (0o100644, repo.blob(edited(line, n).as_bytes()).unwrap()));
                }
            }
        }
        let base_id = commit(&repo, &base, None, 0);
        let (o, t) = (commit(&repo, &sides[0], Some(base_id), 200), commit(&repo, &sides[1], Some(base_id), 100));
        let given = (case % 2 == 0).then_some(base_id);
        let on = compute_by(&repo, given, o, t, Route::Changed).expect("no repository failure");
        let off = compute_by(&repo, given, o, t, Route::Whole).expect("no repository failure");
        let shown = |computed: &Result<Computed, sgd_core::native_write::merge_compute::Refusal>| match computed {
            Err(refusal) => format!("refused: {}", refusal.reason),
            Ok(c) => format!(
                "clean {} conflicts {:?} auto-merged {:?} moves {:?} files {:?} tree {:?}",
                c.is_clean(),
                c.conflicts,
                c.auto_merged,
                c.moves,
                c.files(&repo).unwrap(),
                c.is_clean().then(|| c.write_tree(&repo).unwrap())
            ),
        };
        // The whole route reads every folder, so it refuses for moves in a folder only one side changed; the other does not
        // look there, as Git does not. Its answer is then held against Git's below, alone.
        let only_changed = match (&on, &off) {
            (Ok(on), Err(refusal)) => on.from_changes && refusal.reason == "similar files",
            // (both refuse; the other finds its own reason first)
            (Err(_), Err(refusal)) => refusal.reason == "similar files",
            _ => false,
        };
        assert!(
            only_changed || shown(&on) == shown(&off),
            "the routes differ: {}\nand {}\ncase {case} (merge.renames {}): base {base:?}\nours {:?}\ntheirs {:?}",
            shown(&on),
            shown(&off),
            !renames_off,
            sides[0],
            sides[1]
        );
        let (Ok(on), off) = (on, off.ok()) else {
            *counts.entry("refused by both routes").or_default() += 1;
            continue;
        };
        match &off {
            Some(off) => {
                assert!(!off.from_changes && off.index.is_some(), "case {case}: the whole route is libgit2's");
            }
            None => *counts.entry("refused by the whole route alone").or_default() += 1,
        }
        if on.from_changes {
            *counts.entry("built from the changed folders").or_default() += 1;
            if !on.is_clean() {
                *counts.entry("built from the changed folders, with conflicts").or_default() += 1;
            }
            if on.is_clean() && !on.auto_merged.is_empty() {
                *counts.entry("built from the changed folders, a file both sides edited merged").or_default() += 1;
            }
            if on.entries.iter().any(|e| e.mode == 0o040000) {
                *counts.entry("built from the changed folders, a folder taken whole").or_default() += 1;
            }
            *counts
                .entry(match renames_off {
                    true => "built from the changed folders, merge.renames=false",
                    false => "built from the changed folders, renames looked for",
                })
                .or_default() += 1;
            *counts
                .entry(match given {
                    Some(_) => "built from the changed folders, the base given",
                    None => "built from the changed folders, the base found",
                })
                .or_default() += 1;
            for kind in sides.iter().flat_map(|side| kinds(&base, side)).collect::<BTreeSet<_>>() {
                *kinds_taken.entry(kind).or_default() += 1;
            }
        } else {
            *counts.entry("left to libgit2's merge").or_default() += 1;
        }
        let oracle = match given {
            Some(base) => run_oracle_with_base(&dir, Some(&base.to_string()), &o.to_string(), &t.to_string()),
            None => run_oracle(&dir, &o.to_string(), &t.to_string()),
        };
        let from_changes = on.from_changes;
        {
            let base = given.map(|base| format!("--merge-base={base}"));
            let (o, t) = (o.to_string(), t.to_string());
            let mut args = vec!["merge-tree", "--write-tree", "--messages", "--name-only"];
            args.extend(base.as_deref());
            args.extend([o.as_str(), t.as_str()]);
            let told = git_try(&dir, &args);
            let said =
                told.stdout.lines().filter_map(|line| line.strip_prefix("Auto-merging ")).collect::<BTreeSet<_>>();
            let ours = on.auto_merged.iter().map(|path| std::str::from_utf8(path).unwrap()).collect::<BTreeSet<_>>();
            assert_eq!(ours, said, "case {case}: the files Git says it merges by content");
        }
        let Some(off) = off else {
            if let Err(difference) = judge(&oracle, &dir, &repo, on) {
                panic!("case {case}: the changed folders alone answered, and differ from Git: {difference}");
            }
            continue;
        };
        match (judge(&oracle, &dir, &repo, on), judge(&oracle, &dir, &repo, off)) {
            (Ok(_), Ok(_)) => {}
            (Err(on), Err(_)) => both_differ.push(format!("case {case} (from changes {from_changes}): {on}")),
            (on, off) => panic!("case {case}: against Git, the changed folders {on:?}, the whole trees {off:?}"),
        }
    }
    for (what, count) in &counts {
        println!("{count:5} x {what}");
    }
    for (kind, count) in &kinds_taken {
        println!("{count:5} x built from the changed folders, {kind}");
    }
    assert!(both_differ.is_empty(), "both routes differ from Git: {both_differ:#?}");
    // The first run of 100 took the new route in 41: with conflicts 9, a file both sides edited merged 9, a folder taken
    // whole 39, and each kind of change in 8 to 34. The limits are those counts less a margin for another number of cases;
    // a run is 300 since a mode change beside an edit no longer counts as a file merged.
    let at_least =
        |count: Option<&usize>, percent: usize| count.copied().unwrap_or(0) * 100 >= cases as usize * percent;
    for (what, percent) in [
        ("built from the changed folders", 35),
        ("built from the changed folders, a folder taken whole", 33),
        ("built from the changed folders, with conflicts", 6),
        ("built from the changed folders, a file both sides edited merged", 6),
        ("built from the changed folders, merge.renames=false", 17),
        ("built from the changed folders, renames looked for", 14),
        ("built from the changed folders, the base found", 18),
        ("built from the changed folders, the base given", 12),
    ] {
        assert!(at_least(counts.get(what), percent), "fewer than {percent} % {what}: {counts:?}");
    }
    for kind in KINDS {
        assert!(at_least(kinds_taken.get(kind), 6), "the new route merged too few with {kind}: {kinds_taken:?}");
    }
    eprintln!(
        "EVIDENCE|merge routes|{cases} random histories: both routes give the same answer, and Git's; {counts:?}"
    );
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A path's entry: raw mode and id.
type Files = std::collections::BTreeMap<String, (u32, git2::Oid)>;

const NAMES: [&str; 9] = ["a", "b", "A", "c.txt", "d", "sub", "x.y", "x", "e"];

/// Eight lines; side `n` edits line `line`.
fn edited(line: usize, n: usize) -> String {
    (0..8).map(|i| if i == line { format!("line {i} changed by side {n}\n") } else { format!("line {i}\n") }).collect()
}

const KINDS: [&str; 7] = [
    "a file added",
    "a file deleted",
    "a file edited",
    "a mode changed",
    "a link changed",
    "a submodule changed",
    "a file against a folder",
];

/// The kinds of change (of [`KINDS`]) between `base` and `side`.
fn kinds(base: &Files, side: &Files) -> BTreeSet<&'static str> {
    let below = |files: &Files, path: &str| files.keys().any(|other| other.starts_with(&format!("{path}/")));
    let mut out = BTreeSet::new();
    for path in base.keys().chain(side.keys()) {
        let (old, new) = (base.get(path), side.get(path));
        if old == new {
            continue;
        }
        let modes = [old, new].map(|entry| entry.map_or(0, |(mode, _)| mode & 0o170000));
        if modes.contains(&0o120000) {
            out.insert(KINDS[4]);
        }
        if modes.contains(&0o160000) {
            out.insert(KINDS[5]);
        }
        if (new.is_none() && below(side, path)) || (old.is_none() && below(base, path)) {
            out.insert(KINDS[6]);
        }
        out.insert(match (old, new) {
            (None, _) => KINDS[0],
            (_, None) => KINDS[1],
            (Some(old), Some(new)) if old.1 == new.1 => KINDS[3],
            _ => KINDS[2],
        });
    }
    out
}

fn random_path(rng: &mut Rng) -> String {
    let depth = 1 + rng.below(3) as usize;
    (0..depth).map(|_| NAMES[rng.below(NAMES.len() as u64) as usize]).collect::<Vec<_>>().join("/")
}

fn random_entry(rng: &mut Rng, repo: &git2::Repository) -> (u32, git2::Oid) {
    match rng.below(10) {
        0 => (0o120000, repo.blob(b"target/of/a/link").unwrap()),
        1 => (0o160000, git2::Oid::from_bytes(&[(rng.below(3) + 1) as u8; 20]).unwrap()),
        2 => (0o100755, repo.blob(edited(9, 0).as_bytes()).unwrap()),
        3 => (0o100644, repo.blob(format!("other {}\n", rng.below(4)).as_bytes()).unwrap()),
        _ => (0o100644, repo.blob(edited(9, 0).as_bytes()).unwrap()),
    }
}

/// Puts `entry` at `path`, removing what stands in its way.
fn put(files: &mut Files, path: &str, entry: (u32, git2::Oid)) {
    files.retain(|existing, _| {
        let folder_of_new = path.starts_with(existing.as_str()) && path.as_bytes().get(existing.len()) == Some(&b'/');
        let below_new = existing.starts_with(path) && existing.as_bytes().get(path.len()) == Some(&b'/');
        !folder_of_new && !below_new
    });
    files.insert(path.to_string(), entry);
}

fn random_files(rng: &mut Rng, repo: &git2::Repository) -> Files {
    let mut files = Files::new();
    for _ in 0..4 + rng.below(14) {
        let (path, entry) = (random_path(rng), random_entry(rng, repo));
        put(&mut files, &path, entry);
    }
    files
}

/// One random change; deletes and adds are as likely as edits, moves (a delete and an add) rarer.
fn mutate(rng: &mut Rng, repo: &git2::Repository, files: &mut Files) {
    let pick = (!files.is_empty()).then(|| files.keys().nth(rng.below(files.len() as u64) as usize).unwrap().clone());
    let Some(path) = pick else {
        let (path, entry) = (random_path(rng), random_entry(rng, repo));
        put(files, &path, entry);
        return;
    };
    let (mode, id) = files[&path];
    match rng.below(10) {
        0 | 1 => {
            files.insert(path, (mode, repo.blob(format!("changed {}\n", rng.below(3)).as_bytes()).unwrap()));
        }
        2 if mode == 0o100644 || mode == 0o100755 => {
            files.insert(path, (if mode == 0o100644 { 0o100755 } else { 0o100644 }, id));
        }
        3 => {
            let entry = random_entry(rng, repo);
            files.insert(path, entry);
        }
        4 | 5 => {
            files.remove(&path);
        }
        6 => {
            let (to, entry) = (random_path(rng), random_entry(rng, repo));
            put(files, &to, entry);
        }
        7 => {
            files.remove(&path);
            let to = random_path(rng);
            put(files, &to, (mode, id));
        }
        8 => match path.rfind('/') {
            // the folder becomes a file
            Some(at) => {
                let folder = path[..at].to_string();
                let entry = random_entry(rng, repo);
                put(files, &folder, entry);
            }
            None => {
                files.remove(&path);
            }
        },
        _ => {
            // the file becomes a folder
            let entry = random_entry(rng, repo);
            put(files, &format!("{path}/{}", NAMES[rng.below(NAMES.len() as u64) as usize]), entry);
        }
    }
}

fn commit(repo: &git2::Repository, files: &Files, parent: Option<git2::Oid>, when: i64) -> git2::Oid {
    fn write(repo: &git2::Repository, files: &Files) -> git2::Oid {
        let mut children: std::collections::BTreeMap<&str, Files> = std::collections::BTreeMap::new();
        let mut builder = repo.treebuilder(None).unwrap();
        for (path, (mode, id)) in files {
            match path.split_once('/') {
                Some((folder, rest)) => {
                    children.entry(folder).or_default().insert(rest.to_string(), (*mode, *id));
                }
                None => {
                    builder.insert(path, *id, *mode as i32).unwrap();
                }
            }
        }
        for (folder, files) in children {
            builder.insert(folder, write(repo, &files), 0o040000).unwrap();
        }
        builder.write().unwrap()
    }
    let tree = repo.find_tree(write(repo, files)).unwrap();
    let who = git2::Signature::new("Robin Example", "robin@example.com", &git2::Time::new(T0 + when, 0)).unwrap();
    let parents: Vec<git2::Commit<'_>> = parent.map(|id| repo.find_commit(id).unwrap()).into_iter().collect();
    let parents: Vec<&git2::Commit<'_>> = parents.iter().collect();
    repo.commit(None, &who, &who, "change", &tree, &parents).unwrap()
}

/// A tree written as it is given (libgit2's builder refuses old modes such as 100664): mode, name and id of each entry.
fn raw_tree(repo: &git2::Repository, entries: &[(&str, &str, git2::Oid)]) -> git2::Oid {
    let mut sorted: Vec<&(&str, &str, git2::Oid)> = entries.iter().collect();
    // Git sorts a folder as if its name ended in `/`
    sorted.sort_by_key(|(mode, name, _)| format!("{name}{}", if *mode == "40000" { "/" } else { "" }));
    let mut bytes = Vec::new();
    for (mode, name, id) in sorted {
        bytes.extend_from_slice(format!("{mode} {name}\0").as_bytes());
        bytes.extend_from_slice(id.as_bytes());
    }
    repo.odb().unwrap().write(git2::ObjectType::Tree, &bytes).unwrap()
}

/// The two known differences of libgit2's merge from Git's (S6, phase 2): an old mode (100664) and an empty subfolder.
/// Git keeps the tree of a folder it need not open as it is, and cleans one it opens; libgit2 rewrites every folder of
/// the repository (100644, no empty folder). The merge built from the changed folders does as Git does in every case
/// here that it takes: where the folder is (`place`), and what else the sides did (`cause`: some deletions make Git open the folders).
#[test]
fn old_modes_and_empty_folders_are_kept_or_cleaned_as_git_does() {
    let sandbox = Sandbox::new("merge_old_modes");
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", "false"]);
    let repo = git2::Repository::open(&dir).unwrap();
    let blob = |text: &str| repo.blob(text.as_bytes()).unwrap();
    let commit = |tree: git2::Oid, parent: Option<git2::Oid>, when: i64| {
        let who = git2::Signature::new("Robin Example", "robin@example.com", &git2::Time::new(T0 + when, 0)).unwrap();
        let parents: Vec<git2::Commit<'_>> = parent.map(|id| repo.find_commit(id).unwrap()).into_iter().collect();
        let parents: Vec<&git2::Commit<'_>> = parents.iter().collect();
        repo.commit(None, &who, &who, "change", &repo.find_tree(tree).unwrap(), &parents).unwrap()
    };
    let empty = raw_tree(&repo, &[]);
    // a folder of the files given and an old mode, an empty subfolder, or neither
    let folder = |odd: &str, files: &[(&str, &str)]| {
        let mut entries: Vec<(&str, &str, git2::Oid)> =
            files.iter().map(|(name, text)| ("100644", *name, blob(text))).collect();
        match odd {
            "old mode" => entries.push(("100664", "old", blob("old\n"))),
            "empty folder" => entries.push(("40000", "void", empty)),
            _ => {}
        }
        raw_tree(&repo, &entries)
    };
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut wrong = Vec::new();
    // left to libgit2's merge, which differs from Git as it did before
    let mut left_wrong = Vec::new();
    let settings = [("true", "conflict"), ("true", "false"), ("false", "conflict")];
    for (renames, directory_renames) in settings {
        git_ok(&dir, &["config", "merge.renames", renames]);
        git_ok(&dir, &["config", "merge.directoryRenames", directory_renames]);
        for odd in ["old mode", "empty folder"] {
            for place in ["untouched", "ours", "theirs", "both alike", "below both", "opened", "added", "was a file"] {
                for cause in ["nothing", "edit/delete", "delete/edit", "both deleted", "added to a removed folder"] {
                    // only a removed folder could ask for that setting
                    if directory_renames == "false" && cause != "added to a removed folder" {
                        continue;
                    }
                    // side 0 is the base, 1 ours, 2 theirs
                    let top = |side: usize| {
                        let text = |n: usize| if side == n { "changed\n" } else { "text\n" };
                        let mut entries = vec![("100644", "a.txt", blob(text(1))), ("100644", "b.txt", blob(text(2)))];
                        let inner = [("a", text(1)), ("b", text(2))];
                        match place {
                            "untouched" => entries.push(("40000", "dir", folder(odd, &[("f", "same\n")]))),
                            "ours" => entries.push(("40000", "dir", folder(odd, &[("f", text(1))]))),
                            "theirs" => entries.push(("40000", "dir", folder(odd, &[("f", text(2))]))),
                            "both alike" => {
                                let text = if side == 0 { "text\n" } else { "changed\n" };
                                entries.push(("40000", "dir", folder(odd, &[("f", text)])));
                            }
                            "below both" => {
                                let below = folder(odd, &[("f", "same\n")]);
                                let files = inner.map(|(name, text)| ("100644", name, blob(text)));
                                let tree = raw_tree(&repo, &[files[0], files[1], ("40000", "in", below)]);
                                entries.push(("40000", "dir", tree));
                            }
                            "opened" => entries.push(("40000", "dir", folder(odd, &inner))),
                            "was a file" if side != 2 => entries.push(("100644", "dir", blob("a file\n"))),
                            "added" | "was a file" if side == 2 => {
                                entries.push(("40000", "dir", folder(odd, &[("f", "same\n")])));
                            }
                            _ => {}
                        }
                        let z = match cause {
                            "edit/delete" if side != 2 => Some(text(1)),
                            "delete/edit" if side != 1 => Some(text(2)),
                            "both deleted" if side == 0 => Some("text\n"),
                            _ => None,
                        };
                        if let Some(text) = z {
                            entries.push(("100644", "z.txt", blob(text)));
                        }
                        // theirs removed the folder `gone`, ours added a file to it
                        if cause == "added to a removed folder" && side != 2 {
                            let mut files = vec![("100644", "g", blob("g\n"))];
                            if side == 1 {
                                files.push(("100644", "new", blob("new\n")));
                            }
                            entries.push(("40000", "gone", raw_tree(&repo, &files)));
                        }
                        raw_tree(&repo, &entries)
                    };
                    let base = commit(top(0), None, 0);
                    let (o, t) = (commit(top(1), Some(base), 200), commit(top(2), Some(base), 100));
                    let case = format!("{odd}, {place}, {cause}, renames {renames}, folders {directory_renames}");
                    let (Oracle::Clean(tree) | Oracle::Conflict { tree, .. }) =
                        run_oracle(&dir, &o.to_string(), &t.to_string())
                    else {
                        panic!("{case}: git failed")
                    };
                    let tree = repo.find_tree(common::oid(&tree)).unwrap();
                    let git = tree.get_name("dir").unwrap().id().to_string();
                    // the folder's tree in the merge's clean part (the conflicts are outside the folder)
                    let answer = |route: Route| {
                        let computed = compute_by(&repo, None, o, t, route).unwrap().ok()?;
                        let clean: Vec<(&[u8], u32, git2::Oid)> = computed
                            .entries
                            .iter()
                            .filter(|e| e.stage == 0)
                            .map(|e| (e.path.as_slice(), e.mode, e.id))
                            .collect();
                        let tree = repo.find_tree(computed.write_entries(&repo, &clean).unwrap()).unwrap();
                        Some((tree.get_name("dir").unwrap().id().to_string(), computed.from_changes))
                    };
                    let mut count = |what: &str| *counts.entry(format!("{odd}: {what}")).or_default() += 1;
                    let (changed, whole) = (answer(Route::Changed), answer(Route::Whole));
                    // (libgit2's merge refuses an old mode by name: it cannot tell which folders Git leaves alone)
                    let Some((changed, taken)) = &changed else {
                        assert!(whole.is_none(), "{case}: refused on the new route only");
                        count("refused by both routes");
                        continue;
                    };
                    assert!(whole.is_some() || odd == "old mode", "{case}: refused by libgit2's route");
                    let whole = whole.map(|(id, _)| id);
                    if changed != &git {
                        if *taken {
                            wrong.push(format!("{case} (libgit2's right: {})", whole.as_ref() == Some(&git)));
                        } else {
                            left_wrong.push(case);
                        }
                    }
                    count(match (taken, whole.as_ref() == Some(&git)) {
                        (true, true) => "the new route, libgit2's the same",
                        (true, false) => "the new route, where libgit2's differs from Git",
                        (false, _) => "left to libgit2's merge",
                    });
                }
            }
        }
    }
    for (what, count) in &counts {
        println!("{count:5} x {what}");
    }
    assert!(wrong.is_empty(), "{} folders of the new route differ from Git's: {wrong:#?}", wrong.len());
    // A file that became a folder is a deleted path and added ones: with renames looked for, libgit2 merges it, and
    // still cleans a folder Git keeps. A known difference, not a pass: a new one, or one that goes, shows here.
    let known = ["nothing", "delete/edit"]
        .map(|cause| format!("empty folder, was a file, {cause}, renames true, folders conflict"));
    assert_eq!(left_wrong, known, "the cases left to libgit2's merge that differ from Git");
    for odd in ["old mode", "empty folder"] {
        let what = "the new route, where libgit2's differs from Git";
        assert!(counts.contains_key(&format!("{odd}: {what}")), "{odd}: no case of {what}: {counts:?}");
    }
}

/// A merge driver set where libgit2's merge finds it but the attribute rule does not look: the working folder's own
/// `.gitattributes`, not committed, and `merge.default`. The merge built from the changed folders leaves such a file to
/// libgit2's merge.
#[test]
fn a_driver_set_outside_the_commits_is_followed_as_before() {
    let base: Vec<String> = (0..9).map(|n| format!("line {n}\n")).collect();
    let edited = |line: usize| {
        base.iter().enumerate().map(|(n, l)| if n == line { "edited\n" } else { l.as_str() }).collect::<String>()
    };
    let text = base.concat();
    for (name, attributes, default) in [
        ("none", "", ""),
        ("not merged", "*.txt -merge\n", ""),
        ("union", "*.txt merge=union\n", ""),
        ("default binary", "", "binary"),
        ("default union", "", "union"),
        ("default text", "", "text"),
    ] {
        // the second edit is far from the first (clean as text), or on the same line (a conflict as text)
        for line in [7, 1] {
            let theirs = if line == 1 { text.replace("line 1\n", "other\n") } else { edited(line) };
            let (_sandbox, dir, o, t) = history(
                &format!("driver_{}", name.replace(' ', "_")),
                &[("f.txt", &text), ("k.txt", "k\n")],
                &[("f.txt", Some(&edited(1)))],
                &[("f.txt", Some(&theirs))],
            );
            if !attributes.is_empty() {
                write(&dir, ".gitattributes", attributes);
            }
            if !default.is_empty() {
                set_config(&dir, "merge.default", default);
            }
            let repo = git2::Repository::open(&dir).unwrap();
            let id = |text: &str| common::oid(text);
            let oracle = run_oracle(&dir, &o, &t);
            for route in [Route::Changed, Route::Whole] {
                let computed = compute_by(&repo, None, id(&o), id(&t), route).unwrap().unwrap();
                let taken = computed.from_changes;
                if let Err(difference) = judge(&oracle, &dir, &repo, computed) {
                    panic!("{name}, line {line}, {route:?}: {difference}");
                }
                assert_eq!(taken, route == Route::Changed && name == "none", "{name}, line {line}: the route taken");
            }
        }
    }
}

/// A folder taken whole from the other side is not read by the merge, so a name in it that Git never writes (libgit2's
/// merge fails on it, wherever it is) is met by the move of the working folder, which refuses it as Git's does: nothing
/// is written and the branch stays.
#[test]
fn a_name_git_never_writes_in_a_folder_taken_whole_is_refused_before_anything_is_written() {
    let (_sandbox, dir, o, _) =
        history("unsafe_name", &[("a.txt", "a\n")], &[("a.txt", Some("ours\n"))], &[("b.txt", Some("b\n"))]);
    let repo = git2::Repository::open(&dir).unwrap();
    let blob = repo.blob(b"[core]\n").unwrap();
    let base = repo.revparse_single("main~1").unwrap().peel_to_commit().unwrap();
    let kept = base.tree().unwrap().get_name("a.txt").unwrap().id();
    for (name, inner) in [(".git", "config"), ("..", "outside.txt")] {
        let below = raw_tree(&repo, &[("40000", name, raw_tree(&repo, &[("100644", inner, blob)]))]);
        let tree = raw_tree(&repo, &[("100644", "a.txt", kept), ("40000", "dir", below)]);
        let who = git2::Signature::new("Robin Example", "robin@example.com", &git2::Time::new(T0 + 100, 0)).unwrap();
        let theirs =
            repo.commit(None, &who, &who, "unsafe", &repo.find_tree(tree).unwrap(), &[&base]).unwrap().to_string();
        git_ok(&dir, &["update-ref", "refs/heads/unsafe", &theirs]);
        let computed = compute(&repo, repo.revparse_single(&o).unwrap().id(), common::oid(&theirs));
        assert!(computed.unwrap().unwrap().from_changes, "{name}: the merge itself takes the folder whole");
        let config = std::fs::read(dir.join(".git/config")).unwrap();
        let cancel = sgd_core::Cancel::new();
        let merged = native_dated(T0 + 300).merge_branch(&location(&dir), "main", &o, "unsafe", None, &cancel);
        let refused = merged.expect_err("the merge must be refused").to_string();
        println!("{name}: {refused}");
        assert_eq!(git_ok(&dir, &["rev-parse", "main"]).trim(), o, "{name}: the branch moved");
        assert_eq!(git_ok(&dir, &["status", "--porcelain"]), "", "{name}: something was written");
        assert!(!dir.join("dir").exists() && !dir.join("outside.txt").exists(), "{name}: something was written");
        assert_eq!(std::fs::read(dir.join(".git/config")).unwrap(), config, "{name}: .git/config changed");
        assert!(!dir.join(".git/MERGE_HEAD").exists(), "{name}: a merge was left open");
        // Git's own merge refuses it too, and leaves the same branch
        let git = git_try(&dir, &["merge", "--no-edit", "unsafe"]);
        assert!(!git.ok(), "{name}: git merged it");
        assert_eq!(git_ok(&dir, &["rev-parse", "main"]).trim(), o, "{name}: git moved the branch");
    }
}

/// Where Git takes the folders whole after all: a side that deleted a file the other side edited (or deleted too) has
/// its folders opened, unless that makes three times the paths or more. The number of other files the side changed, or
/// deleted with their folder, goes up one by one past the limit; an empty folder new in `dir` shows what Git did.
#[test]
fn folders_are_kept_whole_from_the_same_number_of_paths_as_git() {
    let sandbox = Sandbox::new("merge_path_limit");
    let dir = sandbox.path("r");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(&dir, &["config", "core.ignorecase", "false"]);
    let repo = git2::Repository::open(&dir).unwrap();
    let blob = |text: &str| repo.blob(text.as_bytes()).unwrap();
    let (text, changed, empty) = (blob("text\n"), blob("changed\n"), raw_tree(&repo, &[]));
    let commit = |tree: git2::Oid, parent: Option<git2::Oid>, when: i64| {
        let who = git2::Signature::new("Robin Example", "robin@example.com", &git2::Time::new(T0 + when, 0)).unwrap();
        let parents: Vec<git2::Commit<'_>> = parent.map(|id| repo.find_commit(id).unwrap()).into_iter().collect();
        let parents: Vec<&git2::Commit<'_>> = parents.iter().collect();
        repo.commit(None, &who, &who, "change", &repo.find_tree(tree).unwrap(), &parents).unwrap()
    };
    let names: Vec<String> = (0..14).map(|n| format!("m{n:02}")).collect();
    for renames in ["true", "false"] {
        git_ok(&dir, &["config", "merge.renames", renames]);
        for both_deleted in [false, true] {
            for others in ["changed", "deleted", "changed alike by both"] {
                let (mut kept, mut cleaned) = (Vec::new(), Vec::new());
                for count in (1..=14).step_by(if renames == "true" { 1 } else { 13 }) {
                    let top = |side: usize| {
                        let by = |changes: bool| if changes { changed } else { text };
                        // an empty folder is no added path, so no rename is looked for by either engine
                        let folder = match side {
                            2 => raw_tree(&repo, &[("100644", "f", changed), ("40000", "void", empty)]),
                            _ => raw_tree(&repo, &[("100644", "f", text)]),
                        };
                        let mut entries = vec![("100644", "a.txt", by(side == 1)), ("40000", "dir", folder)];
                        if !(others == "deleted" && side == 2) {
                            let new = side == 2 || (side == 1 && others == "changed alike by both");
                            let files: Vec<(&str, &str, git2::Oid)> =
                                names[..count].iter().map(|name| ("100644", name.as_str(), by(new))).collect();
                            entries.push(("40000", "many", raw_tree(&repo, &files)));
                        }
                        if side == 0 || (side == 1 && !both_deleted) {
                            entries.push(("100644", "z.txt", by(side == 1)));
                        }
                        raw_tree(&repo, &entries)
                    };
                    let base = commit(top(0), None, 0);
                    let theirs_top = top(2);
                    let (o, t) = (commit(top(1), Some(base), 200), commit(theirs_top, Some(base), 100));
                    let case = format!("{count} {others}, both deleted {both_deleted}, renames {renames}");
                    let (Oracle::Clean(tree) | Oracle::Conflict { tree, .. }) =
                        run_oracle(&dir, &o.to_string(), &t.to_string())
                    else {
                        panic!("{case}: git failed")
                    };
                    let folder = |tree: git2::Oid| repo.find_tree(tree).unwrap().get_name("dir").unwrap().id();
                    let git = folder(common::oid(&tree));
                    let computed = compute_by(&repo, None, o, t, Route::Changed).unwrap().unwrap();
                    assert!(computed.from_changes, "{case}: the new route is taken");
                    let clean: Vec<(&[u8], u32, git2::Oid)> = computed
                        .entries
                        .iter()
                        .filter(|e| e.stage == 0)
                        .map(|e| (e.path.as_slice(), e.mode, e.id))
                        .collect();
                    let engine = folder(computed.write_entries(&repo, &clean).unwrap());
                    let whole = git == folder(theirs_top);
                    assert_eq!(engine, git, "{case}: git keeps the folder whole: {whole}");
                    if whole { kept.push(count) } else { cleaned.push(count) }
                }
                println!(
                    "renames {renames}, both deleted {both_deleted}, {others}: cleaned {cleaned:?}, kept {kept:?}"
                );
                let limit_met = renames == "true" && others != "changed alike by both";
                assert_eq!(kept.is_empty(), !limit_met, "the sweep passes the limit where there is one");
                assert!(!cleaned.is_empty(), "the sweep starts below the limit");
            }
        }
    }
}

/// What a merge driver of the user's own does to a merge, by Git and here. Git runs the program (or fails, when the
/// driver has none); libgit2 would merge the file as text without a word, so the engine refuses by name, and only where
/// Git would ask the driver for a file.
#[test]
fn a_file_a_custom_driver_merges_is_refused_and_no_other() {
    const PROGRAM: (&str, &str) = ("merge.mine.driver", "echo DRIVER > %A");
    let edited = |from: &str, to: &str| LINES.replace(from, to);
    let (top, bottom) = (edited("alpha one", "alpha ONE"), edited("theta eight", "theta EIGHT"));
    let base = [("f.txt", LINES), ("k.txt", "k\n")];
    type Change<'a> = (&'a str, Option<&'a str>);
    let both: (&[Change<'_>], &[Change<'_>]) = (&[("f.txt", Some(&top))], &[("f.txt", Some(&bottom))]);
    let apart: (&[Change<'_>], &[Change<'_>]) = (&[("f.txt", Some(&top))], &[("k.txt", Some("k 2\n"))]);
    let alike: (&[Change<'_>], &[Change<'_>]) =
        (&[("f.txt", Some(&top))], &[("f.txt", Some(&top)), ("n.txt", Some("n\n"))]);
    let added: (&[Change<'_>], &[Change<'_>]) = (&[("n.txt", Some(&top))], &[("n.txt", Some(&bottom))]);
    let moved: (&[Change<'_>], &[Change<'_>]) =
        (&[("f.txt", None), ("m.txt", Some(&top))], &[("f.txt", Some(&bottom))]);
    let moved_whole: (&[Change<'_>], &[Change<'_>]) =
        (&[("f.txt", None), ("m.txt", Some(LINES))], &[("f.txt", Some(&bottom))]);
    let set_default = ("merge.default", "mine");
    #[allow(clippy::type_complexity)]
    let cases: &[(&str, (&[Change<'_>], &[Change<'_>]), &[(&str, &str)], &str, bool)] = &[
        ("the default", both, &[PROGRAM, set_default], "", true),
        ("an attribute", both, &[PROGRAM], "*.txt merge=mine\n", true),
        ("a driver without a program", both, &[("merge.mine.name", "Mine"), set_default], "", true),
        ("a built-in name of the user's own", both, &[("merge.union.driver", PROGRAM.1)], "*.txt merge=union\n", true),
        ("a file added on both sides", added, &[PROGRAM, set_default], "", true),
        ("a file moved and edited, edited", moved, &[PROGRAM, set_default], "", true),
        ("the attribute of the new name", moved, &[PROGRAM], "m.txt merge=mine\n", true),
        ("no driver of that name", both, &[set_default], "", false),
        ("a driver nothing names", both, &[PROGRAM], "", false),
        ("another file's attribute", both, &[PROGRAM], "*.dat merge=mine\n", false),
        ("the attribute set", both, &[PROGRAM, set_default], "*.txt merge\n", false),
        ("the attribute unset", both, &[PROGRAM, set_default], "*.txt -merge\n", false),
        ("different files", apart, &[PROGRAM, set_default], "", false),
        ("the same edit", alike, &[PROGRAM, set_default], "", false),
        ("a file moved as it was, edited", moved_whole, &[PROGRAM, set_default], "", false),
    ];
    let mut wrong = Vec::new();
    for (n, (name, (ours, theirs), settings, attributes, refused)) in cases.iter().enumerate() {
        let (_sandbox, dir, o, t) = history(&format!("own_driver_{n}"), &base, ours, theirs);
        for (key, value) in *settings {
            set_config(&dir, key, value);
        }
        if !attributes.is_empty() {
            write(&dir, ".gitattributes", attributes);
        }
        // Git asks the driver in exactly the cases the table says
        let asked = match run_oracle(&dir, &o, &t) {
            Oracle::Clean(tree) => tree_entries(&dir, &tree, &BTreeSet::new())
                .iter()
                .any(|entry| git_ok(&dir, &["cat-file", "blob", &entry.2]).contains("DRIVER")),
            Oracle::Conflict { .. } => false,
            Oracle::Failed(_, said) => {
                assert!(said.contains("lacks command line"), "{name}: {said}");
                true
            }
        };
        assert_eq!(asked, *refused, "{name}: whether Git asks the driver");
        let repo = git2::Repository::open(&dir).unwrap();
        let id = |text: &str| common::oid(text);
        for route in [Route::Changed, Route::Whole] {
            match compute_by(&repo, None, id(&o), id(&t), route).unwrap() {
                Err(refusal) if *refused && refusal.reason == "merge driver" => {}
                Err(refusal) => wrong.push(format!("{name}, {route:?}: refused: {refusal}")),
                Ok(_) if *refused => wrong.push(format!("{name}, {route:?}: answered")),
                Ok(computed) => {
                    if let Err(difference) = judge(&run_oracle(&dir, &o, &t), &dir, &repo, computed) {
                        wrong.push(format!("{name}, {route:?}: {difference}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Three files, moved and edited on one side and edited on the other, are searched for with a limit of three and no more with
/// one of two: Git then has conflicts, and the merge is refused here. `merge.renameLimit` counts before `diff.renameLimit`.
#[test]
fn a_rename_limit_counts_from_one_file_more_than_it() {
    let texts: Vec<[String; 3]> = (0..3)
        .map(|n| {
            let text = lines_of(&format!("file{n}"));
            let last = format!("file{n} line 8");
            [text.clone(), format!("first {n}\n{text}"), text.replace(&last, &last.to_uppercase())]
        })
        .collect();
    let names: Vec<[String; 2]> = (0..3).map(|n| [format!("f{n}.txt"), format!("m/{n}.txt")]).collect();
    let base: Vec<_> = (0..3).map(|n| (names[n][0].as_str(), texts[n][0].as_str())).collect();
    let ours: Vec<_> = (0..3)
        .flat_map(|n| [(names[n][0].as_str(), None), (names[n][1].as_str(), Some(texts[n][1].as_str()))])
        .collect();
    let theirs: Vec<_> = (0..3).map(|n| (names[n][0].as_str(), Some(texts[n][2].as_str()))).collect();
    let mut cases = vec![(None, None), (Some("2"), Some("3")), (Some("3"), Some("2"))];
    cases.extend(["2", "3", "4", "5", "6"].iter().flat_map(|limit| [(Some(*limit), None), (None, Some(*limit))]));
    for (n, (diff, merge)) in cases.into_iter().enumerate() {
        let refused = match (diff, merge) {
            (_, Some("2")) => Some("settings: merge.renameLimit"),
            (Some("2"), None) => Some("settings: diff.renameLimit"),
            _ => None,
        };
        let (_s, dir, o, t) = history(&format!("limit_edge_{n}"), &base, &ours, &theirs);
        for (key, value) in [("diff.renameLimit", diff), ("merge.renameLimit", merge)] {
            if let Some(value) = value {
                set_config(&dir, key, value);
            }
        }
        let clean = matches!(run_oracle(&dir, &o, &t), Oracle::Clean(_));
        assert_eq!(clean, refused.is_none(), "{diff:?}, {merge:?}: whether Git finds the moved files");
        let expected = refused.map_or(Ok("both merge cleanly to the same tree"), |reason| Err(reason.to_string()));
        assert_eq!(answer(&dir, &o, &t), expected, "{diff:?}, {merge:?}");
    }
}

/// `merge.default` without a value: Git stops with an error as soon as a file is to be merged by content, and merges without
/// one, also where a file was moved.
#[test]
fn a_default_driver_without_a_value_is_refused_where_git_fails() {
    let (top, bottom) = (LINES.replace("alpha one", "alpha ONE"), LINES.replace("theta eight", "theta EIGHT"));
    let edited: &[(&str, Option<&str>)] = &[("f.txt", Some(&top))];
    let moved: &[(&str, Option<&str>)] = &[("f.txt", None), ("m.txt", Some(LINES))];
    for (name, ours, theirs, refused) in [
        ("default_bare_same", edited, ("f.txt", Some(bottom.as_str())), true),
        ("default_bare_apart", edited, ("k.txt", None), false),
        ("default_bare_moved", moved, ("k.txt", Some("k 2\n")), false),
        ("default_bare_moved_edited", moved, ("f.txt", Some(bottom.as_str())), false),
    ] {
        let (_sandbox, dir, o, t) = history(name, &[("f.txt", LINES), ("k.txt", "k\n")], ours, &[theirs]);
        let config = dir.join(".git/config");
        let text = std::fs::read_to_string(&config).unwrap() + "[merge]\n\tdefault\n";
        std::fs::write(&config, text).unwrap();
        assert_eq!(matches!(run_oracle(&dir, &o, &t), Oracle::Failed(..)), refused, "{name}: Git");
        let repo = git2::Repository::open(&dir).unwrap();
        let id = |text: &str| common::oid(text);
        for route in [Route::Changed, Route::Whole] {
            match compute_by(&repo, None, id(&o), id(&t), route).unwrap() {
                Err(refusal) => assert!(refused && refusal.reason == "merge driver", "{name}, {route:?}: {refusal}"),
                Ok(computed) => {
                    assert!(!refused, "{name}, {route:?}: answered");
                    judge(&run_oracle(&dir, &o, &t), &dir, &repo, computed).unwrap();
                }
            }
        }
    }
}

/// With two merge bases Git merges the bases first, and asks the driver there too.
#[test]
fn a_custom_driver_is_met_in_the_merge_of_two_bases() {
    let line = |text: &str, from: &str| text.replace(from, &from.to_uppercase());
    // (name, the file each of the two bases edits, the file each side edits afterwards, whether Git asks the driver)
    for (name, bases, tips, refused) in [
        ("bases", ["f.txt", "f.txt"], ["k.txt", "l.txt"], true),
        ("tips", ["k.txt", "l.txt"], ["f.txt", "f.txt"], true),
        ("apart", ["k.txt", "l.txt"], ["f.txt", "g.txt"], false),
        ("one base and one side", ["f.txt", "l.txt"], ["f.txt", "g.txt"], false),
        ("the other base and one side", ["k.txt", "f.txt"], ["f.txt", "g.txt"], false),
    ] {
        let sandbox = Sandbox::new(&format!("driver_cross_{}", name.replace(' ', "_")));
        let dir = sandbox.path("r");
        std::fs::create_dir_all(&dir).unwrap();
        git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
        for file in ["f.txt", "g.txt", "k.txt", "l.txt"] {
            write(&dir, file, LINES);
        }
        let mut when = T0;
        let mut save = |message: &str| {
            when += 60;
            git_ok(&dir, &["add", "-A"]);
            git_dated_ok(&dir, when, &["commit", "-q", "-m", message]);
        };
        let edit = |file: &str, from: &str| write(&dir, file, &line(&read(&dir, file), from));
        save("base");
        git_ok(&dir, &["branch", "other"]);
        edit(bases[0], "alpha one");
        save("first");
        git_ok(&dir, &["switch", "-q", "other"]);
        edit(bases[1], "theta eight");
        save("second");
        git_dated_ok(&dir, T0 + 1000, &["merge", "-q", "--no-edit", "main"]);
        git_ok(&dir, &["switch", "-q", "main"]);
        git_dated_ok(&dir, T0 + 1010, &["merge", "-q", "--no-edit", "other^1"]);
        edit(tips[0], "gamma three");
        save("ours");
        git_ok(&dir, &["switch", "-q", "other"]);
        edit(tips[1], "zeta six");
        save("theirs");
        assert_eq!(git_ok(&dir, &["merge-base", "--all", "main", "other"]).lines().count(), 2, "{name}");
        assert!(answer(&dir, "main", "other").is_ok(), "{name}: without a driver");
        // the driver leaves a mark in the repository, whatever becomes of its result
        set_config(&dir, "merge.mine.driver", "echo DRIVER > \"$GIT_DIR/asked\"; exit 0");
        set_config(&dir, "merge.default", "mine");
        let mark = dir.join(".git/asked");
        let out = git_try_env(
            &dir,
            &[base_variables(), vec![("GIT_DIR".into(), dir.join(".git").to_string_lossy().into_owned())]].concat(),
            &["merge-tree", "--write-tree", "main", "other"],
        );
        assert_eq!(mark.exists(), refused, "{name}: whether Git asks the driver: {}", out.text());
        let got = answer(&dir, "main", "other");
        if refused {
            assert_eq!(got, Err("merge driver".to_string()), "{name}");
        } else {
            assert!(got.is_ok(), "{name}: {got:?}");
        }
    }
}

/// So many files deleted and added on one side that the engine does not look for the pairs that moved: a move the other
/// side met must not be answered without Git's layout of it.
#[test]
fn a_move_among_too_many_to_pair_is_answered_like_git_or_refused() {
    let names = |folder: &str| (0..60).map(|n| format!("{folder}/f{n}.txt")).collect::<Vec<_>>();
    let (old, new) = (names("old"), names("new"));
    let text = |n: usize| LINES.replace("beta", &format!("beta of file {n}"));
    let texts: Vec<String> = (0..60).map(text).collect();
    let mut base: Vec<(&str, &str)> = old.iter().zip(&texts).map(|(p, t)| (p.as_str(), t.as_str())).collect();
    base.push(("k.txt", "k\n"));
    let (ours_edit, theirs_edit) =
        (texts[7].replace("zeta six", "zeta ours"), texts[7].replace("zeta six", "zeta theirs"));
    let far_edit = texts[7].replace("alpha one", "alpha theirs");
    let mut ours: Vec<(&str, Option<&str>)> = old.iter().map(|p| (p.as_str(), None)).collect();
    ours.extend(new.iter().zip(&texts).map(|(p, t)| (p.as_str(), Some(t.as_str()))));
    ours.push(("new/f7.txt", Some(&ours_edit)));
    let mut wrong = Vec::new();
    for (name, theirs, may_refuse) in [
        ("conflicting", ("old/f7.txt", Some(theirs_edit.as_str())), true),
        ("clean", ("old/f7.txt", Some(far_edit.as_str())), true),
        ("deleted", ("old/f7.txt", None), true),
        ("untouched", ("k.txt", Some("k 2\n")), false),
    ] {
        let (_sandbox, dir, o, t) = history(&format!("many_{name}"), &base, &ours, &[theirs]);
        match std::panic::catch_unwind(|| answer(&dir, &o, &t)) {
            Ok(Ok(_)) => {}
            Ok(Err(reason)) if may_refuse => println!("{name}: refused, {reason}"),
            Ok(Err(reason)) => wrong.push(format!("{name}: refused, {reason}")),
            Err(_) => wrong.push(format!("{name}: differs from Git")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
