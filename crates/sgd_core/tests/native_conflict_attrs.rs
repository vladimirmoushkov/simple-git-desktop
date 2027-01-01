//! A value of the `text`, `crlf` or `eol` attribute that Git does not know, or knows only in another case, is
//! "unspecified" to Git (which compares `input` and `auto` exactly), and "take ours / theirs" then goes
//! on to the next rule. Each case is the same repository twice, the command side done by Git, the other by this engine,
//! and the whole of both (Git folder files, status, index) must be the same.

#[path = "common/mod.rs"]
mod common;
#[path = "t5c_support/dump.rs"]
mod dump;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes as _};
use sgd_core::{Cancel, ConflictSide};
use std::path::{Path, PathBuf};
use support::*;

fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
}

fn fixture(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    git_ok(dir, &["config", "user.name", COMMITTER.0]);
    git_ok(dir, &["config", "user.email", COMMITTER.1]);
    git_ok(dir, &["config", "core.autocrlf", "false"]);
    write(dir, ".gitignore", "*.log\n");
    write(dir, "a.txt", "one\ntwo\nthree\n");
    write(dir, "b.txt", "bee\n");
    write(dir, "sub/c.txt", "see\n");
    write(dir, "sp ace/d e.txt", "dee\n");
    git_ok(dir, &["add", "."]);
    git_dated_ok(dir, T0, &["commit", "-q", "-m", "first"]);
}

struct Sides {
    #[allow(dead_code)] // owns the folders: dropping it deletes them
    sb: Sandbox,
    command: PathBuf,
    native: PathBuf,
    command_root: PathBuf,
    native_root: PathBuf,
}

fn sides(name: &str, setup: &dyn Fn(&Path)) -> Sides {
    let sb = Sandbox::new(name);
    let (command_root, native_root) = (sb.path("command"), sb.path("native"));
    let (command, native) = (command_root.join("repo"), native_root.join("repo"));
    for dir in [&command, &native] {
        fixture(dir);
        setup(dir);
    }
    Sides { sb, command, native, command_root, native_root }
}

/// The first difference of the two sides (the Git folders, every file, the status, the index), or "SAME".
fn compare(s: &Sides) -> String {
    let plain = |text: String| -> String {
        text.lines().filter(|line| !line.starts_with("ext TREE")).collect::<Vec<_>>().join("\n")
    };
    let (c, n) = (plain(dump::dump(&s.command, &s.command_root)), plain(dump::dump(&s.native, &s.native_root)));
    let mut out = String::new();
    if c != n {
        let (cl, nl): (Vec<&str>, Vec<&str>) = (c.lines().collect(), n.lines().collect());
        let at = cl.iter().zip(nl.iter()).position(|(a, b)| a != b).unwrap_or(cl.len().min(nl.len()));
        let from = at.saturating_sub(2);
        out.push_str(&format!(
            "DUMP DIFFERS at line {at}\n  --- git\n  {}\n  --- ours\n  {}\n",
            cl[from..(at + 6).min(cl.len())].join("\n  "),
            nl[from..(at + 6).min(nl.len())].join("\n  ")
        ));
    }
    let status = |dir: &Path| git_try(dir, &["status", "--porcelain=v2", "--untracked-files=all"]).stdout;
    let (sc, sn) = (status(&s.command), status(&s.native));
    if sc != sn {
        out.push_str(&format!("STATUS DIFFERS\n  git: {}\n  ours: {}\n", sc.trim(), sn.trim()));
    }
    let stage = |dir: &Path| git_try(dir, &["ls-files", "--stage"]).stdout;
    let (ic, inn) = (stage(&s.command), stage(&s.native));
    if ic != inn {
        out.push_str(&format!("INDEX DIFFERS\n  git: {}\n  ours: {}\n", ic.trim(), inn.trim()));
    }
    if out.is_empty() { "SAME".to_string() } else { out }
}

fn shown<T: std::fmt::Debug>(r: &anyhow::Result<T>) -> String {
    match r {
        Ok(v) => format!("Ok({v:?})"),
        Err(e) => format!("Err({:#})", e).replace('\n', " / "),
    }
}

fn say(topic: &str, text: impl std::fmt::Display) {
    eprintln!("RVS {topic}: {text}");
}

/// Both sides ended the same way and left the same repository.
fn judge(what: &str, git_ok: bool, ours_ok: bool, s: &Sides) {
    assert_eq!(git_ok, ours_ok, "{what}: Git ok {git_ok}, ours ok {ours_ok}");
    assert_eq!(compare(s), "SAME", "{what}");
}

