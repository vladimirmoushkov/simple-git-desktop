//! One scenario per kind of path or setting the lead's list names, each against Git's command route.

use crate::compare::*;
use crate::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::switch_branch;
use std::path::Path;

fn rm(dir: &Path, name: &str) {
    std::fs::remove_file(dir.join(name)).unwrap();
}

fn mv(dir: &Path, from: &str, to: &str) {
    if let Some(parent) = dir.join(to).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::rename(dir.join(from), dir.join(to)).unwrap();
}

/// `blob` of `text` written to both copies' object stores; its id.
fn blob(dir: &Path, text: &str) -> String {
    let path = dir.join("blob.tmp");
    std::fs::write(&path, text).unwrap();
    let id = git_ok(dir, &["hash-object", "-w", "--", "blob.tmp"]).trim().to_string();
    std::fs::remove_file(path).unwrap();
    id
}

fn done(outcome: Outcome) {
    assert_eq!(outcome, Outcome::Done);
}

#[test]
fn modified_added_deleted_and_nested_files() {
    let rig = Rig::based("sc_basic");
    rig.both(|d| {
        write(d, "a.txt", "a changed\n");
        write(d, "new.txt", "new\n");
        write(d, "dir/deep/n.txt", "nested\n");
        rm(d, "b.txt");
    });
    done(rig.stage("stage four kinds", &["a.txt", "new.txt", "dir/deep/n.txt", "b.txt"]));
    done(rig.unstage("unstage them again", &["a.txt", "new.txt", "dir/deep/n.txt", "b.txt"]));
    done(rig.stage("stage one", &["dir/deep/n.txt"]));
    done(rig.stage("stage the same again", &["dir/deep/n.txt"]));
    done(rig.unstage("unstage an unchanged path", &["a.txt"]));
}

#[test]
fn renames_stage_and_unstage_both_paths() {
    let rig = Rig::based("sc_rename");
    rig.both(|d| mv(d, "a.txt", "moved/a2.txt"));
    done(rig.stage("stage a rename", &["a.txt", "moved/a2.txt"]));
    done(rig.unstage("unstage the rename", &["moved/a2.txt"]));
    done(rig.stage("stage it again", &["a.txt", "moved/a2.txt"]));
    // renamed and edited
    rig.both(|d| write(d, "moved/a2.txt", "a\nmore\n"));
    done(rig.stage("stage the edit", &["moved/a2.txt"]));
    done(rig.unstage("unstage rename and edit", &["moved/a2.txt"]));
}

#[test]
fn a_file_becomes_a_folder_and_back() {
    let rig = Rig::based("sc_dirfile");
    rig.both(|d| {
        rm(d, "a.txt");
        write(d, "a.txt/inner.txt", "inside\n");
    });
    done(rig.stage("file to folder", &["a.txt", "a.txt/inner.txt"]));
    // Git puts HEAD's file where the folder is before it looks for matches: the folder's file matches nothing then
    let outcome = rig.unstage("folder to file, unstaged together", &["a.txt/inner.txt", "a.txt"]);
    assert!(matches!(outcome, Outcome::Git { code: 1, .. }), "{outcome:?}");
    done(rig.unstage("the folder's file alone", &["a.txt/inner.txt"]));
    done(rig.unstage("the deleted file", &["a.txt"]));
    rig.both(|d| {
        std::fs::remove_dir_all(d.join("a.txt")).unwrap();
        write(d, "a.txt", "a again\n");
    });
    done(rig.stage("restored as a file", &["a.txt"]));
    rig.both(|d| {
        write(d, "sub/x.txt", "x\n");
    });
    rig.commit_all("sub", T0 + 300);
    rig.both(|d| {
        std::fs::remove_dir_all(d.join("sub")).unwrap();
        write(d, "sub", "now a file\n");
    });
    done(rig.stage("folder to file", &["sub", "sub/x.txt"]));
}

#[test]
fn a_folder_named_whole() {
    let rig = Rig::based("sc_folder");
    rig.both(|d| {
        write(d, "d/one.txt", "1\n");
        write(d, "d/two/three.txt", "3\n");
        write(d, "d/.gitignore", "skip.txt\n");
        write(d, "d/skip.txt", "ignored\n");
    });
    done(rig.stage("a folder", &["d"]));
    rig.both(|d| {
        rm(d, "d/one.txt");
        write(d, "d/two/three.txt", "3 edited\n");
        write(d, "d/four.txt", "4\n");
    });
    done(rig.stage("a folder with changes, deletions and additions", &["d"]));
    done(rig.unstage("a folder, unstaged", &["d"]));
}

