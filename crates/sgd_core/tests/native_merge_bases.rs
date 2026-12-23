//! Merges whose merge base is made of several commits (at one level or more), and the shapes near them that libgit2 answers
//! in another way than Git: a file both sides add with different modes, a file against a folder, a mode of an early Git.
//! Each case ends as with Git: the files, the index with its stages, the state files and what is said. Or it is refused by
//! name with nothing changed.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use git2::{ObjectType, Oid, Repository};
use std::path::Path;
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
                    // (a conflict with several bases is refused as a whole)
                    assert_eq!(act(&pair, way == "pick"), Ok(way == "two bases"), "{case}");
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

/// The same for a stash that holds the file: refused as every conflict of a stash is.
#[cfg(unix)]
#[test]
fn a_stash_with_a_file_added_with_another_mode_is_not_applied() {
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
        let before = state(&pair.native);
        let by_git = git_dated_try(&pair.git, T0 + 9, &["stash", "apply", "--index", "stash@{0}"]);
        assert_ne!(by_git.code, 0, "fixture: Git has a conflict: {}", by_git.text());
        let engine = native_dated(T0 + 9);
        let at = pair.location();
        let stash = engine.stashes(&at).unwrap().remove(0);
        let error = engine.apply_stash(&at, &stash, false, &sgd_core::Cancel::new()).unwrap_err();
        assert!(sgd_core::unsupported(&error).is_some(), "{stashed}: {error:#}");
        assert_eq!(before, state(&pair.native), "{stashed}: {error:#}");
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
        ("two edits of a line", [&one, &two, &one, &two, &all, &one], true),
        ("two edits, settled alike", [&one, &two, &one, &one, &all, &one], true),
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
    assert_eq!(refused, [("criss-cross: bases conflict", 4)].into());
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
    for rule in ["f ident\n", "[attr]mine ident\nf mine\n", "f filter=none\n", "f -ident\n", "g ident\n"] {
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
                // (a rule of `info/attributes` counts for every file)
                let expected = place == "info" || !rule.contains("-ident") && !rule.starts_with('g');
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
/// libgit2's order. Two and three bases, the bases' own bases, `merge.default`, and with a commit-graph.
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
                    assert_eq!(act(&pair, false), Ok(!apart), "{case}");
                    assert_eq!(reason, (!apart).then_some("criss-cross: order of the bases"), "{case}");
                }
            }
        }
    }
}

/// More than three merge bases of one date are refused, three that do not meet are merged.
#[test]
fn several_bases_of_one_date_are_as_git_or_refused() {
    for count in [3, 4] {
        for step in [0, 1] {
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
            assert_eq!(act(&pair, false), Ok(count == 4 && step == 0), "{count} bases, {step} seconds apart");
        }
    }
}