fn conflicted(d: &Path, ours: &dyn Fn(&Path), theirs: &dyn Fn(&Path)) {
    git_ok(d, &["switch", "-q", "-c", "theirs"]);
    theirs(d);
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 60, &["commit", "-q", "-m", "theirs"]);
    git_ok(d, &["switch", "-q", "main"]);
    ours(d);
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, T0 + 120, &["commit", "-q", "-m", "ours"]);
    let merged = git_dated_try(d, T0 + 180, &["merge", "theirs"]);
    assert!(!merged.ok(), "the fixture must conflict: {}", merged.text());
}

fn take_pair(label: &str, setup: &dyn Fn(&Path), path: &str, side: ConflictSide) -> Sides {
    let s = sides(&format!("rvs_take_{}", label.replace(' ', "_")), setup);
    let e = oracle(T0 + 800).take_conflict_side(&location(&s.command), path, side, &Cancel::new());
    let ours = native_dated(T0 + 800);
    let a = ours.take_conflict_side(&location(&s.native), path, side, &Cancel::new());
    say(&format!("take {label} {side:?}"), format!("git {} | ours {}", shown(&e), shown(&a)));
    judge(&format!("take {label} {side:?}"), e.is_ok(), a.is_ok(), &s);
    s
}

/// What Git does with each attribute line, whatever `core.autocrlf` says: `ours` holds CRLF, `theirs` does not.
fn attribute_case(attributes: &str, autocrlf: &str) {
    for side in [ConflictSide::Ours, ConflictSide::Theirs] {
        take_pair(
            &format!("{} autocrlf {autocrlf}", attributes.trim().replace(|c: char| !c.is_ascii_alphanumeric(), "_")),
            &|d: &Path| {
                conflicted(d, &|d| write(d, "a.txt", "ours\r\nline\r\n"), &|d| write(d, "a.txt", "theirs\nline\n"));
                git_ok(d, &["config", "core.autocrlf", autocrlf]);
                write(d, ".git/info/attributes", attributes);
            },
            "a.txt",
            side,
        );
    }
}

#[test]
fn a_text_value_git_does_not_know_is_unspecified() {
    for attributes in
        ["*.txt text=foo\n", "*.txt text=AUTO\n", "*.txt text=Input\n", "*.txt text=auto\n", "*.txt text=input\n"]
    {
        for autocrlf in ["true", "false"] {
            attribute_case(attributes, autocrlf);
        }
    }
}

#[test]
fn a_crlf_value_git_does_not_know_is_unspecified() {
    for attributes in ["*.txt crlf=foo\n", "*.txt crlf=auto\n"] {
        for autocrlf in ["true", "false"] {
            attribute_case(attributes, autocrlf);
        }
    }
}

#[test]
fn an_eol_value_git_does_not_know_is_unspecified() {
    for attributes in ["*.txt eol=foo\n", "*.txt eol=LF\n", "*.txt text=foo eol=crlf\n", "*.txt text=auto eol=foo\n"] {
        for autocrlf in ["true", "false"] {
            attribute_case(attributes, autocrlf);
        }
    }
}

#[test]
fn an_attribute_from_a_macro_is_read_as_git_reads_it() {
    for attributes in [
        "[attr]mytext text=auto\n*.txt mytext\n",
        "[attr]mytext text=foo\n*.txt mytext\n",
        "[attr]mytext -text\n*.txt mytext\n",
    ] {
        for autocrlf in ["true", "false"] {
            attribute_case(attributes, autocrlf);
        }
    }
}

/// `.gitattributes` differs between the working folder and the index: `git add` reads the working file first and the
/// index's copy only where the working folder has none.
#[test]
fn a_gitattributes_file_that_differs_between_the_worktree_and_the_index_is_read_as_git_reads_it() {
    let cases: [(&str, Option<&str>); 3] =
        [("*.txt text=auto\n", Some("*.txt text=input\n")), ("*.txt text=auto\n", None), ("*.txt -text\n", None)];
    for (committed, worktree) in cases {
        for autocrlf in ["true"] {
            for side in [ConflictSide::Ours, ConflictSide::Theirs] {
                take_pair(
                    &format!(
                        "gitattributes {} then {} autocrlf {autocrlf}",
                        committed.trim().replace([' ', '*', '='], "_"),
                        worktree.map_or("none".to_string(), |w| w.trim().replace([' ', '*', '='], "_"))
                    ),
                    &|d: &Path| {
                        conflicted(
                            d,
                            &|d| {
                                write(d, ".gitattributes", committed);
                                write(d, "a.txt", "ours\r\nline\r\n");
                            },
                            &|d| write(d, "a.txt", "theirs\nline\n"),
                        );
                        git_ok(d, &["config", "core.autocrlf", autocrlf]);
                        match worktree {
                            Some(text) => write(d, ".gitattributes", text),
                            None => std::fs::remove_file(d.join(".gitattributes")).unwrap(),
                        }
                    },
                    "a.txt",
                    side,
                );
            }
        }
    }
}