#[test]
fn mode_changes_and_core_filemode() {
    for filemode in ["true", "false"] {
        let rig = Rig::based(&format!("sc_mode_{filemode}"));
        rig.config("core.filemode", filemode);
        rig.both(|d| {
            git_ok(d, &["update-index", "--chmod=+x", "a.txt"]);
        });
        done(rig.unstage(&format!("filemode {filemode}: an executable bit staged, then unstaged"), &["a.txt"]));
        rig.both(|d| {
            git_ok(d, &["update-index", "--chmod=+x", "a.txt"]);
            write(d, "a.txt", "a edited\n");
        });
        rig.commit_all("exec", T0 + 400);
        rig.both(|d| write(d, "a.txt", "a edited again\n"));
        done(rig.stage(&format!("filemode {filemode}: an edit of an executable file"), &["a.txt"]));
        rig.both(|d| write(d, "b.txt", "b edited\n"));
        done(rig.stage(&format!("filemode {filemode}: an edit of a normal file"), &["b.txt"]));
        done(rig.unstage(&format!("filemode {filemode}: unstage the edit of the executable"), &["a.txt"]));
    }
}

#[test]
fn links_with_and_without_symlink_support() {
    let rig = Rig::based("sc_links");
    rig.config("core.symlinks", "false");
    rig.both(|d| {
        let id = blob(d, "a.txt");
        git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("120000,{id},link")]);
        git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "link"]);
        // with core.symlinks=false a link is checked out as a file that holds its target
        write(d, "link", "b.txt");
    });
    done(rig.stage("an edited link file keeps the link mode", &["link"]));
    done(rig.unstage("and unstaged", &["link"]));
    // a real link, where this machine can make one
    let made = {
        let rig = Rig::based("sc_links_real");
        let all = std::cell::Cell::new(true);
        rig.both(|d| {
            let _ = std::fs::remove_file(d.join("real"));
            #[cfg(windows)]
            let result = std::os::windows::fs::symlink_file("a.txt", d.join("real"));
            #[cfg(not(windows))]
            let result = std::os::unix::fs::symlink("a.txt", d.join("real"));
            if result.is_err() {
                all.set(false);
            }
        });
        let all = all.get();
        if all {
            rig.config("core.symlinks", "true");
            done(rig.stage("a new link", &["real"]));
            rig.commit_all("real link", T0 + 600);
            rig.both(|d| {
                let _ = std::fs::remove_file(d.join("real"));
                #[cfg(windows)]
                let _ = std::os::windows::fs::symlink_file("b.txt", d.join("real"));
                #[cfg(not(windows))]
                let _ = std::os::unix::fs::symlink("b.txt", d.join("real"));
            });
            done(rig.stage("a changed link", &["real"]));
        }
        all
    };
    evidence("staging", format!("real symbolic links on this machine: {made}"));
}

#[test]
fn unborn_branch() {
    let rig = Rig::empty("sc_unborn");
    rig.both(|d| {
        write(d, "one.txt", "1\n");
        write(d, "dir/two.txt", "2\n");
        write(d, "dir/three.txt", "3\n");
    });
    done(rig.stage("first files", &["one.txt", "dir/two.txt", "dir/three.txt"]));
    done(rig.unstage("rm --cached one file", &["one.txt"]));
    assert!(matches!(rig.unstage("a path the index lacks", &["nothing.txt"]), Outcome::Git { .. }));
    assert!(matches!(rig.unstage("a folder without -r", &["dir"]), Outcome::Git { .. }));
    done(rig.unstage("the rest", &["dir/two.txt", "dir/three.txt"]));
    done(rig.stage("again", &["dir/two.txt"]));
}

#[test]
fn intent_to_add() {
    let rig = Rig::based("sc_ita");
    rig.both(|d| {
        write(d, "n.txt", "planned\n");
        git_ok(d, &["add", "-N", "n.txt"]);
        write(d, "n.txt", "planned and written\n");
    });
    done(rig.stage("intent-to-add becomes a real entry", &["n.txt"]));
    let rig = Rig::based("sc_ita_un");
    rig.both(|d| {
        write(d, "n.txt", "planned\n");
        git_ok(d, &["add", "-N", "n.txt"]);
    });
    done(rig.unstage("intent-to-add unstaged", &["n.txt"]));
}

