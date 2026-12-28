//! Merges whose merge base is made of several commits (at one level or more), and the shapes near them that libgit2 answers
//! in another way than Git: a file both sides add with different modes, a file against a folder, a mode of an early Git.
//! Each case ends as with Git: the files, the index with its stages, the state files and what is said. Or it is refused by
//! name with nothing changed.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use git2::{ObjectType, Oid, Repository};
use std::path::{Path, PathBuf};
use support::merges::{act, state};
use support::*;

/// A path and its text, with the mode (`755`, `664`) before a `:` when it is not 100644.
type Files<'a> = Vec<(&'a str, String)>;

fn raw_tree(repo: &Repository, files: &[(&str, &str, &str)]) -> Oid {
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut folders: std::collections::BTreeMap<&str, Vec<(&str, &str, &str)>> = Default::default();
    let mut put = |mode: &str, name: &str, id: Oid| {
        let mut line = format!("{mode} {name}\0").into_bytes();
        line.extend_from_slice(id.as_bytes());
        entries.push((if mode == "40000" { format!("{name}/") } else { name.to_string() }, line));
    };
    for (mode, path, text) in files {
        match path.split_once('/') {
            Some((folder, rest)) => folders.entry(folder).or_default().push((mode, rest, text)),
            None => put(mode, path, repo.blob(text.as_bytes()).unwrap()),
        }
    }
    for (folder, files) in folders {
        put("40000", folder, raw_tree(repo, &files));
    }
    entries.sort();
    let bytes: Vec<u8> = entries.into_iter().flat_map(|(_, line)| line).collect();
    repo.odb().unwrap().write(ObjectType::Tree, &bytes).unwrap()
}

/// A commit of `files` (and `k`, which is in every one) on `parents`.
fn commit(repo: &Repository, files: &Files<'_>, parents: &[Oid], when: i64) -> Oid {
    let mut all = vec![("100644", "k", "k\n")];
    for (path, text) in files {
        all.push(match path.split_once(':') {
            Some(("755", path)) => ("100755", path, text.as_str()),
            Some(("664", path)) => ("100664", path, text.as_str()),
            _ => ("100644", path, text.as_str()),
        });
    }
    let tree = repo.find_tree(raw_tree(repo, &all)).unwrap();
    let who = git2::Signature::new(AUTHOR.0, AUTHOR.1, &git2::Time::new(T0 + when, 0)).unwrap();
    let parents: Vec<_> = parents.iter().map(|id| repo.find_commit(*id).unwrap()).collect();
    repo.commit(None, &who, &who, "c\n", &tree, &parents.iter().collect::<Vec<_>>()).unwrap()
}

/// Two copies of a history: `make` answers the tips of `main` and `side`.
fn pair_of(sb: &Sandbox, make: impl Fn(&Repository) -> (Oid, Oid)) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        let repo = Repository::open(d).unwrap();
        let (main, side) = make(&repo);
        git_ok(d, &["update-ref", "refs/heads/side", &side.to_string()]);
        git_ok(d, &["update-ref", "refs/heads/main", &main.to_string()]);
        git_ok(d, &["reset", "-q", "--hard"]);
    });
    pair
}

/// One merge base, `ours` and `theirs` on it.
fn plain(repo: &Repository, base: &Files<'_>, ours: &Files<'_>, theirs: &Files<'_>) -> (Oid, Oid) {
    let base = commit(repo, base, &[], 0);
    (commit(repo, ours, &[base], 2), commit(repo, theirs, &[base], 1))
}

/// Both sides merged the commits `bases`, each its own way.
fn crossed(repo: &Repository, bases: [Oid; 2], ours: &Files<'_>, theirs: &Files<'_>, when: i64) -> (Oid, Oid) {
    let [a, b] = bases;
    (commit(repo, ours, &[a, b], when), commit(repo, theirs, &[b, a], when + 1))
}

fn files<'a>(list: &[(&'a str, &str)]) -> Files<'a> {
    list.iter().map(|(path, text)| (*path, text.to_string())).collect()
}

/// Ten lines, those at the numbers given replaced.
fn ten(edits: &[(usize, &str)]) -> String {
    (0..10)
        .map(|n| match edits.iter().find(|(at, _)| *at == n) {
            Some((_, text)) => format!("{text}\n"),
            None => format!("line {n} of the file\n"),
        })
        .collect()
}

/// The rule that refuses the merge of `side` into `main`, if one does.
fn refusal(pair: &Pair) -> Option<&'static str> {
    let repo = Repository::open(&pair.native).unwrap();
    let id = |name: &str| repo.revparse_single(name).unwrap().id();
    sgd_core::native_write::merge_compute::compute(&repo, id("main"), id("side")).unwrap().err().map(|r| r.reason)
}

/// Git makes a conflict of a file both sides add when only one of them adds it as a program, whatever is in it.
#[cfg(unix)]
#[test]
fn a_file_both_sides_add_with_two_modes_is_gits_conflict() {
    for (a, b) in [("f\n", "f\n"), ("", "f\n"), ("f\n", ""), ("a\nb\n", "a\nc\n")] {
        for (our_mode, their_mode) in [("d/f", "755:d/f"), ("755:d/f", "d/f")] {
            for rule in ["", "* merge=union\n", "* -merge\n"] {
                for way in ["merge", "two bases", "pick"] {
                    let case = format!("{a:?} and {b:?}, {our_mode}, {rule:?}, {way}");
                    let sb = Sandbox::new("merge_two_modes");
                    let pair = pair_of(&sb, |repo| {
                        let more = |list: &[(&'static str, &str)]| {
                            let mut all = files(list);
                            all.push((".gitattributes", rule.to_string()));
                            all
                        };
                        let (ours, theirs) = (more(&[(our_mode, a), ("o", "o\n")]), more(&[(their_mode, b)]));
                        if way != "two bases" {
                            return plain(repo, &more(&[]), &ours, &theirs);
                        }
                        let (x, y) = plain(repo, &more(&[]), &more(&[("p", "p\n")]), &more(&[("q", "q\n")]));
                        let both = |mut side: Files<'static>| {
                            side.extend(files(&[("p", "p\n"), ("q", "q\n")]));
                            side
                        };
                        crossed(repo, [x, y], &both(ours), &both(theirs), 5)
                    });
                    assert_eq!(act(&pair, way == "pick"), Ok(false), "{case}");
                    let stages = git_ok(&pair.git, &["ls-files", "-u"]);
                    let repo = Repository::open(&pair.native).unwrap();
                    let id = |name: &str| repo.revparse_single(name).unwrap().id();
                    let computed =
                        sgd_core::native_write::merge_compute::compute(&repo, id("main"), id("side")).unwrap();
                    assert!(!computed.is_ok_and(|computed| computed.is_clean()), "{case}: computed as clean");
                    assert_eq!(stages.lines().count(), 2, "fixture: Git has a conflict, {case}: {stages}");
                }
            }
        }
    }
}

/// The same for a stash that holds the file: the conflict is written as the command route does it.
#[cfg(unix)]
#[test]
fn a_stash_with_a_file_added_with_another_mode_is_gits_conflict() {
    let modes = [("f", "755:f"), ("755:f", "f")];
    for ((stashed, added), (a, b)) in
        modes.iter().flat_map(|modes| [("f\n", "f\n"), ("", "f\n"), ("f\n", "")].map(|texts| (*modes, texts)))
    {
        let sb = Sandbox::new("stash_two_modes");
        let pair = pair_of(&sb, |repo| {
            let base = commit(repo, &files(&[]), &[], 0);
            (commit(repo, &files(&[(added, a)]), &[base], 1), commit(repo, &files(&[(stashed, b)]), &[base], 2))
        });
        pair.both(|d| {
            git_ok(d, &["switch", "-q", "--detach", "main~"]);
            git_ok(d, &["restore", "--source=side", "--staged", "--worktree", "f"]);
            git_dated_ok(d, T0 + 5, &["stash", "push", "-q"]);
            git_ok(d, &["switch", "-q", "main"]);
        });
        let apply = |engine: sgd_core::Git, at: sgd_core::RepositoryLocation| {
            let stash = engine.stashes(&at).unwrap().remove(0);
            engine.apply_stash(&at, &stash, false, &sgd_core::Cancel::new()).unwrap()
        };
        let mut variables = base_variables();
        variables.extend(dated(T0 + 9));
        let command = sgd_core::Git::with_environment(common::git_executable(), variables);
        let by_git = apply(command, location(&pair.git));
        assert!(by_git.has_conflicts(), "fixture: Git has a conflict");
        assert_eq!(apply(native_dated(T0 + 9), pair.location()), by_git, "{stashed}, {a:?}, {b:?}");
        assert_eq!(state(&pair.git), state(&pair.native), "{stashed}, {a:?}, {b:?}");
    }
}