/// S1: when the conflicted path is a `.gitattributes` itself, Git has unlinked its working copy (the markers file) before it
/// reads the attributes, so the index decides: stage 0, else stage 2 (ours), whichever side is taken.
#[test]
fn a_conflicted_gitattributes_is_written_by_the_index_copy_of_itself() {
    let cases = [
        ("/.gitattributes eol=crlf\na.txt -text\n", "/.gitattributes eol=lf\na.txt -text\n"),
        ("/.gitattributes eol=lf\nb.txt -text\n", "/.gitattributes eol=crlf\nb.txt -text\n"),
        ("* text eol=crlf\n", "* text eol=lf\n"),
        ("* text eol=lf\n", "* text eol=crlf\n"),
    ];
    for (ours, theirs) in cases {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(
                &format!(
                    "gitattributes itself {} vs {}",
                    ours.replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
                    theirs.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
                ),
                &|d: &Path| {
                    conflicted(d, &|d| write(d, ".gitattributes", ours), &|d| write(d, ".gitattributes", theirs));
                },
                ".gitattributes",
                side,
            );
        }
    }
}

/// P2: `ident` collapses the `$Id: ... $` the checkout expanded, also when the "ours" copy keeps its CRLF.
#[test]
fn an_ident_keyword_is_collapsed_when_a_taken_side_is_staged() {
    for attributes in ["*.txt ident\n", "*.txt ident text=auto\n"] {
        attribute_case_with(attributes, "true", "ident $Id$\r\nline\r\n", "theirs $Id$\nline\n");
    }
}

/// O2: taking a side under `core.safecrlf=true` (and `warn`) with an "ours" copy of mixed line endings. Git never cleans the
/// file that holds the markers (`git checkout --ours` only overwrites it); libgit2's `add_path` hashed it and stopped the
/// take with a refusal Git does not make. The file is now cleaned only by the Cleaner, so the two end the same.
#[test]
fn core_safecrlf_does_not_stop_a_take_over_a_marker_file_as_git_does_not() {
    for safecrlf in ["true", "warn"] {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(
                &format!("o2 safecrlf {safecrlf}"),
                &|d: &Path| {
                    conflicted(d, &|d| write(d, "a.txt", "ours\r\nline\r\n"), &|d| write(d, "a.txt", "theirs\nline\n"));
                    git_ok(d, &["config", "core.autocrlf", "true"]);
                    git_ok(d, &["config", "core.safecrlf", safecrlf]);
                },
                "a.txt",
                side,
            );
        }
    }
}

/// The attributes say whose files Git LFS has, as with `git add`. A text that only looks like a pointer is a text: its side is
/// taken, whether or not somebody worked on the file.
#[test]
fn a_side_of_a_text_like_a_pointer_is_taken_as_a_text() {
    let like = |digit: &str| {
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 12345\n", digit.repeat(64))
    };
    for is_edited in [false, true] {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(
                &format!("like a pointer, edited {is_edited}"),
                &|d: &Path| {
                    conflicted(d, &|d| write(d, "like.txt", &like("2")), &|d| write(d, "like.txt", &like("1")));
                    if is_edited {
                        write(d, "like.txt", "mine\n");
                    }
                },
                "like.txt",
                side,
            );
        }
    }
}

/// P3: an "ours" copy with a control character looks binary to Git, so its CRLF does not keep the staged copy as it is.
#[test]
fn an_ours_copy_that_looks_binary_does_not_keep_its_crlf() {
    attribute_case_with("*.txt text=auto\n", "true", "ours\u{1}\u{1}\u{1}\r\nline\r\n", "theirs\nline\n");
    attribute_case_with("", "true", "ours\u{7f}\u{7f}\u{7f}\r\nline\r\n", "theirs\nline\n");
}

fn attribute_case_with(attributes: &str, autocrlf: &str, ours: &'static str, theirs: &'static str) {
    for side in [ConflictSide::Ours, ConflictSide::Theirs] {
        take_pair(
            &format!(
                "{} autocrlf {autocrlf} {}",
                attributes.trim().replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
                ours.len()
            ),
            &|d: &Path| {
                conflicted(d, &|d| write(d, "a.txt", ours), &|d| write(d, "a.txt", theirs));
                git_ok(d, &["config", "core.autocrlf", autocrlf]);
                write(d, ".git/info/attributes", attributes);
            },
            "a.txt",
            side,
        );
    }
}