fn conflict(rig: &Rig) {
    rig.both(|d| {
        write(d, "f.txt", "base\n");
        git_ok(d, &["add", "f.txt"]);
        git_dated_ok(d, T0 + 700, &["commit", "-q", "-m", "f"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        write(d, "f.txt", "side\n");
        git_dated_ok(d, T0 + 800, &["commit", "-qam", "side"]);
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "f.txt", "main\n");
        git_dated_ok(d, T0 + 900, &["commit", "-qam", "main"]);
        let merge = git_try_env(d, &dated(T0 + 1000), &["merge", "side"]);
        assert_eq!(merge.code, 1, "{}", merge.text());
    });
}

#[test]
fn conflicts_are_resolved_by_staging_and_unstage_has_gits_answer() {
    let rig = Rig::based("sc_conflict_stage");
    conflict(&rig);
    rig.both(|d| write(d, "f.txt", "resolved\n"));
    done(rig.stage("stage resolves a conflict", &["f.txt"]));
    let rig = Rig::based("sc_conflict_unstage");
    conflict(&rig);
    done(rig.unstage("unstage a conflicted path", &["f.txt"]));
    let rig = Rig::based("sc_conflict_deleted");
    conflict(&rig);
    rig.both(|d| rm(d, "f.txt"));
    done(rig.stage("a conflicted file deleted", &["f.txt"]));
}

pub fn nested_repository(dir: &Path, name: &str, commits: bool) {
    std::fs::create_dir_all(dir.join(name)).unwrap();
    let inner = dir.join(name);
    git_ok(&inner, &["init", "-q", "--initial-branch=main"]);
    git_ok(&inner, &["config", "user.name", COMMITTER.0]);
    git_ok(&inner, &["config", "user.email", COMMITTER.1]);
    if commits {
        write(&inner, "in.txt", "inside\n");
        git_ok(&inner, &["add", "in.txt"]);
        git_dated_ok(&inner, T0 + 1100, &["commit", "-q", "-m", "inner"]);
    }
}

#[test]
fn an_embedded_repository_becomes_a_pointer() {
    let rig = Rig::based("sc_embedded");
    rig.both(|d| nested_repository(d, "inner", true));
    done(rig.stage("an embedded repository", &["inner"]));
    let rig = Rig::based("sc_embedded_unborn");
    rig.both(|d| nested_repository(d, "empty", false));
    let outcome = rig.stage("an embedded repository without a commit", &["empty"]);
    assert!(matches!(outcome, Outcome::Git { code: 128, .. }), "{outcome:?}");
}

/// Git records the folder's own stat data in a pointer's entry, the change time among them (`st_ctime`, not the time of
/// birth). Both stage the same folder of the same repository, so every field must be the same.
#[test]
fn the_entry_of_a_pointer_holds_the_stat_data_git_records() {
    let rig = Rig::based("sc_pointer_stat");
    rig.both(|d| nested_repository(d, "inner", true));
    done(rig.stage("an embedded repository", &["inner"]));
    let dir = &rig.pair.native;
    let entry = || git_ok(dir, &["ls-files", "--stage", "--debug", "--", "inner"]);
    let ours = entry();
    assert_eq!(git_ok(dir, &["diff-files"]), "", "after our staging");
    git_ok(dir, &["rm", "-q", "-f", "--cached", "inner"]);
    git_ok(dir, &["add", "inner"]);
    assert_eq!(ours, entry(), "the entry: ours, then Git's");
    assert_eq!(git_ok(dir, &["diff-files"]), "", "after Git's staging");
}

/// Git stops with nothing changed, also when only a folder is named: a conflict must not go without a word.
#[test]
fn a_conflict_in_a_file_that_head_lacks_is_not_unstaged() {
    let rig = Rig::based("sc_conflict_gone");
    rig.both(|d| {
        let all = |text: &str| ["b.txt", "a.txt", "d/c.txt"].iter().for_each(|name| write(d, name, text));
        let commit = |at: i64| {
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + at, &["commit", "-q", "-m", "next"]);
        };
        all("base\n");
        commit(700);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        all("side\n");
        commit(710);
        git_ok(d, &["switch", "-q", "main"]);
        git_ok(d, &["rm", "-q", "b.txt", "a.txt", "d/c.txt"]);
        commit(720);
        assert!(!git_try(d, &["merge", "side"]).ok());
        git_ok(d, &["merge", "--quit"]);
        write(d, "new.txt", "new\n");
        git_ok(d, &["add", "new.txt"]);
    });
    let before = git_ok(&rig.pair.native, &["ls-files", "--stage"]);
    for paths in [&["b.txt"][..], &["new.txt", "b.txt", "a.txt"], &["d"], &["b.txt", "nothing-there"]] {
        let outcome = rig.unstage(&format!("{paths:?}"), paths);
        assert!(matches!(outcome, Outcome::Git { code: 1, .. }), "{paths:?}: {outcome:?}");
        assert_eq!(git_ok(&rig.pair.native, &["ls-files", "--stage"]), before, "{paths:?}");
    }
    done(rig.unstage("the other file alone", &["new.txt"]));
}