/// The merge bases have two merge bases themselves, and those conflict: Git goes on with its own text for that.
#[test]
fn bases_whose_own_bases_conflict_are_as_git_or_refused() {
    let old = Some(ten(&[]));
    let (one, two, eight) = (Some(ten(&[(1, "one")])), Some(ten(&[(1, "two")])), Some(ten(&[(8, "eight")])));
    let all = Some(ten(&[(1, "one"), (8, "eight")]));
    let mut refused = std::collections::BTreeMap::<&str, usize>::new();
    // (the two commits at the bottom, the two bases made of them, ours and theirs)
    type Way<'a> = [&'a Option<String>; 6];
    let ways: [(&str, Way<'_>, bool); 6] = [
        ("deleted and edited", [&None, &one, &None, &one, &one, &eight], true),
        ("edited and deleted", [&one, &None, &one, &None, &eight, &one], true),
        ("two edits of a line", [&one, &two, &one, &two, &all, &one], false),
        ("two edits, settled alike", [&one, &two, &one, &one, &all, &one], false),
        ("no conflict", [&one, &eight, &all, &all, &all, &one], false),
        ("nothing changed", [&old, &old, &old, &old, &one, &eight], false),
    ];
    for (what, [c1, c2, b1, b2, ours, theirs], must_refuse) in ways {
        let sb = Sandbox::new("merge_deep_bases");
        let pair = pair_of(&sb, |repo| {
            let with = |f: &Option<String>, marks: &[&'static str]| -> Files<'static> {
                let marks = marks.iter().map(|name| (*name, format!("{name}\n")));
                f.iter().map(|text| ("f", text.clone())).chain(marks).collect()
            };
            let (x, y) = plain(repo, &with(&old, &[]), &with(c1, &["m1"]), &with(c2, &["m2"]));
            let bases = crossed(repo, [x, y], &with(b1, &["m1", "m2", "m3"]), &with(b2, &["m1", "m2", "m4"]), 5);
            let marks = ["m1", "m2", "m3", "m4"];
            crossed(repo, [bases.0, bases.1], &with(ours, &marks), &with(theirs, &marks), 10)
        });
        assert_eq!(git_ok(&pair.git, &["merge-base", "--all", "main", "side"]).lines().count(), 2, "fixture");
        if let Some(reason) = refusal(&pair) {
            *refused.entry(reason).or_default() += 1;
        }
        assert_eq!(act(&pair, false), Ok(must_refuse), "{what}");
    }
    println!("EVIDENCE|bases of the bases|refused by name: {refused:?}");
    assert_eq!(refused, [("criss-cross: bases conflict", 2)].into());
}

/// The text of two merge bases conflicts, and Git goes on with its markers in it: longer by two a level, named `Temporary
/// merge branch 1` and `2`, in the conflict style that is set, with the base below named by its id or as merged. What the
/// person then gets is as Git's, whether the merge asked for is clean or not.
#[test]
fn bases_whose_text_conflicts_go_on_with_gits_markers() {
    let at = |edits: &[(usize, &str)]| ten(edits);
    let marked = "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side";
    let long = "<<<<<<<<< Temporary merge branch 1\nx\n=========\ny\n>>>>>>>>> Temporary merge branch 2";
    let (one, two) = (at(&[(1, "one")]), at(&[(1, "two")]));
    // two merge bases, ours and theirs, and whether those conflict as well
    let ways: Vec<(&str, [String; 4], bool)> = vec![
        ("settled to one of them", [one.clone(), two.clone(), at(&[(1, "one"), (8, "eight")]), one.clone()], false),
        ("settled anew alike", [one.clone(), two.clone(), at(&[(1, "new"), (8, "eight")]), at(&[(1, "new")])], false),
        ("settled apart", [one.clone(), two.clone(), at(&[(1, "x")]), at(&[(1, "y")])], true),
        ("each its own", [one.clone(), two.clone(), one.clone(), two.clone()], true),
        ("lines like markers", [at(&[(1, marked)]), at(&[(1, long)]), at(&[(1, marked)]), at(&[(1, "y")])], true),
        ("markers left in", [one.clone(), two.clone(), at(&[(1, long)]), at(&[(1, marked)])], true),
        ("no last newline", ["a\nb".into(), "a\nc".into(), "a\nd".into(), "a\ne".into()], true),
        ("one side empty", [one.clone(), String::new(), two.clone(), at(&[(2, "z")])], true),
    ];
    let mut conflicts = 0;
    for style in ["", "diff3", "zdiff3"] {
        for (what, texts, conflict) in &ways {
            // how many levels of merge bases conflict; `added`: the bases have no file below them
            for (levels, added) in [(1, false), (1, true), (2, false), (2, true)] {
                for flip in [false, true] {
                    let sb = Sandbox::new("merge_marked_bases");
                    let pair = pair_of(&sb, |repo| {
                        let with = |text: &str| files(&[("d/f", text)]);
                        let below = if added { Files::new() } else { with(&ten(&[])) };
                        let [b1, b2, ours, theirs] = texts.each_ref().map(|text| with(text));
                        let (ours, theirs) = if flip { (theirs, ours) } else { (ours, theirs) };
                        let mut bases = plain(repo, &below, &b1, &b2);
                        if levels == 2 {
                            let deeper = [ten(&[(1, "deep")]), ten(&[(1, "deeper")])].map(|text| with(&text));
                            bases = crossed(repo, [bases.0, bases.1], &deeper[0], &deeper[1], 5);
                        }
                        crossed(repo, [bases.0, bases.1], &ours, &theirs, 10)
                    });
                    if !style.is_empty() {
                        pair.both(|d| {
                            git_ok(d, &["config", "merge.conflictstyle", style]);
                        });
                    }
                    let case = format!("{what}, {style:?}, {levels} levels, added {added}, flipped {flip}");
                    let done = act(&pair, false);
                    let base = git_ok(&pair.git, &["ls-files", "-u"]);
                    let settled = levels == 2 && *what != "settled apart";
                    // (without a file below them, an empty side of the bases merges cleanly)
                    let empty_added = added && *what == "one side empty";
                    if !settled && !empty_added {
                        assert_eq!(!base.is_empty(), *conflict, "fixture: {case}");
                    }
                    if let (false, Some(line)) = (empty_added, base.lines().find(|line| line.contains(" 1\t"))) {
                        let base = git_ok(&pair.git, &["cat-file", "blob", line.split(' ').nth(1).unwrap()]);
                        assert!(base.contains("<<<<<<<<< Temporary merge branch 1\n"), "fixture: {case}: {base}");
                        if levels == 2 && style == "diff3" && !added && *what == "settled apart" {
                            let deep = "<<<<<<<<<<< Temporary merge branch 1\n";
                            assert!(base.contains(deep), "fixture: {case}: {base}");
                            assert!(base.contains("||||||||| merged common ancestors\n"), "fixture: {case}: {base}");
                        }
                    }
                    conflicts += usize::from(!base.is_empty());
                    assert_eq!(done, Ok(false), "{case}");
                }
            }
        }
    }
    println!("EVIDENCE|bases whose text conflicts|{conflicts} of 192 merges conflict");
}

/// Between two merge bases conflicts something that Git settles by a rule of its own: refused by name.
#[test]
fn bases_that_conflict_otherwise_are_refused() {
    let text = |line: &str| ten(&[(1, line)]);
    for (what, rule, [base, b1, b2]) in [
        ("deleted", "", [Some(ten(&[])), None, Some(text("two"))]),
        ("binary", "", [Some("\0a".into()), Some("\0b".into()), Some("\0c".into())]),
        ("not merged as text", "* -merge\n", [Some(ten(&[])), Some(text("one")), Some(text("two"))]),
        ("marker size", "* conflict-marker-size=20\n", [Some(ten(&[])), Some(text("one")), Some(text("two"))]),
    ] {
        let sb = Sandbox::new("merge_other_bases");
        let pair = pair_of(&sb, |repo| {
            let with = |text: &Option<String>, mark: &str| -> Files<'static> {
                let file = text.iter().map(|text| ("f", text.clone()));
                file.chain([(".gitattributes", rule.to_string()), ("m", mark.to_string())]).collect()
            };
            let bases = plain(repo, &with(&base, "0"), &with(&b1, "0"), &with(&b2, "0"));
            let (ours, theirs) = (with(&Some(text("two")), "1"), with(&Some(text("two")), "0"));
            crossed(repo, [bases.0, bases.1], &ours, &theirs, 5)
        });
        assert_eq!(refusal(&pair), Some("criss-cross: bases conflict"), "{what}");
        assert_eq!(act(&pair, false), Ok(true), "{what}");
    }
}

/// One of two merge bases moved a file and changed about half of it, the other edited it: whether that is a move is asked
/// for the merge of the bases as for any other.
#[test]
fn a_move_near_the_threshold_between_two_bases_is_as_git_or_refused() {
    let mut refused = std::collections::BTreeMap::<&str, usize>::new();
    let mut cases = 0;
    let line = |kept: usize, n: usize| match n < kept {
        true => format!("line number {n}\n"),
        false => format!("something else {n}\n"),
    };
    let text = |kept: usize| (0..10).map(|n| line(kept, n)).collect::<String>();
    let edited = |text: &str| text.replace("line number 0\n", "edited\n");
    for kept in 3..=7 {
        let (old, new) = (text(10), text(kept));
        let sides: [Files<'_>; 5] = [
            files(&[("x", &edited(&old)), ("y", &new)]),
            files(&[("x", &edited(&old)), ("y", &edited(&new))]),
            files(&[("y", &edited(&new))]),
            files(&[("x", &edited(&old))]),
            files(&[]),
        ];
        for (at, ours) in sides.iter().enumerate() {
            for (to, theirs) in sides.iter().enumerate() {
                if at == to {
                    continue;
                }
                let sb = Sandbox::new("merge_bases_rename");
                let pair = pair_of(&sb, |repo| {
                    let base = |name: &'static str, text: &str| files(&[(name, text)]);
                    let (a, b) = plain(repo, &base("x", &old), &base("y", &new), &base("x", &edited(&old)));
                    crossed(repo, [a, b], ours, theirs, 5)
                });
                cases += 1;
                match act(&pair, false) {
                    Ok(true) => *refused.entry(refusal(&pair).unwrap_or("a conflict")).or_default() += 1,
                    Ok(false) => {}
                    Err(difference) => panic!("{kept} lines kept, sides {at} and {to}: {difference}"),
                }
            }
        }
    }
    println!("EVIDENCE|a move between two bases|{cases} cases, refused by name: {refused:?}");
}

/// `ident` set only in the working folder's attributes file is read by Git's renormalizing merge.
#[test]
fn renormalize_with_ident_or_a_filter_outside_the_commits_is_as_git_or_refused() {
    // (whether it is refused for a rule in the working folder, and for one in `info/attributes`, where any mention counts)
    for (rule, on_disk, in_info) in [
        ("f ident\n", true, true),
        ("[attr]mine ident\nf mine\n", true, true),
        ("f filter=none\n", true, true),
        ("f -ident\n", false, true),
        ("g ident\n", false, true),
        ("f ident=x\n", false, false),
        ("f filter\n", false, true),
        ("f working-tree-encoding=\n", false, false),
        ("f working-tree-encoding=UTF-8\n", false, false),
        ("f working-tree-encoding=UTF-16\n", true, true),
    ] {
        for place in ["disk", "info"] {
            for pick in [false, true] {
                let sb = Sandbox::new("merge_renormalize_disk");
                let pair = pair_of(&sb, |repo| {
                    let text = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n{last}\n");
                    let side = |first: &str, last: &str| files(&[("f", &text(first, last))]);
                    plain(repo, &side("$Id: 1 $", "7"), &side("$Id: 1 $", "ours"), &side("$Id: 2 $", "7"))
                });
                pair.both(|d| {
                    git_ok(d, &["config", "merge.renormalize", "true"]);
                    let file =
                        if place == "disk" { d.join(".gitattributes") } else { git_dir(d).join("info/attributes") };
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(file, rule).unwrap();
                });
                let expected = if place == "info" { in_info } else { on_disk };
                assert_eq!(act(&pair, pick), Ok(expected), "{rule:?}, {place}, pick {pick}");
            }
        }
    }
}