/// P1: `.gitattributes` is itself conflicted (or deleted by one side) and its working copy is gone: Git reads stage 2 of it,
/// else stage 0, for the other files, both for the file it writes and for the file it replaces; libgit2 read stage 0 only.
#[test]
fn a_conflicted_gitattributes_missing_from_the_working_folder_decides_for_the_other_files() {
    let crlf = Some("*.txt eol=crlf\n");
    let lf = Some("*.txt eol=lf\n");
    let cases: [(Option<&str>, Option<&str>, &str); 5] = [
        (crlf, lf, "deleted"),
        (lf, crlf, "deleted"),
        (None, crlf, "deleted"),
        (crlf, None, "deleted"),
        (crlf, lf, "markers"),
    ];
    for (ours_attr, theirs_attr, worktree) in cases {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            let name = |a: Option<&str>| {
                a.map_or("deleted".to_string(), |t| t.trim().replace(|c: char| !c.is_ascii_alphanumeric(), "_"))
            };
            take_pair(
                &format!("conflicted gitattributes ours {} theirs {} {worktree}", name(ours_attr), name(theirs_attr)),
                &|d: &Path| {
                    write(d, ".gitattributes", "*.txt text\n");
                    git_ok(d, &["add", "-A"]);
                    git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "attributes"]);
                    let put = |d: &Path, text: Option<&str>| match text {
                        Some(t) => write(d, ".gitattributes", t),
                        None => std::fs::remove_file(d.join(".gitattributes")).unwrap(),
                    };
                    conflicted(
                        d,
                        &|d| {
                            put(d, ours_attr);
                            write(d, "a.txt", "ours\nline\n");
                        },
                        &|d| {
                            put(d, theirs_attr);
                            write(d, "a.txt", "theirs\nline\n");
                        },
                    );
                    if worktree == "deleted" {
                        let _ = std::fs::remove_file(d.join(".gitattributes"));
                    }
                },
                "a.txt",
                side,
            );
        }
    }
}

/// The `.gitattributes` in conflict is that of a folder above the file, and the one above it says something else. Where the
/// working folder has neither, Git reads stage 2 of the first and stage 0 of the second; one that is there is read before both.
/// A folder beside the path has no say.
#[test]
fn a_conflicted_gitattributes_of_a_folder_above_the_file_decides_as_in_git() {
    let (crlf, lf) = (Some("*.txt eol=crlf\n"), Some("*.txt eol=lf\n"));
    for place in ["sub/.gitattributes", "sub/deep/.gitattributes"] {
        for (at, (ours_attr, theirs_attr)) in
            [(crlf, lf), (lf, crlf), (None, crlf), (crlf, None)].into_iter().enumerate()
        {
            for (disk, is_new) in [("gone", false), ("gone", true), ("edited", false)] {
                // (one that both sides bring has no stage 1)
                if is_new && (ours_attr.is_none() || theirs_attr.is_none()) {
                    continue;
                }
                for side in [ConflictSide::Ours, ConflictSide::Theirs] {
                    take_pair(
                        &format!("{} above {at} {disk} new {is_new}", place.replace(['/', '.'], "_")),
                        &|d: &Path| {
                            write(d, ".gitattributes", if at % 2 == 0 { "*.txt eol=lf\n" } else { "*.txt eol=crlf\n" });
                            write(d, "beside/.gitattributes", "*.txt -text\n");
                            write(d, "sub/deep/c.txt", "base\nline\n");
                            if !is_new {
                                write(d, place, "*.txt text\n");
                            }
                            git_ok(d, &["add", "-A"]);
                            git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "attributes"]);
                            let put = |d: &Path, text: Option<&str>| match text {
                                Some(text) => write(d, place, text),
                                None => std::fs::remove_file(d.join(place)).unwrap(),
                            };
                            conflicted(
                                d,
                                &|d| {
                                    put(d, ours_attr);
                                    write(d, "sub/deep/c.txt", "ours\nline\n");
                                },
                                &|d| {
                                    put(d, theirs_attr);
                                    write(d, "sub/deep/c.txt", "theirs\nline\n");
                                },
                            );
                            let _ = std::fs::remove_file(d.join(".gitattributes"));
                            match disk {
                                "gone" => drop(std::fs::remove_file(d.join(place))),
                                _ => write(d, place, "*.txt -text\n"),
                            }
                        },
                        "sub/deep/c.txt",
                        side,
                    );
                }
            }
        }
    }
}