/// Many entries go in one call, with others between them that stay, and conflicts among them.
#[test]
fn many_scattered_entries_and_conflicts_are_unstaged_as_by_git() {
    let rig = Rig::based("sc_many_scattered");
    rig.both(|d| {
        let commit = |at: i64| {
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, T0 + at, &["commit", "-q", "-m", "next"]);
        };
        let both = |text: &str| (0..5).for_each(|n| write(d, &format!("both{n}.txt"), &format!("{text} {n}\n")));
        both("base");
        commit(700);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        both("side");
        commit(710);
        git_ok(d, &["switch", "-q", "main"]);
        both("main");
        commit(720);
        // (it stops with the conflicts, and the merge is forgotten so that only the index knows of them)
        assert!(!git_try(d, &["merge", "side"]).ok());
        git_ok(d, &["merge", "--quit"]);
        for n in 0..300 {
            for name in [format!("d{}/f{n}.txt", n % 7), format!("d{}.x{n}", n % 7), format!("z{n}")] {
                write(d, &name, &name);
            }
        }
        git_ok(d, &["add", "--", "d*", "z*"]);
        assert_eq!(git_ok(d, &["ls-files", "--unmerged"]).lines().count(), 15);
    });
    let mut paths: Vec<String> = (0..5).map(|n| format!("both{n}.txt")).collect();
    paths.extend((0..300).filter(|n| n % 3 != 0).flat_map(|n| [format!("d{}/f{n}.txt", n % 7), format!("z{n}")]));
    paths.extend((0..300).filter(|n| n % 5 == 0).map(|n| format!("d{}.x{n}", n % 7)));
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    done(rig.unstage("many scattered entries and conflicts", &paths));
    let record = git_ok(&rig.pair.native, &["ls-files", "--resolve-undo"]);
    assert_eq!(record.lines().count(), 15, "the record must have something to compare");
}

#[test]
fn a_submodule_pointer_moves_and_is_unstaged() {
    let rig = Rig::based("sc_pointer");
    rig.both(|d| nested_repository(d, "sub", true));
    done(rig.stage("add the pointer", &["sub"]));
    rig.commit_all("pointer", T0 + 1200);
    rig.both(|d| {
        let inner = d.join("sub");
        write(&inner, "in.txt", "inside, edited\n");
        git_dated_ok(&inner, T0 + 1300, &["commit", "-qam", "inner 2"]);
    });
    done(rig.stage("move the pointer", &["sub"]));
    done(rig.unstage("unstage the pointer", &["sub"]));
}

#[test]
fn ignored_files_named_explicitly() {
    let rig = Rig::based("sc_ignored");
    rig.both(|d| {
        write(d, ".gitignore", "*.log\n");
        write(d, "x.log", "log\n");
        write(d, "c.txt", "c\n");
    });
    let outcome = rig.stage("an ignored and a normal file", &["x.log", "c.txt"]);
    assert!(matches!(outcome, Outcome::Git { code: 1, .. }), "{outcome:?}");
    let outcome = rig.stage("only the ignored one", &["x.log"]);
    assert!(matches!(outcome, Outcome::Git { code: 1, .. }), "{outcome:?}");
}

/// Git names the topmost ignored folder, not the file in it, and says nothing about ignored files met while it walks a
/// folder; a `!` rule and a rule that ends in a slash are Git's, not libgit2's.
#[test]
fn an_ignored_folder_is_the_name_git_reports() {
    let rig = Rig::based("sc_ignored_folder");
    rig.both(|d| {
        write(d, ".gitignore", "ign/\n*.log\nlogs/*\n!logs/.gitkeep\ndeep/*/\nbin/*\n!bin/tool.sh\n");
        write(d, "ign/a.txt", "a\n");
        write(d, "ign/b.txt", "b\n");
        write(d, "sub/x.log", "x\n");
        write(d, "sub/y.txt", "y\n");
        write(d, "logs/a.log", "a\n");
        write(d, "logs/.gitkeep", "k\n");
        write(d, "deep/a/f", "f\n");
        write(d, "deep/h.txt", "h\n");
        write(d, "bin/tool.sh", "t\n");
        write(d, "bin/other", "o\n");
    });
    for (what, paths) in [
        ("a file in an ignored folder", vec!["ign/a.txt"]),
        ("two files in it", vec!["ign/a.txt", "ign/b.txt"]),
        ("the folder and a file in it", vec!["ign", "ign/a.txt"]),
        ("an ignored file in a folder that is not", vec!["sub/x.log", "sub/y.txt"]),
        ("a folder with an ignored file", vec!["sub"]),
        ("a file below a folder rule with a star", vec!["deep/a/f"]),
        ("a folder the rule with a star ignores", vec!["deep/a"]),
        ("a folder that holds one", vec!["deep"]),
        ("a file a ! rule takes back", vec!["logs/.gitkeep", "logs/a.log"]),
        ("a folder with a taken-back file", vec!["logs"]),
        ("the other form of the same rule", vec!["bin/tool.sh", "bin/other"]),
    ] {
        rig.stage(what, &paths);
        rig.both(|d| {
            git_ok(d, &["reset", "-q"]);
        });
    }
}