/// Our side deleted, added or changed the attributes file: with `merge.renormalize` Git still writes the merged file by the
/// rule of a file that our side deleted.
#[test]
fn renormalize_with_our_own_attributes_file_deleted_added_or_changed_is_as_git_or_refused() {
    let mut wrong = Vec::new();
    for autocrlf in [false, true] {
        for rule in ["f eol=crlf\n", "f -text\n", "f text\n"] {
            for name in [".gitattributes", "d/.gitattributes"] {
                for change in ["deleted", "added", "changed"] {
                    for pick in [false, true] {
                        let sb = Sandbox::new("merge_renormalize_ours");
                        let pair = pair_of(&sb, |repo| {
                            let path = if name == ".gitattributes" { "f" } else { "d/f" };
                            let side = |rule: Option<&str>, edits: &[(usize, &'static str)]| {
                                let mut all: Files<'static> = vec![(path, ten(edits))];
                                all.extend(rule.map(|rule| (name, rule.to_string())));
                                all
                            };
                            let (old, new) = match change {
                                "deleted" => (Some(rule), None),
                                "added" => (None, Some(rule)),
                                _ => (Some(rule), Some("f eol=lf\n")),
                            };
                            plain(repo, &side(old, &[]), &side(new, &[(1, "ours")]), &side(old, &[(8, "theirs")]))
                        });
                        pair.both(|d| {
                            git_ok(d, &["config", "merge.renormalize", "true"]);
                            if autocrlf {
                                git_ok(d, &["config", "core.autocrlf", "true"]);
                            }
                        });
                        let answer = act(&pair, pick);
                        if answer != Ok(change == "deleted") {
                            wrong.push(format!("{autocrlf}, {rule:?}, {name} {change}, pick {pick}: {answer:?}"));
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} of 72:\n{}", wrong.len(), wrong.join("\n"));
}

/// One side changed only the line ends of a file, or the text of an `$Id$`, and the other deleted it: nothing is left of
/// the change once both are converted, so Git deletes the file.
#[test]
fn renormalize_with_a_change_of_line_ends_beside_a_deletion_is_as_git_or_refused() {
    for flip in [false, true] {
        for pick in [false, true] {
            let sb = Sandbox::new("merge_renormalize_deleted");
            let rule = (".gitattributes", "* text=auto\n");
            let pair = pair_of(&sb, |repo| {
                let (kept, gone) = (files(&[rule, ("f", "1\r\n2\r\n"), ("a", "a\n")]), files(&[rule, ("b", "b\n")]));
                let (ours, theirs) = if flip { (gone, kept) } else { (kept, gone) };
                plain(repo, &files(&[rule, ("f", "1\n2\n")]), &ours, &theirs)
            });
            pair.both(|d| {
                git_ok(d, &["config", "merge.renormalize", "true"]);
            });
            assert_eq!(act(&pair, pick), Ok(true), "{flip}, pick {pick}");
        }
    }
}

/// One side adds the file `f`, the other the folder `f`, with a name that sorts between the two: with one base or two.
#[test]
fn a_file_against_a_folder_with_a_name_between_is_as_git_or_refused() {
    let mut refused = 0;
    for between in ["f-", "f.txt", "f+/x", "g"] {
        for way in ["merge", "two bases", "pick"] {
            for flip in [false, true] {
                let sb = Sandbox::new("merge_file_folder");
                let pair = pair_of(&sb, |repo| {
                    let shared: &[(&'static str, &str)] =
                        if way == "two bases" { &[("p", "p\n"), ("q", "q\n")] } else { &[] };
                    let file = files(&[&[("f", "x\n"), (between, "y\n")], shared].concat());
                    let folder = files(&[&[("f/a", "z\n")], shared].concat());
                    let (ours, theirs) = if flip { (folder, file) } else { (file, folder) };
                    if way != "two bases" {
                        return plain(repo, &files(&[]), &ours, &theirs);
                    }
                    let (a, b) = plain(repo, &files(&[]), &files(&[("p", "p\n")]), &files(&[("q", "q\n")]));
                    crossed(repo, [a, b], &ours, &theirs, 5)
                });
                let case = format!("{between}, {way}, {flip}");
                let trees = |d: &Path| {
                    git_ok(d, &["cat-file", "--batch-all-objects", "--batch-check=%(objecttype) %(objectname)"])
                };
                let known = trees(&pair.native);
                let answer = act(&pair, way == "pick");
                assert!(answer.is_ok(), "{case}: {answer:?}");
                if answer == Ok(true) {
                    refused += 1;
                    // (the tree of two bases that merge is a real one)
                    let made: Vec<String> =
                        trees(&pair.native).lines().filter(|line| !known.contains(*line)).map(String::from).collect();
                    assert!(made.len() <= usize::from(way == "two bases"), "{case}: left {made:?}");
                    git_ok(&pair.native, &["fsck", "--strict"]);
                }
            }
        }
    }
    println!("EVIDENCE|file against folder|24 cases, {refused} refused by name");
}

/// A folder with the mode an early Git wrote for a file: kept as it is where Git keeps it, so the tree has Git's id.
#[test]
fn a_mode_of_an_early_git_is_kept_as_git_keeps_it_or_refused() {
    let mut refused = Vec::new();
    for edited in ["a", "old/e", "old/f"] {
        for way in ["merge", "moved", "two bases", "pick"] {
            let sb = Sandbox::new("merge_early_modes");
            let pair = pair_of(&sb, |repo| {
                let side = |a: &str, e: &str, f: &str, name: &'static str, marks: &[(&'static str, &str)]| {
                    let mut all = files(&[("a", a), ("664:old/e", e), ("664:old/f", f), ("664:still/g", "g\n")]);
                    all.push((name, ten(&[])));
                    all.extend(files(marks));
                    all
                };
                let theirs = |marks: &[(&'static str, &str)]| {
                    let text = |path: &str, old: &'static str| if path == edited { "theirs\n" } else { old };
                    let name = if way == "moved" { "there" } else { "here" };
                    side(text("a", "a\n"), text("old/e", "e\n"), text("old/f", "f\n"), name, marks)
                };
                let same = |marks: &[(&'static str, &str)]| side("a\n", "e\n", "f\n", "here", marks);
                if way != "two bases" {
                    return plain(repo, &same(&[]), &same(&[("o", "o\n")]), &theirs(&[]));
                }
                let (x, y) = plain(repo, &same(&[]), &same(&[("p", "p\n")]), &same(&[("q", "q\n")]));
                let marks = [("p", "p\n"), ("q", "q\n")];
                crossed(repo, [x, y], &same(&[marks[0], marks[1], ("o", "o\n")]), &theirs(&marks), 5)
            });
            let case = format!("{edited}, {way}");
            let before = state(&pair.native);
            let mut args = vec!["merge-tree", "--write-tree"];
            if way == "pick" {
                args.push("--merge-base=side~");
            }
            args.extend(["main", "side"]);
            let gits_tree = git_ok(&pair.git, &args).trim().to_string();
            let repo = Repository::open(&pair.native).unwrap();
            let id = |name: &str| repo.revparse_single(name).unwrap().id();
            use sgd_core::native_write::merge_compute::{compute, compute_with_base};
            let computed = match way {
                "pick" => compute_with_base(&repo, id("side~"), id("main"), id("side")).unwrap(),
                _ => compute(&repo, id("main"), id("side")).unwrap(),
            };
            let answered = computed.is_ok();
            if let Ok(computed) = computed {
                assert_eq!(computed.write_tree(&repo).unwrap().to_string(), gits_tree, "{case}");
            } else {
                refused.push((edited, way));
            }
            // What `git merge` commits has the same files, but it writes the usual mode for a folder whose tree its index
            // does not remember; the engine commits the tree of `git merge-tree`
            let done = act(&pair, way == "pick");
            if answered {
                assert_ne!(done, Ok(true), "{case}");
                let files = |d: &Path| git_ok(d, &["ls-tree", "-r", "HEAD"]) + &git_ok(d, &["status", "--porcelain"]);
                assert_eq!(files(&pair.git), files(&pair.native), "{case}: {done:?}");
                assert_eq!(git_ok(&pair.native, &["rev-parse", "HEAD^{tree}"]).trim(), gits_tree, "{case}");
            } else {
                assert_eq!((done, before), (Ok(true), state(&pair.native)), "{case}");
            }
        }
    }
    println!("EVIDENCE|modes of an early Git|12 cases, refused by name: {refused:?}");
    // the merge built from the changed folders does it; libgit2's, for a moved file, does not
    assert!(refused.iter().all(|(_, way)| *way == "moved"), "{refused:?}");
}

/// Both sides changed the same line, and one or both of them the mode as well: the conflict is about the text alone.
#[cfg(unix)]
#[test]
fn a_conflict_in_a_file_whose_mode_changed_is_gits() {
    let (ours, theirs) = (ten(&[(3, "ours")]), ten(&[(3, "theirs")]));
    for (base_mode, our_mode, their_mode) in [
        ("f", "755:f", "f"),
        ("f", "f", "755:f"),
        ("f", "755:f", "755:f"),
        ("755:f", "f", "755:f"),
        ("755:f", "755:f", "f"),
    ] {
        for rule in ["", "* -merge\n"] {
            for pick in [false, true] {
                let sb = Sandbox::new("merge_mode_conflict");
                let pair = pair_of(&sb, |repo| {
                    let side = |mode: &'static str, text: &str| files(&[(mode, text), (".gitattributes", rule)]);
                    plain(repo, &side(base_mode, &ten(&[])), &side(our_mode, &ours), &side(their_mode, &theirs))
                });
                let case = format!("{base_mode}, {our_mode}, {their_mode}, {rule:?}, pick {pick}");
                assert_eq!(act(&pair, pick), Ok(false), "{case}");
                assert_eq!(git_ok(&pair.git, &["ls-files", "-u"]).lines().count(), 3, "fixture: {case}");
            }
        }
    }
}

/// Two merge bases of one date, joined by `merge=union`: the text shows which of them Git took first, and that is not
/// libgit2's order. With a commit-graph Git walks in another order: refused, unless both give the same.
#[test]
fn bases_of_one_date_are_merged_in_gits_order_or_refused() {
    for by_attribute in [true, false] {
        for graph in [false, true] {
            for flip in [false, true] {
                // what the third tip makes of it: its text does not follow either order, or the bases do not meet
                for apart in [false, true] {
                    let sb = Sandbox::new("merge_tied_bases");
                    let pair = pair_of(&sb, |repo| {
                        let side = |text: &str| {
                            let rule = if by_attribute { "* merge=union\n" } else { "" };
                            files(&[("f", text), (".gitattributes", rule)])
                        };
                        let (first, second, both, back) = match apart {
                            false => ("0\na\n", "0\nb\n", "0\na\nb\n", "0\nb\na\n"),
                            true => ("a\n0\n", "0\nb\n", "a\n0\nb\n", "a\n0\nb\n"),
                        };
                        let z = commit(repo, &side("0\n"), &[], 0);
                        let (a, b) = (commit(repo, &side(first), &[z], 0), commit(repo, &side(second), &[z], 0));
                        let m3 = commit(repo, &side(both), &[a, b], 0);
                        let m4 = commit(repo, &side(back), &[b, a], 0);
                        let m5 = commit(repo, &side(back), &[b, m4], 0);
                        if flip { (m5, m3) } else { (m3, m5) }
                    });
                    pair.both(|d| {
                        if !by_attribute {
                            git_ok(d, &["config", "merge.default", "union"]);
                        }
                        if graph {
                            git_ok(d, &["commit-graph", "write", "--reachable"]);
                        }
                    });
                    let case = format!("attribute {by_attribute}, graph {graph}, flip {flip}, apart {apart}");
                    assert_eq!(
                        git_ok(&pair.git, &["merge-base", "--all", "main", "side"]).lines().count(),
                        2,
                        "{case}"
                    );
                    let reason = refusal(&pair);
                    let refused = graph && !apart;
                    assert_eq!(act(&pair, false), Ok(refused), "{case}");
                    assert_eq!(reason, refused.then_some("criss-cross: order of the bases"), "{case}");
                }
            }
        }
    }
}

/// Three merge bases of one date, which have two of one date themselves: the text shows the order at both levels, also for
/// the commit Git makes in memory of the first two. The tips name the bases in each order.
#[test]
fn three_bases_of_one_date_with_bases_of_one_date_are_merged_in_gits_order() {
    let orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let mut trees = std::collections::BTreeSet::new();
    for (n, ours) in orders.iter().enumerate() {
        for theirs in [orders[(n + 1) % 6], orders[(n + 2) % 6]] {
            let sb = Sandbox::new("merge_three_tied");
            let pair = pair_of(&sb, |repo| {
                let side = |lines: &[&str]| -> Files<'_> {
                    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
                    vec![("f", text), (".gitattributes", "* merge=union\n".to_string())]
                };
                let root = commit(repo, &side(&["0"]), &[], 0);
                let p = commit(repo, &side(&["0", "p"]), &[root], 0);
                let q = commit(repo, &side(&["0", "q"]), &[root], 0);
                let bases = [
                    commit(repo, &side(&["0", "p", "q", "a"]), &[p, q], 0),
                    commit(repo, &side(&["0", "q", "p", "b"]), &[q, p], 0),
                    commit(repo, &side(&["0", "p", "q", "c"]), &[p, q], 0),
                ];
                let tip =
                    |order: &[usize; 3], lines: &[&str]| commit(repo, &side(lines), &order.map(|at| bases[at]), 0);
                (tip(ours, &["0", "p", "q", "a", "b", "c"]), tip(&theirs, &["0", "q", "p", "c", "b", "a"]))
            });
            let case = format!("ours {ours:?}, theirs {theirs:?}");
            assert_eq!(git_ok(&pair.git, &["merge-base", "--all", "main", "side"]).lines().count(), 3, "{case}");
            assert_eq!(act(&pair, false), Ok(false), "{case}");
            trees.insert(git_ok(&pair.git, &["rev-parse", "HEAD^{tree}"]));
        }
    }
    assert!(trees.len() > 1, "the order shows in the result: {trees:?}");
}

/// A history of `count` commits, each on one to three of the eight before it; the dates are at most `spread` seconds
/// apart, and a commit may be older than its parents. Every commit has a line of its own in `f`, and those of its parents.
fn generated(
    repo: &Repository,
    random: &mut dyn FnMut(usize) -> usize,
    count: usize,
    spread: usize,
) -> Vec<(Oid, i64)> {
    let mut made: Vec<(Oid, i64)> = Vec::new();
    let mut texts: Vec<Vec<String>> = Vec::new();
    for number in 0..count {
        let first = number.saturating_sub(8);
        let mut parents: Vec<usize> = Vec::new();
        for _ in 0..[1, 2, 2, 2, 3][random(5)] {
            if number > 0 {
                let parent = first + random(number - first);
                if !parents.contains(&parent) {
                    parents.push(parent);
                }
            }
        }
        let mut lines: Vec<String> = Vec::new();
        for line in parents.iter().flat_map(|parent| texts[*parent].iter()) {
            if !lines.contains(line) {
                lines.push(line.clone());
            }
        }
        lines.push(format!("line {number}"));
        let when = random(spread + 1) as i64;
        let ids: Vec<Oid> = parents.iter().map(|parent| made[*parent].0).collect();
        let files = vec![("f", lines.join("\n") + "\n"), (".gitattributes", "* merge=union\n".to_string())];
        made.push((commit(repo, &files, &ids, when), when));
        texts.push(lines);
    }
    made
}

fn random(mut seed: u64) -> impl FnMut(usize) -> usize {
    move |limit| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % limit as u64) as usize
    }
}

/// `git merge-base --all` prints them newest first, those of one date in the order in which it came to them. With a
/// commit-graph that order is another one: Git's is then among those that are tried.
#[test]
fn merge_bases_of_generated_histories_come_in_gits_order() {
    let mut random = random(0xBA5E_5EED);
    let (mut tied, mut one_order, mut wrong) = (0, 0, Vec::new());
    for round in 0..60 {
        let sb = Sandbox::new("merge_base_order");
        let checkout = sb.path("history");
        std::fs::create_dir(&checkout).unwrap();
        git_ok(&checkout, &["init", "-q", "-b", "main"]);
        let repo = Repository::open(&checkout).unwrap();
        let count = 10 + random(30);
        let spread = [0, 0, 1, 3, 20][random(5)];
        let made = generated(&repo, &mut random, count, spread);
        let graph = round % 6 == 5;
        if graph {
            for (number, (id, _)) in made.iter().enumerate() {
                git_ok(&checkout, &["update-ref", &format!("refs/heads/c{number}"), &id.to_string()]);
            }
            git_ok(&checkout, &["commit-graph", "write", "--reachable"]);
        }
        for _ in 0..40 {
            let near = made.len() - 10;
            let (a, b) = (made[near + random(10)].0, made[near + random(10)].0);
            let said = git_ok(&checkout, &["merge-base", "--all", &a.to_string(), &b.to_string()]);
            let theirs: Vec<Oid> = said.lines().map(common::oid).collect();
            let date = |id: &Oid| made.iter().find(|(other, _)| other == id).unwrap().1;
            let dates: std::collections::BTreeSet<i64> = theirs.iter().map(date).collect();
            if theirs.len() < 2 {
                continue;
            }
            let is_tied = dates.len() < theirs.len();
            tied += usize::from(is_tied);
            let Some(mut orders) = sgd_core::native_write::orders_of_merge_bases(&repo, [a, b]).unwrap() else {
                assert!(graph && is_tied, "round {round}: {a} {b} has no order");
                continue;
            };
            orders.iter_mut().for_each(|order| order.reverse());
            one_order += usize::from(is_tied && orders.len() == 1);
            if !orders.contains(&theirs) || (orders.len() > 1 && !graph) {
                wrong.push(format!("round {round}: {a} {b}\n   Git  {theirs:?}\n   ours {orders:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
    assert!(tied > 100 && one_order > 80, "{tied} with bases of one date, {one_order} with one order");
}

/// The searches of one merge keep the commits they read (`Repository::merge_base_search`). Each answer is that of a search of
/// its own, in the same order, also after one that found nothing and one that could not read a commit.
#[test]
fn searches_that_keep_their_commits_answer_like_searches_of_their_own() {
    let mut random = random(0x5EA2_C4E5);
    let (mut several, mut none, mut failed) = (0, 0, 0);
    for round in 0..30 {
        let sb = Sandbox::new("merge_base_search");
        let checkout = sb.path("history");
        std::fs::create_dir(&checkout).unwrap();
        git_ok(&checkout, &["init", "-q", "-b", "main"]);
        let repo = Repository::open(&checkout).unwrap();
        let (count, spread) = (30 + random(60), [0, 1, 20, 500][random(4)]);
        let made = generated(&repo, &mut random, count, spread);
        let alone = commit(&repo, &files(&[("alone", "alone")]), &[], 3);
        let missing = Oid::from_str(&"1".repeat(40)).unwrap();
        if round % 5 == 4 {
            for (number, (id, _)) in made.iter().enumerate() {
                git_ok(&checkout, &["update-ref", &format!("refs/heads/c{number}"), &id.to_string()]);
            }
            git_ok(&checkout, &["commit-graph", "write", "--reachable"]);
        }
        let mut search = repo.merge_base_search().unwrap();
        for step in 0..120 {
            let mut asked: Vec<Oid> = (0..2 + random(6)).map(|_| made[random(made.len())].0).collect();
            match random(12) {
                0 => asked[0] = alone,
                1 => asked[1] = missing,
                _ => {}
            }
            let own = repo.merge_bases_many(&asked).map(|ids| ids.to_vec()).map_err(|error| error.code());
            let kept = search.many(&asked).map(|ids| ids.to_vec()).map_err(|error| error.code());
            assert_eq!(kept, own, "round {round}, step {step}: {asked:?}");
            match own {
                Ok(ids) => several += usize::from(ids.len() > 1),
                Err(_) if asked.contains(&missing) => failed += 1,
                Err(_) => none += 1,
            }
        }
    }
    assert!(several > 300 && none > 100 && failed > 100, "{several} with several, {none} with none, {failed} failed");
}

/// The same seen in what a merge leaves: the lines of the bases are joined in the order in which they are taken.
#[test]
fn merges_of_generated_histories_with_bases_of_one_date_are_gits() {
    let mut random = random(0x0DDB_A5E5);
    let (mut merged, mut refused) = (0, 0);
    while merged + refused < 25 {
        let sb = Sandbox::new("merge_generated_bases");
        let pair = Pair::empty(&sb);
        let seed = 1 + random(1 << 30) as u64;
        let chosen = std::cell::Cell::new(None);
        pair.both(|d| {
            let repo = Repository::open(d).unwrap();
            let mut random = self::random(seed);
            let count = 14 + random(12);
            let made = generated(&repo, &mut random, count, 1);
            let tips = (0..30).map(|_| (count - 8 + random(8), count - 8 + random(8))).find(|(a, b)| {
                let bases = repo.merge_bases(made[*a].0, made[*b].0).unwrap();
                let date = |id: &Oid| made.iter().find(|(other, _)| other == id).unwrap().1;
                let dates: std::collections::BTreeSet<i64> = bases.iter().map(date).collect();
                dates.len() < bases.len()
            });
            chosen.set(tips);
            if let Some((main, side)) = tips {
                git_ok(d, &["update-ref", "refs/heads/side", &made[side].0.to_string()]);
                git_ok(d, &["update-ref", "refs/heads/main", &made[main].0.to_string()]);
                git_ok(d, &["reset", "-q", "--hard"]);
            }
        });
        let Some(tips) = chosen.get() else {
            continue;
        };
        match act(&pair, false) {
            Ok(false) => merged += 1,
            Ok(true) => refused += 1,
            Err(error) => panic!("seed {seed}, {tips:?}: {error}"),
        }
    }
    assert!(merged >= 20, "{merged} merged, {refused} refused");
}

/// Many merge bases of one date: merged in Git's order. With a commit-graph more than three are refused, three that do not
/// meet are merged.
#[test]
fn several_bases_of_one_date_are_as_git_or_refused() {
    for count in [3, 4] {
        for (step, graph) in [(0, false), (0, true), (1, false), (1, true)] {
            let sb = Sandbox::new("merge_many_tied");
            let pair = pair_of(&sb, |repo| {
                const NAMES: [&str; 4] = ["b0", "b1", "b2", "b3"];
                let root = commit(repo, &files(&[]), &[], 0);
                let bases: Vec<Oid> = (0..count)
                    .map(|n| commit(repo, &files(&[(NAMES[n], "b\n")]), &[root], 1 + step * n as i64))
                    .collect();
                let all = |own: &'static str| -> Files<'static> {
                    NAMES[..count]
                        .iter()
                        .map(|name| (*name, "b\n".to_string()))
                        .chain([(own, "o\n".to_string())])
                        .collect()
                };
                (commit(repo, &all("ours"), &bases, 9), commit(repo, &all("theirs"), &bases, 9))
            });
            assert_eq!(git_ok(&pair.git, &["merge-base", "--all", "main", "side"]).lines().count(), count, "fixture");
            if graph {
                pair.both(|d| drop(git_ok(d, &["commit-graph", "write", "--reachable"])));
            }
            let refused = graph && count == 4 && step == 0;
            assert_eq!(act(&pair, false), Ok(refused), "{count} bases, {step} seconds apart, graph {graph}");
        }
    }
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}

/// A conflict on a file whose name is a spelling of Git's own folder ends as in Git (with `core.protectNTFS` and
/// `core.protectHFS` off, Git merges it), or changes nothing at all. The three versions go into the index without a look at
/// the settings, so this is what says that no half of such a merge is ever left.
#[cfg(unix)]
#[test]
fn a_conflict_on_a_name_like_gits_folder_ends_as_gits_or_changes_nothing() {
    let names = ["git~1/x", "d/git~1", ".git /x", ".git::$INDEX_ALLOCATION/x", ".g\u{200c}it/x", ".GIT/x"];
    let (mut as_git, mut refused, mut wrong) = (Vec::new(), Vec::new(), Vec::new());
    for name in names {
        for protect in [None, Some("true"), Some("false")] {
            for (kind, ours) in [("content", "ours\n"), ("deleted by us", "")] {
                if name == ".GIT/x" && kind == "content" {
                    continue; // (Git never checks it out, so there is no such checkout to merge into)
                }
                for pick in [false, true] {
                    let sb = Sandbox::new("merge_names");
                    let pair = Pair::empty(&sb);
                    pair.both(|d| {
                        let repo = Repository::open(d).unwrap();
                        let side = |line: &str| match line {
                            "" => Files::new(),
                            line => files(&[(name, line)]),
                        };
                        let (main, side) = plain(&repo, &side("base\n"), &side(ours), &side("theirs\n"));
                        git_ok(d, &["update-ref", "refs/heads/side", &side.to_string()]);
                        git_ok(d, &["update-ref", "refs/heads/main", &main.to_string()]);
                        let off = ["-c", "core.protectNTFS=false", "-c", "core.protectHFS=false"];
                        git_dated_try(d, T0, &[&off[..], &["reset", "-q", "--hard"]].concat());
                        for key in ["core.protectNTFS", "core.protectHFS"] {
                            if let Some(value) = protect {
                                git_ok(d, &["config", key, value]);
                            }
                        }
                    });
                    let case = format!("{name:?}, protection {protect:?}, {kind}, pick {pick}");
                    let before = state(&pair.native);
                    let done = act(&pair, pick);
                    let native = state(&pair.native);
                    let stopped = !git_dated_try(&pair.git, T0, &["ls-files", "-u"]).stdout.is_empty();
                    if let Err(said) = &done {
                        assert!(!said.contains("invalid data in index"), "{case}: libgit2's own words: {said}");
                    }
                    match done {
                        Ok(false) if native != before => as_git.push(format!("{case} (conflict in Git {stopped})")),
                        _ if native == before => refused.push(format!("{case} (conflict in Git {stopped})")),
                        other => wrong.push(format!("{case}: {other:?}")),
                    }
                }
            }
        }
    }
    println!("EVIDENCE|as Git|\n{}\nEVIDENCE|nothing changed|\n{}", as_git.join("\n"), refused.join("\n"));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // (on macOS nothing is changed with the protection off either)
    assert!((!as_git.is_empty() || cfg!(target_os = "macos")) && !refused.is_empty());
}

/// A file that one side moved and the other edited merges, and another file conflicts: the conflict is that file's alone, laid
/// out and worded as Git does. A conflict of the moved file itself is at its new name, with both names in the markers.
#[test]
fn a_conflict_beside_a_moved_file_is_gits() {
    let base = |more: &[(&'static str, String)]| -> Files<'static> { more.to_vec() };
    let (old, edited) = (ten(&[]), ten(&[(8, "eight")]));
    let both = ten(&[(1, "moved and edited")]);
    let line = |text: &str| ten(&[(4, text)]);
    // (a file of its own text, so that no move could come from the other)
    let zed = |text: &str| text.lines().rev().map(|line| format!("zed {line} of its own\n")).collect::<String>();
    let start = base(&[("c", line("base")), ("old", old.clone()), ("z/old", zed(&old))]);
    let theirs = base(&[("c", line("theirs")), ("old", edited.clone()), ("z/old", zed(&edited))]);
    let z = |text: &str| ("z/old", zed(text));
    for (what, ours) in [
        ("moved", base(&[("c", line("ours")), ("new", old.clone()), z(&old)])),
        ("moved and edited", base(&[("c", line("ours")), ("new", both.clone()), z(&old)])),
        ("moved after it", base(&[("c", line("ours")), ("old", old.clone()), ("z/new", zed(&both))])),
        ("two moved", base(&[("c", line("ours")), ("a", both.clone()), ("z/new", zed(&old))])),
        ("the moved file conflicts too", base(&[("c", line("ours")), ("new", ten(&[(8, "other")])), z(&old)])),
        ("only the moved file conflicts", base(&[("c", line("theirs")), ("new", ten(&[(8, "other")])), z(&old)])),
    ] {
        for flip in [false, true] {
            for pick in [false, true] {
                let sb = Sandbox::new("merge_beside_a_move");
                let pair = pair_of(&sb, |repo| match flip {
                    false => plain(repo, &start, &ours, &theirs),
                    true => plain(repo, &start, &theirs, &ours),
                });
                let case = format!("{what}, flipped {flip}, pick {pick}");
                assert_eq!(act(&pair, pick), Ok(false), "{case}");
            }
        }
    }
}

/// A setting counts only where Git comes to what it changes: `merge.log` at a message, `merge.autostash` where there are changes.
/// A fast-forward, and "Already up to date.", are none of these. For a cherry-pick none counts. (`rerere` at a conflict:
/// native_merge_settings)
#[test]
fn a_setting_refuses_only_the_merge_it_changes() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Shape {
        UpToDate,
        FastForward,
        Clean,
        Conflict,
    }
    let mut wrong = Vec::new();
    let settings = ["none", "rerere.enabled", "rr-cache", "rerere.autoupdate", "merge.log", "merge.autostash"];
    for setting in settings.into_iter().chain(["merge.suppressDest", "merge.branchDesc"]) {
        let picks = [Shape::FastForward, Shape::Clean, Shape::Conflict].map(|shape| (shape, true));
        let merges = [Shape::UpToDate, Shape::FastForward, Shape::Clean, Shape::Conflict].map(|shape| (shape, false));
        for (shape, pick) in merges.into_iter().chain(picks) {
            for change in ["none", "unstaged", "staged", "untracked"] {
                let is_rerere = matches!(setting, "rerere.enabled" | "rr-cache");
                if change != "none" && setting != "merge.autostash" || is_rerere && shape == Shape::Conflict {
                    continue;
                }
                let sb = Sandbox::new("merge_settings");
                let pair = pair_of(&sb, |repo| {
                    let one = files(&[("f", "base\n"), ("other", "o\n")]);
                    let base = commit(repo, &one, &[], 0);
                    let theirs = files(&[("f", "theirs\n"), ("other", "o\n")]);
                    let ours = match shape {
                        Shape::Conflict => files(&[("f", "ours\n"), ("other", "o\n")]),
                        _ => files(&[("f", "base\n"), ("other", "o\n"), ("mine", "m\n")]),
                    };
                    match shape {
                        Shape::UpToDate => (commit(repo, &ours, &[base], 1), base),
                        Shape::FastForward => (base, commit(repo, &theirs, &[base], 1)),
                        _ => (commit(repo, &ours, &[base], 2), commit(repo, &theirs, &[base], 1)),
                    }
                });
                pair.both(|d| {
                    match setting {
                        "none" => {}
                        "rr-cache" => std::fs::create_dir(d.join(".git/rr-cache")).unwrap(),
                        name => drop(git_ok(d, &["config", name, "true"])),
                    }
                    match change {
                        "none" => {}
                        "untracked" => write(d, "new", "n\n"),
                        _ => write(d, "other", "changed\n"),
                    }
                    if change == "staged" {
                        git_ok(d, &["add", "other"]);
                    }
                });
                let refused = match setting {
                    "merge.suppressDest" | "merge.branchDesc" if !pick => {
                        matches!(shape, Shape::Clean | Shape::Conflict)
                    }
                    "merge.autostash" if !pick => shape != Shape::UpToDate && matches!(change, "staged" | "unstaged"),
                    _ => false,
                };
                let case = format!("{setting}, {shape:?}, {change}, pick {pick}");
                match act(&pair, pick) {
                    Ok(answer) if answer == refused => {}
                    // (Git points at the stash it would have made even when there was nothing to put aside: taken word for
                    // word, that is a pop of another stash)
                    Err(said) if !pick && setting == "merge.autostash" && shape == Shape::Conflict && !refused => {
                        let line = "When finished, apply stashed changes with `git stash pop`\n";
                        let words = said.strip_prefix("Git said:\n").and_then(|text| text.split_once("\nwe said:\n"));
                        assert!(
                            words.is_some_and(|(git, ours)| git.replace(line, "").trim() == ours.trim()),
                            "{case}: {said}"
                        );
                    }
                    other => wrong.push(format!("{case}: {other:?}")),
                }
                let names = |d: &Path| {
                    let mut names: Vec<_> =
                        std::fs::read_dir(d.join(".git")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
                    names.sort();
                    let kept = d.join(".git/rr-cache").read_dir().map_or(0, Iterator::count);
                    (names, kept)
                };
                if !refused && names(&pair.git) != names(&pair.native) {
                    wrong.push(format!("{case}: {:?} and {:?}", names(&pair.git), names(&pair.native)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `merge.log` and `merge.summary` list the commits a merge brings in its message, as Git does: the subjects, newest first,
/// without the merges, and not more than asked for. Among the commits: one date for many, a merge, no subject, a subject on
/// two lines, blank lines before it.
#[test]
fn the_commits_a_merge_brings_are_listed_as_git_lists_them() {
    let settings: [&[(&str, Option<&str>)]; 10] = [
        &[("merge.log", Some("true"))],
        &[("merge.log", None)],
        &[("merge.log", Some("3"))],
        &[("merge.log", Some("1k"))],
        &[("merge.log", Some("0"))],
        &[("merge.log", Some("false")), ("merge.summary", Some("yes"))],
        &[("merge.summary", Some("5")), ("merge.log", Some("no"))],
        &[("merge.log", Some("27")), ("core.commentChar", Some(";"))],
        &[("merge.log", Some("-2"))],
        &[("merge.log", Some("some"))],
    ];
    for conflict in [false, true] {
        for set in settings {
            let sb = Sandbox::new("merge_log");
            let pair = pair_of(&sb, |repo| {
                let tree = |text: &str| files(&[("f", text)]);
                let messages: Vec<Vec<u8>> = (0..24)
                    .map(|i| match i {
                        3 => b"".to_vec(),
                        5 => b"a subject\non two lines\n\nand a body\n".to_vec(),
                        7 => b"\n\n  indented after blanks  \n".to_vec(),
                        9 => b"tabs\tand  two   spaces\n".to_vec(),
                        i => format!("commit {i}\n").into_bytes(),
                    })
                    .collect();
                let base = commit(repo, &tree("base\n"), &[], 0);
                let who =
                    |when: i64| git2::Signature::new("A", "a@example.com", &git2::Time::new(T0 + when, 0)).unwrap();
                let made = |message: &[u8], parents: &[Oid], when: i64, text: &str| {
                    let tree = repo.find_commit(commit(repo, &tree(text), &[], 0)).unwrap().tree().unwrap();
                    let parents: Vec<_> = parents.iter().map(|id| repo.find_commit(*id).unwrap()).collect();
                    let parents: Vec<&git2::Commit<'_>> = parents.iter().collect();
                    let message = String::from_utf8(message.to_vec()).unwrap();
                    repo.commit(None, &who(when), &who(when), &message, &tree, &parents).unwrap()
                };
                // two lines of commits of a few dates, merged; one of them starts in the middle of the other
                let (mut one, mut two) = (base, base);
                for (i, message) in messages.iter().enumerate() {
                    let (tip, when) = if i % 3 == 0 { (&mut two, i / 6) } else { (&mut one, i / 4) };
                    *tip = made(message, &[*tip], when as i64, "theirs\n");
                }
                let merged = made(b"a merge in it\n", &[one, two], 9, "theirs\n");
                let theirs = made(b"the last\n", &[merged], 9, "theirs\n");
                let ours = match conflict {
                    true => tree("ours\n"),
                    false => files(&[("f", "base\n"), ("mine", "m\n")]),
                };
                (commit(repo, &ours, &[base], 5), theirs)
            });
            pair.both(|d| {
                let file = d.join(".git/config");
                let mut text = std::fs::read_to_string(&file).unwrap();
                for (key, value) in set {
                    let (section, name) = key.split_once('.').unwrap();
                    let value = value.map(|value| format!(" = \"{value}\"")).unwrap_or_default();
                    text.push_str(&format!("[{section}]\n\t{name}{value}\n"));
                }
                std::fs::write(&file, text).unwrap();
            });
            let case = format!("{set:?}, conflict {conflict}");
            let refused = matches!(set[0].1, Some("-2" | "some"));
            let done = act(&pair, false);
            if refused {
                assert_eq!(done, Ok(true), "{case}");
                assert_ne!(git_dated_try(&pair.git, T0, &["merge", "--no-edit", "side"]).code, 0, "{case}: Git merges");
            } else {
                let said = |d: &Path| match conflict {
                    true => std::fs::read_to_string(d.join(".git/MERGE_MSG")).unwrap(),
                    false => git_ok(d, &["log", "-1", "--format=%B"]),
                };
                assert_eq!(said(&pair.git), said(&pair.native), "{case}");
                assert_eq!(done, Ok(false), "{case}");
                let listed = !matches!(set.last().unwrap().1, Some("0" | "no"));
                assert_eq!(said(&pair.git).contains("  the last\n"), listed, "{case}");
            }
        }
    }
}

/// A file that one side moved and the other changed, deleted, or moved to another place, in every way that is laid out here:
/// the names in the markers and the messages, the stages, the files. In every conflict style.
#[test]
fn a_moved_file_that_conflicts_is_laid_out_as_git_does() {
    let old = ten(&[]);
    let (ours, theirs) = (ten(&[(4, "ours")]), ten(&[(4, "theirs")]));
    let near = ten(&[(4, "theirs"), (1, "moved")]);
    let cases: [(&str, Files<'static>, Files<'static>); 8] = [
        ("moved and edited, edited", vec![("d/new", ours.clone())], vec![("old", theirs.clone())]),
        ("moved and edited, edited near it", vec![("d/new", near)], vec![("old", ours.clone())]),
        ("moved, deleted", vec![("d/new", old.clone())], vec![]),
        ("moved and edited, deleted", vec![("d/new", ours.clone())], vec![]),
        ("moved to two places", vec![("d/new", old.clone())], vec![("a new", old.clone())]),
        ("moved to two places, sorted otherwise", vec![("z", old.clone())], vec![("d/new", old.clone())]),
        ("moved up, edited", vec![("a", ours)], vec![("old", theirs)]),
        (
            "moved, deleted, beside another",
            vec![("d/new", old.clone()), ("c", "x\n".into())],
            vec![("c", "y\n".into())],
        ),
    ];
    for (what, a, b) in &cases {
        for style in ["merge", "diff3", "zdiff3"] {
            for flip in [false, true] {
                for pick in [false, true] {
                    let sb = Sandbox::new("merge_moved_conflict");
                    let pair = pair_of(&sb, |repo| {
                        let base = files(&[("old", &old), ("c", "c\n")]);
                        if flip { plain(repo, &base, b, a) } else { plain(repo, &base, a, b) }
                    });
                    pair.both(|d| {
                        git_ok(d, &["config", "merge.conflictstyle", style]);
                    });
                    let case = format!("{what}, {style}, flipped {flip}, pick {pick}");
                    assert_eq!(act(&pair, pick), Ok(false), "{case}");
                    assert!(!git_ok(&pair.git, &["ls-files", "-u"]).is_empty(), "fixture: {case}");
                }
            }
        }
    }
}

/// The merge and the cherry-pick of `theirs` into `ours`, both ways round and in every conflict style, end as Git's do.
fn conflicts_as_git(base: &Files<'_>, cases: &[(&str, Files<'_>, Files<'_>)]) {
    for (what, a, b) in cases {
        for style in ["merge", "diff3", "zdiff3"] {
            for flip in [false, true] {
                for pick in [false, true] {
                    let sb = Sandbox::new("merge_moved_shapes");
                    let pair =
                        pair_of(&sb, |repo| if flip { plain(repo, base, b, a) } else { plain(repo, base, a, b) });
                    pair.both(|d| {
                        git_ok(d, &["config", "merge.conflictstyle", style]);
                    });
                    let case = format!("{what}, {style}, flipped {flip}, pick {pick}");
                    assert_eq!(act(&pair, pick), Ok(false), "{case}");
                    let unmerged = !git_ok(&pair.git, &["ls-files", "-u"]).is_empty();
                    assert_eq!(unmerged, !what.starts_with("clean"), "fixture: {case}");
                }
            }
        }
    }
}

/// A file that each side moved to a place of its own, and that one or both also changed: the change is in both.
#[test]
fn a_file_moved_to_two_places_and_changed_is_laid_out_as_git_does() {
    let old = ten(&[]);
    let (ours, theirs) = (ten(&[(4, "ours")]), ten(&[(4, "theirs")]));
    let far = ten(&[(8, "theirs")]);
    let text = |path: &'static str, text: &str| vec![(path, text.to_string())];
    let cases = [
        ("one edit", text("d/new", &ours), text("a new", &old)),
        ("the same edit", text("d/new", &ours), text("a new", &ours)),
        ("two edits", text("d/new", &ours), text("a new", &far)),
        ("two edits in one place", text("d/new", &ours), text("a new", &theirs)),
        ("two edits, sorted otherwise", text("z", &ours), text("d/new", &theirs)),
        ("made a program", text("755:d/new", &old), text("a new", &old)),
        ("made a program, two edits", text("755:d/new", &ours), text("a new", &theirs)),
        ("made a program on both sides, one edit", text("755:d/new", &ours), text("755:a new", &old)),
    ];
    conflicts_as_git(&files(&[("old", &old)]), &cases);
    let binary = |text: &str| format!("a\0b\n{old}{text}\n");
    let base = binary("");
    let cases = [
        ("binary, one edit", text("d/new", &binary("ours")), text("a new", &base)),
        ("binary, two edits", text("d/new", &binary("ours")), text("a new", &binary("theirs"))),
    ];
    conflicts_as_git(&files(&[("old", &base)]), &cases);
    let cases =
        [("a binary program, two edits", text("755:d/new", &binary("ours")), text("755:a new", &binary("theirs")))];
    conflicts_as_git(&files(&[("755:old", &base)]), &cases);
}

/// A binary file that both sides changed and moved apart, and one side changed the mode. When that was their side, Git puts our
/// content at both names, and theirs is in no stage. The layout is Git's; the application adds a line that says so.
#[test]
fn content_that_is_only_in_the_other_commit_is_named() {
    let binary = |text: &str| format!("a\0b\n{}{text}\n", ten(&[]));
    for (base_mode, new_mode) in [("", "755:"), ("755:", "")] {
        let (old, d, a) = (format!("{base_mode}old"), format!("{new_mode}d/new"), format!("{base_mode}a new"));
        let base = files(&[(&old, &binary(""))]);
        let (with_mode, without) = (files(&[(&d, &binary("one"))]), files(&[(&a, &binary("two"))]));
        for style in ["merge", "diff3", "zdiff3"] {
            for theirs_has_it in [false, true] {
                for pick in [false, true] {
                    let case = format!("{base_mode:?}, {style}, mode changed by theirs {theirs_has_it}, pick {pick}");
                    let sb = Sandbox::new("merge_moved_only_there");
                    let (ours, theirs) = if theirs_has_it { (&without, &with_mode) } else { (&with_mode, &without) };
                    let pair = pair_of(&sb, |repo| plain(repo, &base, ours, theirs));
                    pair.both(|d| git_ok(d, &["config", "merge.conflictstyle", style]));
                    let line = format!(
                        "Both files have the content of HEAD. The other version is only in commit {}, as d/new.\n",
                        &git_ok(&pair.native, &["rev-parse", "side"])[..7]
                    );
                    match act(&pair, pick) {
                        // (it compares the state first: that is the same, and only the words are not)
                        Err(said) if theirs_has_it && !pick => {
                            let (git, ours) = said.split_once("\nwe said:\n").expect(&case);
                            let git = git.strip_prefix("Git said:\n").expect(&case);
                            assert_eq!(ours.matches(&line).count(), 1, "{case}: {ours}");
                            assert_eq!(ours.replace(&line, "").trim(), git.trim(), "{case}");
                        }
                        answer => assert_eq!(answer, Ok(false), "{case}"),
                    }
                    let ids = git_ok(&pair.git, &["ls-files", "-s", "a new", "d/new"]);
                    let ids: std::collections::BTreeSet<&str> =
                        ids.lines().map(|entry| entry.split(' ').nth(1).unwrap()).collect();
                    assert_eq!(ids.len(), if theirs_has_it { 1 } else { 2 }, "fixture: {case}");
                }
            }
        }
    }
}

/// A file moved to a name where the other side added one: both are in conflict there, the moved one with what the other
/// side did to it.
#[test]
fn a_file_moved_onto_an_added_one_is_laid_out_as_git_does() {
    let old = ten(&[]);
    let (ours, theirs, far) = (ten(&[(4, "ours")]), ten(&[(4, "theirs")]), ten(&[(8, "theirs")]));
    let near = ten(&[(6, "near")]);
    let with = |new: &str, rest: &[(&'static str, &str)]| {
        let mut all = files(rest);
        all.push(("new", new.to_string()));
        all
    };
    let cases = [
        ("only moved", with(&old, &[]), with(&two(), &[("old", &old)])),
        ("moved and edited", with(&ours, &[]), with(&two(), &[("old", &old)])),
        ("two edits", with(&ours, &[]), with(&two(), &[("old", &far)])),
        ("two edits in one place", with(&ours, &[]), with(&two(), &[("old", &theirs)])),
        ("only edited there", with(&old, &[]), with(&two(), &[("old", &theirs)])),
        ("deleted", with(&ours, &[]), with(&two(), &[])),
        ("much the same", with(&old, &[]), with(&near, &[("old", &old)])),
        ("clean: the same", with(&old, &[]), with(&old, &[("old", &old)])),
        ("clean: the same after an edit", with(&old, &[]), with(&theirs, &[("old", &theirs)])),
        ("binary beside it", with(&ours, &[]), with("a\0b\n", &[("old", &far)])),
        ("clean: empty beside it", with(&ours, &[]), with("", &[("old", &far)])),
        ("deleted, empty beside it", with(&ours, &[]), with("", &[])),
        ("deleted, empty beside it, a program", with(&ours, &[]), vec![("755:new", String::new())]),
        ("one line end beside it", with(&ours, &[]), with("\n", &[("old", &theirs)])),
        ("one character beside it", with(&ours, &[]), with("x", &[("old", &theirs)])),
        ("empty beside it, a program", with(&ours, &[]), vec![("755:new", String::new()), ("old", far.clone())]),
        ("the moved one a program", vec![("755:new", old.clone())], with(&two(), &[("old", &old)])),
        ("the added one a program", with(&ours, &[]), vec![("755:new", two()), ("old", theirs.clone())]),
        ("only the modes differ", with(&old, &[]), vec![("755:new", old.clone()), ("old", old.clone())]),
    ];
    conflicts_as_git(&files(&[("old", &old)]), &cases);
}

/// One side moved a file, the other has the same file at the new name and went on with the old one. Git merges that without
/// a conflict, and an edit of ours is gone without a word. Refused, with both names.
#[test]
fn an_edit_that_git_can_lose_beside_a_move_is_refused() {
    let (old, edited) = (ten(&[]), ten(&[(4, "edited")]));
    let moved = files(&[("new", &old)]);
    let copied = files(&[("new", &old), ("old", &edited)]);
    for flip in [false, true] {
        let sb = Sandbox::new("merge_moved_lost_edit");
        let pair = pair_of(&sb, |repo| {
            let base = files(&[("old", &old)]);
            if flip { plain(repo, &base, &copied, &moved) } else { plain(repo, &base, &moved, &copied) }
        });
        let repo = Repository::open(&pair.native).unwrap();
        let id = |name: &str| repo.revparse_single(name).unwrap().id();
        let said = sgd_core::native_write::merge_compute::compute(&repo, id("main"), id("side"));
        let said = said.unwrap().err().expect("refused").to_string();
        assert!(["'old'", "'new'", "drop that change"].iter().all(|part| said.contains(part)), "{said}");
        assert_eq!(act(&pair, false), Ok(true), "flipped {flip}");
        // what Git makes of it: the edit is there only when it was theirs
        let text = std::fs::read_to_string(pair.git.join("new")).unwrap();
        assert_eq!(text.contains("edited"), !flip, "flipped {flip}");
    }
}

/// A moved file with a conflict in it meets an empty one: Git 2.56.1 takes the moved one, with its markers, and commits it.
/// Refused. (With one byte in the other file Git has a conflict: see above.)
#[test]
fn a_conflict_that_git_would_commit_beside_an_empty_file_is_refused() {
    let old = ten(&[]);
    let moved = files(&[("new", &ten(&[(4, "ours")]))]);
    let edited = files(&[("new", ""), ("old", &ten(&[(4, "theirs")]))]);
    for flip in [false, true] {
        let sb = Sandbox::new("merge_moved_beside_empty");
        let pair = pair_of(&sb, |repo| {
            let base = files(&[("old", &old)]);
            if flip { plain(repo, &base, &edited, &moved) } else { plain(repo, &base, &moved, &edited) }
        });
        let repo = Repository::open(&pair.native).unwrap();
        let id = |name: &str| repo.revparse_single(name).unwrap().id();
        let said = sgd_core::native_write::merge_compute::compute(&repo, id("main"), id("side"));
        let said = said.unwrap().err().expect("refused").to_string();
        assert!(["'old'", "'new'", "empty file"].iter().all(|part| said.contains(part)), "{said}");
        assert_eq!(act(&pair, false), Ok(true), "flipped {flip}");
        let text = std::fs::read_to_string(pair.git.join("new")).unwrap();
        assert!(text.contains("<<<<<<<<"), "flipped {flip}");
        assert_eq!(git_ok(&pair.git, &["ls-files", "-u"]), "", "flipped {flip}");
    }
}

/// The two sides of each shape of a moved file that meets another, on a base of `old` and `old2`.
fn meetings() -> Vec<(&'static str, Files<'static>, Files<'static>)> {
    let (ours, theirs) = (ten(&[(4, "ours")]), ten(&[(4, "theirs")]));
    vec![
        ("two places", vec![("new", ours.clone())], vec![("other", theirs.clone())]),
        ("onto an added one", vec![("new", ours.clone())], vec![("new", "x\n".into()), ("old", theirs.clone())]),
        ("deleted, beside an empty one", vec![("new", ours.clone())], vec![("new", String::new())]),
        ("two to one", vec![("new", ours), ("old2", two())], vec![("new", two()), ("old", theirs)]),
    ]
}

/// The same shapes with a stash: applied and popped, as Git does it, and the stash is still there after the conflict.
#[test]
fn a_stash_with_a_moved_file_that_meets_another_is_laid_out_as_git_does() {
    for (what, a, b) in &meetings() {
        for (flip, drop) in [(false, false), (true, false), (false, true), (true, true)] {
            let case = format!("{what}, flipped {flip}, pop {drop}");
            let sb = Sandbox::new("stash_moved_shapes");
            let pair = pair_of(&sb, |repo| {
                let base = files(&[("old", &ten(&[])), ("old2", &two())]);
                if flip { plain(repo, &base, b, a) } else { plain(repo, &base, a, b) }
            });
            pair.both(|d| {
                git_ok(d, &["switch", "-q", "--detach", "main~"]);
                git_ok(d, &["restore", "--source=side", "--staged", "--worktree", "."]);
                git_dated_ok(d, T0 + 5, &["stash", "push", "-q"]);
                git_ok(d, &["switch", "-q", "main"]);
            });
            let apply = |engine: sgd_core::Git, at: sgd_core::RepositoryLocation| {
                let stash = engine.stashes(&at).unwrap().remove(0);
                engine.apply_stash(&at, &stash, drop, &sgd_core::Cancel::new()).unwrap()
            };
            let by_git = apply(oracle(T0 + 9), location(&pair.git));
            assert!(by_git.has_conflicts(), "fixture: {case}");
            assert_eq!(apply(native_dated(T0 + 9), pair.location()), by_git, "{case}");
            assert_eq!(state(&pair.git), state(&pair.native), "{case}");
            pair.both(|d| assert_eq!(git_ok(d, &["stash", "list"]).lines().count(), 1, "{case}"));
        }
    }
}

/// Two files, each moved to the same name by one side.
#[test]
fn two_files_moved_to_one_name_are_laid_out_as_git_does() {
    let (old, old2) = (ten(&[]), two());
    let (ours, theirs) = (ten(&[(4, "ours")]), ten(&[(4, "theirs")]));
    let edit = |line: &str| old2.replace("another text, its number 4", line);
    let cases = [
        ("only moved", files(&[("new", &old), ("old2", &old2)]), files(&[("new", &old2), ("old", &old)])),
        ("one edited", files(&[("new", &ours), ("old2", &old2)]), files(&[("new", &old2), ("old", &theirs)])),
        (
            "both edited in one place",
            files(&[("new", &ours), ("old2", &edit("ours2"))]),
            files(&[("new", &edit("theirs2")), ("old", &theirs)]),
        ),
        ("one deleted", files(&[("new", &ours), ("old2", &edit("ours2"))]), files(&[("new", &edit("theirs2"))])),
        ("both deleted", files(&[("new", &old)]), files(&[("new", &old2)])),
    ];
    conflicts_as_git(&files(&[("old", &old), ("old2", &old2)]), &cases);
}

/// What is not followed for a moved file is refused by name, with nothing changed: other ways to merge or to
/// write one of the names, and names that are one where capitals do not count.
#[test]
fn a_moved_file_with_attributes_of_its_own_or_a_name_in_other_capitals_is_refused() {
    let old = ten(&[]);
    let (ours, theirs) = (ten(&[(4, "ours")]), ten(&[(4, "theirs")]));
    let shapes: Vec<(&str, Files<'_>, Files<'_>)> = vec![
        ("two places", vec![("new", ours.clone())], vec![("other", theirs.clone())]),
        ("onto an added one", vec![("new", ours.clone())], vec![("new", "x\n".into()), ("old", theirs.clone())]),
        ("two to one", vec![("new", ours.clone()), ("old2", two())], vec![("new", two()), ("old", theirs.clone())]),
    ];
    for (what, a, b) in &shapes {
        for name in ["old", "new"] {
            for rule in ["conflict-marker-size=9", "merge=own", "merge=union", "-merge", "filter=own", "ident"] {
                let sb = Sandbox::new("merge_moved_rules");
                let pair = pair_of(&sb, |repo| {
                    let rules = format!("{name} {rule}\n");
                    fn with<'a>(list: &Files<'a>, rules: &str) -> Files<'a> {
                        list.iter().cloned().chain([(".gitattributes", rules.to_string())]).collect()
                    }
                    let base = files(&[("old", &old), ("old2", &two())]);
                    plain(repo, &with(&base, &rules), &with(a, &rules), &with(b, &rules))
                });
                pair.both(|d| {
                    git_ok(d, &["config", "merge.own.driver", "true"]);
                    git_ok(d, &["config", "filter.own.clean", "cat"]);
                });
                assert_eq!(act(&pair, false), Ok(true), "{what}, {name} {rule}");
            }
        }
    }
    let sb = Sandbox::new("merge_moved_capitals");
    let pair = pair_of(&sb, |repo| {
        let base = files(&[("old", &old)]);
        plain(repo, &base, &vec![("Old", ours.clone())], &vec![("new", theirs.clone())])
    });
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
    });
    assert_eq!(act(&pair, false), Ok(true));
}

/// Ten other lines than [`ten`]'s.
fn two() -> String {
    (0..10).map(|n| format!("another text, its number {n}\n")).collect()
}

/// The Git program behind the same interface, at one time.
fn oracle(time: i64) -> sgd_core::Git {
    let mut variables = base_variables();
    variables.extend(dated(time));
    let git = sgd_core::Git::with_environment(common::git_executable(), variables);
    git.locations().confirmed();
    git
}

/// What a person does next, after each of these conflicts: one side for every name, or the files as they are, and Commit;
/// or Abort; or Skip and Abort of a cherry-pick. As with Git, at every step.
#[test]
fn after_a_conflict_of_a_moved_file_a_side_a_commit_and_an_abort_are_gits() {
    use sgd_core::{Cancel, ConflictSide};
    for (what, a, b) in &meetings() {
        for next in ["ours", "theirs", "as they are", "abort", "skip the pick", "abort the pick"] {
            for flip in [false, true] {
                let case = format!("{what}, flipped {flip}, then {next}");
                let sb = Sandbox::new("merge_moved_next");
                let pair = pair_of(&sb, |repo| {
                    let base = files(&[("old", &ten(&[])), ("old2", &two())]);
                    if flip { plain(repo, &base, b, a) } else { plain(repo, &base, a, b) }
                });
                assert_eq!(act(&pair, next.ends_with("the pick")), Ok(false), "{case}");
                let same = |step: &str| assert_eq!(state(&pair.git), state(&pair.native), "{case}: {step}");
                let (git, engine, cancel) = (oracle(T0 + 20), native_dated(T0 + 20), Cancel::new());
                if next.ends_with("the pick") {
                    let option = if next.starts_with("skip") { "--skip" } else { "--abort" };
                    assert!(git_dated_try(&pair.git, T0 + 20, &["cherry-pick", option]).ok(), "{case}");
                    if option == "--skip" {
                        assert!(
                            engine.skip_cherry_pick(&pair.location(), None, &cancel).unwrap().completed(),
                            "{case}"
                        );
                    } else {
                        engine.abort_cherry_pick(&pair.location(), None, &cancel).unwrap();
                    }
                    assert_eq!(git_ok(&pair.native, &["status", "--porcelain"]), "", "{case}");
                    same(option);
                    continue;
                }
                if next == "abort" {
                    git_ok(&pair.git, &["merge", "--abort"]);
                    let lost = engine.count_lost_with_merge(&pair.location()).unwrap();
                    assert_eq!(lost, Vec::<String>::new(), "{case}");
                    engine.abort_merge(&pair.location(), &lost, None, &cancel).unwrap();
                    same("aborted");
                    continue;
                }
                let listed = git_ok(&pair.git, &["diff", "--name-only", "--diff-filter=U"]);
                let names: std::collections::BTreeSet<&str> = listed.lines().collect();
                assert!(!names.is_empty(), "fixture: {case}");
                for name in names {
                    if next == "as they are" {
                        pair.both(|d| {
                            git_ok(d, &["add", "-A", "--", name]);
                        });
                        continue;
                    }
                    let side = if next == "ours" { ConflictSide::Ours } else { ConflictSide::Theirs };
                    git.take_conflict_side(&location(&pair.git), name, side, &cancel).unwrap();
                    engine.take_conflict_side(&pair.location(), name, side, &cancel).unwrap();
                    same(name);
                }
                git.commit(&location(&pair.git), "merged", None, None, &cancel).unwrap();
                engine.commit(&pair.location(), "merged", None, None, &cancel).unwrap();
                same("committed");
            }
        }
    }
}

/// `levels` times two commits are merged into each other, each time with a change of either side.
fn merged_many_times(repo: &Repository, levels: usize) -> (Oid, Oid) {
    let with = |a: usize, b: usize| files(&[("a", &format!("{a}\n")), ("b", &format!("{b}\n"))]);
    let mut tips = plain(repo, &with(0, 0), &with(1, 0), &with(0, 1));
    for level in 1..=levels {
        let sides = [with(level + 1, level), with(level, level + 1)];
        tips = crossed(repo, [tips.0, tips.1], &sides[0], &sides[1], 3 * level as i64);
    }
    tips
}

/// Two commits that merge the same `count` commits.
fn with_many_bases(repo: &Repository, count: usize) -> (Oid, Oid) {
    let with = |a: &str, b: &str| files(&[("a", a), ("b", b)]);
    let below = commit(repo, &with("0\n", "0\n"), &[], 0);
    let bases: Vec<Oid> = (1..=count).map(|n| commit(repo, &with("0\n", "0\n"), &[below], n as i64)).collect();
    let late = count as i64 + 1;
    (commit(repo, &with("1\n", "0\n"), &bases, late), commit(repo, &with("0\n", "1\n"), &bases, late + 1))
}

/// The merge on a thread with half a megabyte of stack, and Git's.
fn merges_on_a_small_stack(what: &str, make: impl Fn(&Repository) -> (Oid, Oid)) {
    let sb = Sandbox::new("merge_small_stack");
    let work = Pair::empty(&sb).native;
    let repo = Repository::open(&work).unwrap();
    let (ours, theirs) = make(&repo);
    let right = git_ok(&work, &["merge-tree", "--write-tree", &ours.to_string(), &theirs.to_string()]);
    let merge = move || {
        let merged = sgd_core::native_write::merge_compute::compute(&repo, ours, theirs).unwrap().unwrap();
        assert!(merged.is_clean());
        merged.write_tree(&repo).unwrap()
    };
    let merged = std::thread::Builder::new().stack_size(512 * 1024).spawn(merge).unwrap().join().unwrap();
    assert_eq!(merged.to_string(), right.trim(), "{what}");
}

/// Histories that are merged into each other many times are merged as Git merges them, on a small stack too. (More than there
/// is would end the whole program.)
#[test]
fn histories_merged_into_each_other_many_times_are_merged_on_a_small_stack() {
    for levels in [1_000, 3_000] {
        merges_on_a_small_stack(&format!("{levels} levels"), |repo| merged_many_times(repo, levels));
    }
    merges_on_a_small_stack("300 bases", |repo| with_many_bases(repo, 300));
}

#[test]
#[ignore = "takes long: 3,000 merge bases on one level"]
fn very_many_bases_are_merged_on_a_small_stack() {
    merges_on_a_small_stack("3,000 bases", |repo| with_many_bases(repo, 3_000));
}

/// The bases conflict at each of twelve levels: each has its markers in the base of the one above, two longer a level.
#[test]
fn bases_that_conflict_at_many_levels_have_gits_markers() {
    for style in ["merge", "diff3", "zdiff3"] {
        let sb = Sandbox::new("merge_many_levels");
        let pair = pair_of(&sb, |repo| {
            let with = |text: String| files(&[("d/f", &ten(&[(1, &text)]))]);
            let mut tips = plain(repo, &with("below".into()), &with("x0".into()), &with("y0".into()));
            for level in 1..=12 {
                let sides = [with(format!("x{level}")), with(format!("y{level}"))];
                tips = crossed(repo, [tips.0, tips.1], &sides[0], &sides[1], 3 * level);
            }
            tips
        });
        pair.both(|d| {
            git_ok(d, &["config", "merge.conflictstyle", style]);
        });
        assert_eq!(act(&pair, false), Ok(false), "{style}");
        let stages = git_ok(&pair.native, &["ls-files", "-u"]);
        let base = stages.lines().find(|line| line.contains(" 1\t")).expect("a conflict with a base");
        let base = git_ok(&pair.native, &["cat-file", "blob", base.split(' ').nth(1).unwrap()]);
        let levels = if style == "merge" { 1 } else { 12 };
        let longest = format!("\n{} Temporary merge branch 1\n", "<".repeat(7 + 2 * levels));
        assert!(base.contains(&longest), "{style}: {base}");
    }
}

/// What is set when a merge begins counts for all of it: a setting or an attributes file that changes between the merges of
/// its merge bases does not give some of them another way. Where libgit2 merges, which reads some of it again, the merge is
/// refused instead.
#[test]
fn a_setting_that_changes_between_the_merges_of_the_bases_does_not_count() {
    let write = |path: PathBuf, text: &str| std::fs::write(path, text).unwrap();
    // what is there when the merge begins, and what it becomes between two levels
    type Set<'a> = (&'a str, &'a str);
    const INFO: &str = ".git/info/attributes";
    let cases: [(&str, Set<'_>, Set<'_>, bool); 6] = [
        ("conflict style", ("merge.conflictstyle", "diff3"), ("merge.conflictstyle", "merge"), false),
        ("a setting that is refused", ("merge.renames", "true"), ("merge.renames", "no such value"), false),
        ("merge.default", ("merge.default", "text"), ("merge.default", "union"), false),
        (".gitattributes", (".gitattributes", "d/f merge\n"), (".gitattributes", "d/f merge=union\n"), true),
        ("info/attributes", (INFO, "d/f merge\n"), (INFO, "d/f merge=union\n"), true),
        ("a first attribute", (INFO, "other merge\n"), (INFO, "d/f merge=union\n"), false),
    ];
    let mut wrong = Vec::new();
    for (what, before, after, refused) in cases {
        let sb = Sandbox::new("merge_rules_change");
        let work = Pair::empty(&sb).native;
        let repo = Repository::open(&work).unwrap();
        let with = |text: String| files(&[("d/f", &ten(&[(1, &text)]))]);
        let mut tips = plain(&repo, &with("below".into()), &with("x0".into()), &with("y0".into()));
        for level in 1..=6 {
            let sides = [with(format!("x{level}")), with(format!("y{level}"))];
            tips = crossed(&repo, [tips.0, tips.1], &sides[0], &sides[1], 3 * level);
        }
        let folder = work.clone();
        let set = move |(name, value): Set<'_>| match name.contains("attributes") {
            true => {
                std::fs::create_dir_all(folder.join(".git/info")).unwrap();
                write(folder.join(name), value);
            }
            false => drop(git_ok(&folder, &["config", name, value])),
        };
        let gits = || {
            let out = common::command()
                .current_dir(&work)
                .args(["merge-tree", "--write-tree", &tips.0.to_string(), &tips.1.to_string()])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap()
        };
        set(before);
        let right = gits();
        // (the base of the whole merge shows what the levels gave: with the later setting it is another one, or none)
        set(after);
        assert_ne!(gits(), right, "fixture: {what}");
        set(before);
        let steps = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = steps.clone();
        sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
            steps.set(steps.get() + usize::from(step == "merge:bases"));
            // (the levels were gone down, and the deepest ones are merged)
            if step == "merge:bases" && steps.get() == 9 {
                set(after);
            }
            None
        })));
        let merged = sgd_core::native_write::merge_compute::compute(&Repository::open(&work).unwrap(), tips.0, tips.1);
        sgd_core::native_write::set_failpoint(None);
        assert!(seen.get() >= 9, "fixture: {what}: nothing was changed, {} steps", seen.get());
        let base = |merged: &sgd_core::native_write::merge_compute::Computed| {
            merged.entries.iter().find(|entry| entry.stage == 1).map(|entry| entry.id)
        };
        match merged.unwrap() {
            Err(refusal) if refused && refusal.reason == "settings: changed" => {}
            Err(refusal) => wrong.push(format!("{what}: {}: {}", refusal.reason, refusal.detail)),
            Ok(merged) => {
                if refused || !base(&merged).is_some_and(|base| right.contains(&format!("100644 {base} 1\td/f"))) {
                    wrong.push(format!("{what}: another merge"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A cancel between the merges of the bases ends the merge, with the branch, the index and the files as they were.
#[test]
fn a_cancel_between_the_merges_of_the_bases_ends_the_merge() {
    let sb = Sandbox::new("merge_bases_cancel");
    let pair = pair_of(&sb, |repo| merged_many_times(repo, 200));
    let before = snapshot(&pair.native);
    let head = head_id(&pair.native);
    let cancel = sgd_core::Cancel::new();
    let (theirs, seen) = (cancel.clone(), std::rc::Rc::new(std::cell::Cell::new(0)));
    let steps = seen.clone();
    sgd_core::native_write::set_failpoint(Some(Box::new(move |step| {
        steps.set(steps.get() + usize::from(step == "merge:bases"));
        if steps.get() == 100 {
            theirs.cancel();
        }
        None
    })));
    let merge = |cancel: &sgd_core::Cancel| {
        sgd_core::native_write::merge_branch(
            &native_dated(T0 + 9),
            &pair.location(),
            "main",
            &head,
            "side",
            None,
            cancel,
        )
    };
    let ended = merge(&cancel);
    sgd_core::native_write::set_failpoint(None);
    assert!(sgd_core::is_cancelled(&ended.expect_err("cancelled")));
    assert_eq!(seen.get(), 100, "nothing more is merged");
    assert_eq!(snapshot(&pair.native), before);
    assert!(!git_dir(&pair.native).join("MERGE_HEAD").exists());
    assert_eq!(act(&pair, false), Ok(false));
}