/// An index can hold a `.gitattributes` as a plain entry and in conflict at once (`update-index --index-info` makes one): Git reads
/// the plain entry of it, whatever the version of "ours" says.
#[test]
fn a_gitattributes_that_is_there_plainly_and_in_conflict_is_read_from_the_plain_entry() {
    for (place, path) in [(".gitattributes", "a.txt"), ("sub/.gitattributes", "sub/c.txt")] {
        for (plain, ours) in [("*.txt eol=crlf\n", "*.txt eol=lf\n"), ("*.txt eol=lf\n", "*.txt eol=crlf\n")] {
            for side in [ConflictSide::Ours, ConflictSide::Theirs] {
                take_pair(
                    &format!(
                        "{} plainly {}",
                        place.replace(['/', '.'], "_"),
                        plain.trim().replace([' ', '*', '.', '='], "_")
                    ),
                    &|d: &Path| {
                        conflicted(d, &|d| write(d, path, "ours\nline\n"), &|d| write(d, path, "theirs\nline\n"));
                        let mut lines = String::new();
                        for (stage, text) in [(0, plain), (2, ours), (3, "*.txt -text\n")] {
                            write(d, ".git/text", text);
                            let id = git_ok(d, &["hash-object", "-w", "--no-filters", "--", ".git/text"]);
                            lines += &format!("100644 {} {stage}\t{place}\n", id.trim());
                        }
                        std::fs::remove_file(d.join(".git/text")).unwrap();
                        write(d, ".git/lines", &lines);
                        let input = std::fs::File::open(d.join(".git/lines")).unwrap();
                        let done = common::command()
                            .current_dir(d)
                            .args(["update-index", "--index-info"])
                            .stdin(input)
                            .status();
                        assert!(done.unwrap().success());
                        std::fs::remove_file(d.join(".git/lines")).unwrap();
                        let held = git_ok(d, &["ls-files", "--stage", "--", place]);
                        assert_eq!(held.lines().count(), 3, "{held}");
                    },
                    path,
                    side,
                );
            }
        }
    }
}

/// R1: the `.gitattributes` taken is in a folder, and the root's working copy differs from the root's index copy. Only the
/// taken file's own working copy is gone (Git unlinked it); the root's is read first, as `git add` reads it.
#[test]
fn a_taken_gitattributes_in_a_folder_is_written_by_the_working_copy_of_the_root_one() {
    for (root_index, root_working) in [("eol=crlf", "eol=lf"), ("eol=lf", "eol=crlf")] {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(
                &format!("take sub gitattributes root index {root_index} working {root_working}"),
                &|d: &Path| {
                    write(d, ".gitattributes", &format!(".gitattributes {root_index}\n"));
                    write(d, "sub/.gitattributes", "*.txt -text\n");
                    git_ok(d, &["add", "-A"]);
                    git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "attributes"]);
                    conflicted(d, &|d| write(d, "sub/.gitattributes", "*.txt text\n"), &|d| {
                        write(d, "sub/.gitattributes", "*.txt text=auto\n")
                    });
                    write(d, ".gitattributes", &format!(".gitattributes {root_working}\n"));
                },
                "sub/.gitattributes",
                side,
            );
        }
    }
}

/// O1: a taken `.gitattributes` that the index holds neither as stage 0 nor as stage 2 (ours deleted it, theirs' copy is on
/// the disk): Git has unlinked that copy and finds no rules; the disk copy is not read in its place. (The other way
/// round, theirs deleted and ours' copy on the disk, differs in a file that Git rewrites and this engine leaves as it is
/// because it already equals the side: not covered here.)
#[test]
fn a_taken_gitattributes_that_the_index_does_not_hold_is_written_without_rules() {
    let cases = [(None, Some(".gitattributes eol=crlf\n"))];
    for (ours, theirs) in cases {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            take_pair(
                &format!("take gitattributes modify delete ours {} theirs {}", ours.is_some(), theirs.is_some()),
                &|d: &Path| {
                    write(d, ".gitattributes", ".gitattributes -text\n");
                    git_ok(d, &["add", "-A"]);
                    git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "attributes"]);
                    let put = |d: &Path, text: Option<&str>| match text {
                        Some(t) => write(d, ".gitattributes", t),
                        None => std::fs::remove_file(d.join(".gitattributes")).unwrap(),
                    };
                    conflicted(d, &|d| put(d, ours), &|d| put(d, theirs));
                },
                ".gitattributes",
                side,
            );
        }
    }
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