/// A tracked file in a folder the rules ignore is staged, and Git still names the folder in its hint.
#[test]
fn a_tracked_file_in_an_ignored_folder_is_staged_and_the_folder_named() {
    let rig = Rig::based("sc_ignored_folder_tracked");
    rig.both(|d| {
        write(d, "trk/y/a.txt", "a\n");
        write(d, "trk/b.txt", "b\n");
        git_ok(d, &["add", "trk"]);
        git_dated_ok(d, 1_700_000_500, &["commit", "-q", "-m", "trk"]);
        write(d, ".gitignore", "*/\n");
        write(d, "trk/y/a.txt", "a edited\n");
        write(d, "trk/new.txt", "n\n");
        write(d, "top.txt", "t\n");
    });
    for (what, paths) in [
        ("a tracked file below an ignored folder", vec!["trk/y/a.txt"]),
        ("with a normal file", vec!["trk/y/a.txt", "top.txt"]),
        ("the folder", vec!["trk"]),
        ("a new file in it", vec!["trk/new.txt"]),
    ] {
        rig.stage(what, &paths);
        rig.both(|d| {
            git_ok(d, &["reset", "-q"]);
        });
    }
}

#[test]
fn a_tracked_file_that_is_now_ignored_is_still_staged() {
    let rig = Rig::based("sc_ignored_tracked");
    rig.both(|d| {
        write(d, ".gitignore", "a.txt\n");
        write(d, "a.txt", "a edited\n");
    });
    done(rig.stage("tracked and ignored", &["a.txt"]));
}

#[test]
fn autocrlf_and_line_end_attributes() {
    let files: [(&str, &[u8]); 6] = [
        ("lf.txt", b"one\ntwo\n"),
        ("crlf.txt", b"one\r\ntwo\r\n"),
        ("mixed.txt", b"one\r\ntwo\nthree\r\n"),
        ("cr.txt", b"one\rtwo\r"),
        ("bin.dat", b"\x00\x01\x02\r\n\x03"),
        ("none.txt", b"no newline at all"),
    ];
    let settings: [(&str, &str, &str); 7] = [
        ("true", "", ""),
        ("input", "", ""),
        ("false", "", ""),
        ("false", "*.txt text\n", ""),
        ("false", "*.txt text eol=crlf\n", ""),
        ("false", "* text=auto\n", ""),
        ("true", "*.txt -text\n", ""),
    ];
    for (number, (autocrlf, attributes, _)) in settings.iter().enumerate() {
        let rig = Rig::based(&format!("sc_crlf_{number}"));
        rig.config("core.autocrlf", autocrlf);
        rig.both(|d| {
            if !attributes.is_empty() {
                write(d, ".gitattributes", attributes);
            }
            for (name, bytes) in files {
                std::fs::write(d.join(name), bytes).unwrap();
            }
        });
        let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
        done(rig.stage(&format!("autocrlf={autocrlf} attributes={attributes:?}"), &names));
        // edit each so the second staging replaces entries that exist
        rig.commit_all("crlf", T0 + 1400);
        rig.both(|d| {
            for (name, bytes) in files {
                let mut edited = bytes.to_vec();
                edited.extend_from_slice(b"x\r\ny\n");
                std::fs::write(d.join(name), edited).unwrap();
            }
        });
        done(rig.stage(&format!("autocrlf={autocrlf} attributes={attributes:?}, files that exist"), &names));
    }
}

#[test]
fn safecrlf_stops_where_git_stops() {
    let files: [(&str, &[u8]); 6] = [
        ("lf.txt", b"one\ntwo\n"),
        ("crlf.txt", b"one\r\ntwo\r\n"),
        ("mixed.txt", b"one\r\ntwo\nthree\r\n"),
        ("cr.txt", b"one\rtwo\r"),
        ("bin.dat", b"\x00\x01\x02\r\n\x03"),
        ("none.txt", b"no newline at all"),
    ];
    let settings = [
        ("true", ""),
        ("input", ""),
        ("false", ""),
        ("false", "*.txt text\n"),
        ("false", "*.txt text eol=crlf\n"),
        ("input", "* text=auto\n"),
        ("true", "* text=auto\n"),
    ];
    let mut stopped = 0;
    for (number, (autocrlf, attributes)) in settings.iter().enumerate() {
        for (name, bytes) in files {
            let rig = Rig::based(&format!("sc_safe_{number}"));
            rig.config("core.autocrlf", autocrlf);
            rig.config("core.safecrlf", "true");
            rig.both(|d| {
                if !attributes.is_empty() {
                    write(d, ".gitattributes", attributes);
                }
                std::fs::write(d.join(name), bytes).unwrap();
            });
            let outcome =
                rig.stage(&format!("safecrlf autocrlf={autocrlf} attributes={attributes:?} file={name}"), &[name]);
            if outcome != Outcome::Done {
                stopped += 1;
            }
        }
    }
    evidence(
        "staging",
        format!(
            "safecrlf=true: {stopped} of {} cases ended with Git's own error, all equal",
            settings.len() * files.len()
        ),
    );
    assert!(stopped > 0);
}

#[test]
fn unusual_names() {
    let names = [
        "sp ace.txt",
        "é.txt",
        "日本語.txt",
        "-dash.txt",
        "#hash.txt",
        "it's.txt",
        "semi;colon.txt",
        "100%.txt",
        "[bracket].txt",
        "{brace}.txt",
        "~tilde.txt",
        "$dollar.txt",
        "a&b (c).txt",
        "dir with space/é/x y.txt",
        "emoji-😀.txt",
        "trailing.dots.txt",
        ".hidden",
    ];
    let rig = Rig::based("sc_names");
    rig.both(|d| {
        for name in names {
            write(d, name, &format!("{name}\n"));
        }
    });
    done(rig.stage("unusual names", &names));
    rig.commit_all("names", T0 + 1500);
    rig.both(|d| {
        for name in names {
            write(d, name, &format!("{name} edited\n"));
        }
    });
    done(rig.stage("unusual names edited", &names));
    done(rig.unstage("unusual names unstaged", &names));
    rig.both(|d| {
        for name in names {
            rm(d, name);
        }
    });
    done(rig.stage("unusual names deleted", &names));
}

#[test]
fn names_that_differ_in_capitals() {
    let rig = Rig::based("sc_case");
    rig.config("core.ignorecase", "true");
    rig.both(|d| {
        write(d, "Readme.md", "r\n");
        write(d, "Dir/Inner.txt", "i\n");
    });
    rig.commit_all("case", T0 + 1600);
    rig.both(|d| {
        mv(d, "Readme.md", "README.md");
        mv(d, "Dir", "DIR");
        write(d, "DIR/Inner.txt", "i edited\n");
        write(d, "DIR/New.txt", "n\n");
    });
    done(rig.stage("a rename that only changes capitals", &["README.md", "DIR/Inner.txt", "DIR/New.txt"]));
    let outcome = rig.unstage("unstaged with the spelling of the file", &["README.md"]);
    assert!(matches!(outcome, Outcome::Git { code: 1, .. }), "{outcome:?}");
    done(rig.unstage("unstaged with the index's spelling", &["Dir/New.txt"]));
}

#[test]
fn assume_unchanged_and_skip_worktree() {
    let rig = Rig::based("sc_assume");
    rig.both(|d| {
        git_ok(d, &["update-index", "--assume-unchanged", "a.txt"]);
        write(d, "a.txt", "a edited\n");
        write(d, "b.txt", "b edited\n");
    });
    done(rig.stage("assume-unchanged is not looked at", &["a.txt", "b.txt"]));
    rig.both(|d| rm(d, "a.txt"));
    done(rig.stage("assume-unchanged deleted", &["a.txt"]));
    let rig = Rig::based("sc_skip");
    rig.both(|d| {
        git_ok(d, &["update-index", "--skip-worktree", "a.txt"]);
        write(d, "a.txt", "a edited\n");
    });
    let outcome = rig.stage("skip-worktree", &["a.txt"]);
    assert!(matches!(&outcome, Outcome::Git { code: 1, .. }), "{outcome:?}");
}

#[test]
fn files_with_a_filter_or_an_encoding_are_refused_by_name() {
    let rig = Rig::based("sc_filter");
    rig.both(|d| {
        git_ok(d, &["config", "filter.other.clean", "cat"]);
        write(d, ".gitattributes", "*.big filter=other\n*.enc working-tree-encoding=utf-16\n");
        write(d, "x.big", "pointer\n");
        write(d, "y.enc", "text\n");
        write(d, "plain.txt", "plain\n");
    });
    rig.refused("a filter", true, &["x.big"], "“other” filter on x.big");
    rig.refused("an encoding", true, &["y.enc"], "“utf-16” text encoding");
    // one filtered file among others: nothing at all is staged
    rig.refused("filtered among others", true, &["plain.txt", "x.big"], "x.big");
    done(rig.stage("a plain file beside them", &["plain.txt"]));
}

/// The setting stands in the file as a person writes it: a word Git does not know, none, or an empty one is passed over, and
/// the files have the system's own line end.
#[test]
fn a_line_end_setting_that_git_passes_over_stops_nothing() {
    for (name, line) in [("word", "eol = banana"), ("none", "eol"), ("empty", "eol = \"\""), ("crlf", "eol = CRLF")] {
        let rig = Rig::based(&format!("sc_eol_{name}"));
        rig.both(|d| {
            write(d, ".gitattributes", "*.txt text\n*.raw working-tree-encoding=utf8\n");
            git_ok(d, &["add", "."]);
            git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "rules"]);
            git_ok(d, &["switch", "-q", "-c", "further"]);
            write(d, "new.txt", "one\ntwo\n");
            std::fs::write(d.join("new.raw"), b"\xff\xfea\0\r\n").unwrap();
            git_ok(d, &["add", "."]);
            git_dated_ok(d, T0 + 600, &["commit", "-q", "-m", "a new file"]);
            git_ok(d, &["switch", "-q", "main"]);
            let config = git_dir(d).join("config");
            let text = std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config, format!("{text}[core]\n\t{line}\n")).unwrap();
            write(d, "a.txt", "a edited\r\nwith CRLF\r\n");
        });
        done(rig.stage(line, &["a.txt"]));
        rig.both(|d| {
            git_dated_ok(d, T0 + 700, &["commit", "-q", "-m", "a.txt"]);
        });
        git_ok(&rig.pair.git, &["switch", "-q", "further"]);
        switch_branch(&rig.native, &location(&rig.pair.native), "further", &Cancel::new())
            .unwrap_or_else(|error| panic!("{line}: {error:#}"));
        assert_same_state(&rig.pair, line);
    }
}

/// `working-tree-encoding` without a value stops Git, for the file in the working folder and for the one it would write; an
/// empty value, `-` and `!` ask for nothing.
#[test]
fn an_encoding_without_a_value_stops_and_an_empty_one_does_not() {
    let rig = Rig::based("sc_encoding");
    let rules = "*.set working-tree-encoding\n*.empty working-tree-encoding=\n*.unset -working-tree-encoding\n\
                 *.none !working-tree-encoding\n*.utf working-tree-encoding=UTF-8\n";
    rig.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "further"]);
        write(d, "y.set", "stored\n");
        git_ok(d, &["add", "."]);
        // (Git may read a file again that was staged a moment ago, and would stop at it)
        rm(d, "y.set");
        write(d, ".gitattributes", rules);
        git_ok(d, &["add", ".gitattributes"]);
        git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "a file with the attribute"]);
        git_ok(d, &["switch", "-q", "-f", "main"]);
        write(d, ".gitattributes", rules);
        for name in ["x.set", "x.empty", "x.unset", "x.none"] {
            write(d, name, "text\n");
        }
        std::fs::write(d.join("x.utf"), b"\xff\xfea\0\r\n").unwrap();
    });
    done(rig.stage("nothing to convert", &["x.empty", "x.unset", "x.none", "x.utf"]));
    let (git, _) = rig.run_stage(&rig.changes(&["x.set"]));
    assert!(matches!(&git, Outcome::Git { code: 128, .. }), "{git:?}");
    rig.refused("no encoding", true, &["x.set"], "names no encoding");

    rig.both(|d| {
        rm(d, ".gitattributes");
    });
    let by_git = git_try(&rig.pair.git, &["switch", "-q", "further"]);
    assert_eq!(by_git.code, 128, "{}", by_git.text());
    let before = state(&rig.pair.native);
    let error = switch_branch(&rig.native, &location(&rig.pair.native), "further", &Cancel::new())
        .expect_err("the switch would write y.set");
    assert!(format!("{error:#}").contains("working-tree-encoding"), "{error:#}");
    assert_eq!(before, state(&rig.pair.native), "a refusal changed the repository");
}

#[test]
fn paths_that_match_nothing() {
    let rig = Rig::based("sc_nothing");
    rig.both(|d| write(d, "new.txt", "n\n"));
    let outcome = rig.stage("nothing at all", &["missing.txt"]);
    assert!(matches!(outcome, Outcome::Git { code: 128, .. }), "{outcome:?}");
    let outcome = rig.stage("a good path after a bad one", &["new.txt", "missing.txt"]);
    assert!(matches!(outcome, Outcome::Git { code: 128, .. }), "{outcome:?}");
    let outcome = rig.unstage("unstage nothing", &["missing.txt"]);
    assert!(matches!(outcome, Outcome::Git { code: 1, .. }), "{outcome:?}");
    done(rig.stage("then a good one", &["new.txt"]));
}

#[test]
fn the_post_index_change_hook_runs_as_after_git_add() {
    let rig = Rig::based("sc_hook");
    rig.both(|d| {
        let hooks = git_dir(d).join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        crate::common::write_hook(hooks.join("post-index-change"), "#!/bin/sh\necho \"$1 $2\" >> .git/hook-ran\n")
            .unwrap();
        write(d, "a.txt", "a edited\n");
        // Ten seconds old, so that the entry is never racily clean, whatever the load: Git re-adds a racy entry (and
        // runs the hook again) where the engine finds nothing to do (see the test below).
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
        std::fs::File::options().write(true).open(d.join("a.txt")).unwrap().set_modified(old).unwrap();
    });
    let ran = |d: &Path| std::fs::read_to_string(git_dir(d).join("hook-ran")).unwrap_or_default();
    let (changes, before) = (rig.changes(&["a.txt"]), ran(&rig.pair.native));
    assert!(before.is_empty());
    let (_, native) = rig.run_stage(&changes);
    assert_eq!(native, Outcome::Done);
    evidence(
        "staging-hook",
        format!("after the call: git {:?} native {:?}", ran(&rig.pair.git), ran(&rig.pair.native)),
    );
    done(rig.stage("nothing to do the second time", &["a.txt"]));
    evidence(
        "staging-hook",
        format!("after the second: git {:?} native {:?}", ran(&rig.pair.git), ran(&rig.pair.native)),
    );
    assert_eq!(ran(&rig.pair.git), ran(&rig.pair.native), "the hook ran differently");
}

/// A known difference, kept in view: staging a file again whose entry is racily clean (the file is not older than the
/// index) makes `git add` treat the entry as modified (`CE_MATCH_RACY_IS_DIRTY`), so Git rewrites the index and runs
/// `post-index-change` once more, where the engine finds nothing to do. What is staged and the index's content stay
/// equal (the stage below compares them). The file is dated in the future, so that the entry is racy whatever the load.
#[test]
fn staging_a_racily_clean_entry_again_runs_gits_hook_once_more() {
    let rig = Rig::based("sc_hook_racy");
    rig.both(|d| {
        let hooks = git_dir(d).join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        crate::common::write_hook(hooks.join("post-index-change"), "#!/bin/sh\necho \"$1 $2\" >> .git/hook-ran\n")
            .unwrap();
        write(d, "a.txt", "a edited\n");
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(d.join("a.txt")).unwrap().set_modified(later).unwrap();
    });
    let ran = |d: &Path| std::fs::read_to_string(git_dir(d).join("hook-ran")).unwrap_or_default();
    let changes = rig.changes(&["a.txt"]);
    let (_, native) = rig.run_stage(&changes);
    assert_eq!(native, Outcome::Done);
    assert_eq!((ran(&rig.pair.git), ran(&rig.pair.native)), ("0 0\n".to_string(), "0 0\n".to_string()));
    // Counted before `assert_same_state`, whose `update-index` runs the hook in both copies.
    let (git, native) = rig.run_stage(&changes);
    assert_eq!((git, native), (Outcome::Done, Outcome::Done));
    assert_eq!(ran(&rig.pair.git), "0 0\n0 0\n", "Git rewrites a racy entry's index again");
    assert_eq!(ran(&rig.pair.native), "0 0\n", "the engine has nothing to do");
    assert_same_state(&rig.pair, "the second time");
}

/// The index file itself: one that was not there, or one that another program made for its owner alone, has the rights and the
/// format that Git gives it, and nothing else is left beside it.
#[cfg(unix)]
#[test]
fn an_index_that_was_not_there_is_made_as_git_makes_it() {
    use std::os::unix::fs::PermissionsExt;
    let of_index = |d: &Path| {
        let path = git_dir(d).join("index");
        let bytes = std::fs::read(&path).unwrap();
        (format!("{:o}", path.metadata().unwrap().permissions().mode()), bytes[..12].to_vec())
    };
    let beside = |d: &Path| {
        let names = std::fs::read_dir(git_dir(d)).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
        names.filter(|name| name.starts_with("index")).collect::<Vec<_>>()
    };
    for (at, shared) in ["", "group", "0640"].into_iter().enumerate() {
        for was in ["no commit", "deleted", "for its owner"] {
            let what = format!("shared {shared:?}, {was}");
            let name = format!("sc_new_index_{at}_{}", was.len());
            let rig = if was == "no commit" { Rig::empty(&name) } else { Rig::based(&name) };
            if !shared.is_empty() {
                rig.config("core.sharedRepository", shared);
            }
            rig.both(|d| {
                let index = git_dir(d).join("index");
                match was {
                    "deleted" => std::fs::remove_file(&index).unwrap(),
                    "for its owner" => {
                        std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o600)).unwrap();
                    }
                    _ => assert!(!index.exists()),
                }
                write(d, "new.txt", "new\n");
            });
            let (git, native) = rig.run_stage(&rig.changes(&["new.txt"]));
            assert_eq!((git, native), (Outcome::Done, Outcome::Done), "{what}");
            assert_eq!(of_index(&rig.pair.git), of_index(&rig.pair.native), "{what}");
            assert_eq!(beside(&rig.pair.native), ["index"], "{what}");
            assert_same_state(&rig.pair, &what);
        }
    }
}
