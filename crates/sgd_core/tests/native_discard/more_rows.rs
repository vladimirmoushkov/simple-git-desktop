//! Rows that the review added: states that few people have, each beside Git.

use super::*;

#[test]
fn a_staged_new_file_that_is_gone_from_the_disk() {
    fn added_and_gone(dir: &Path) {
        write(dir, "new.txt", "new\n");
        git_ok(dir, &["add", "new.txt"]);
        remove(dir, "new.txt");
    }
    check(&Scene {
        name: "added-gone-unstaged",
        setup: added_and_gone,
        list: DiscardList::Unstaged,
        chosen: &["new.txt"],
        git: &[&["restore", "--worktree", "--", "new.txt"]],
        shown: &["new.txt"],
    });
}

/// From the Staged list its text is in the index alone, and `git stash apply` without `--index` has nothing to do. The copy
/// has it, and the engine's apply and Undo bring it back.
#[test]
fn a_staged_new_file_that_is_gone_from_the_disk_goes_from_the_staged_list() {
    let (sb, dir) = case("added-gone-staged");
    write(&dir, "new.txt", "new\n");
    git_ok(&dir, &["add", "new.txt"]);
    remove(&dir, "new.txt");
    let before = state(&dir);
    let twin = sb.path("git");
    copy_folder(&dir, &twin);
    git_ok(&twin, &["restore", "--staged", "--worktree", "--source=HEAD", "--", "new.txt"]);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Staged, &["new.txt"]).unwrap();
    assert_eq!(state(&dir), state(&twin));
    let with_index = sb.path("with-index");
    copy_folder(&dir, &with_index);
    git_ok(&with_index, &["stash", "apply", "-q", "--index"]);
    assert_eq!(state(&with_index), before);
    let own = sb.path("own");
    copy_folder(&dir, &own);
    git.apply_stash(&location(&own), &entry(&git, &own), false, &Cancel::new()).unwrap();
    assert_eq!(state(&own), before);
    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!((state(&dir), stash_list(&dir)), (before, String::new()));
}

/// A staged file in the place of a folder of HEAD, or the reverse, changed further: the tree that the discard leaves has the
/// one and not the other.
#[test]
fn a_staged_file_and_folder_of_one_name_changed_further() {
    check(&Scene {
        name: "folder-for-file-changed",
        setup: |dir| {
            git_ok(dir, &["rm", "-q", "b.txt"]);
            write(dir, "b.txt/inside", "staged\n");
            git_ok(dir, &["add", "b.txt/inside"]);
            write(dir, "b.txt/inside", "staged and more\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["b.txt/inside"],
        git: &[&["restore", "--worktree", "--", "b.txt/inside"]],
        shown: &["b.txt/inside"],
    });
    check(&Scene {
        name: "file-for-folder-changed",
        setup: |dir| {
            git_ok(dir, &["rm", "-q", "-r", "d"]);
            write(dir, "d", "staged\n");
            git_ok(dir, &["add", "d"]);
            write(dir, "d", "staged and more\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["d"],
        git: &[&["restore", "--worktree", "--", "d"]],
        shown: &["d"],
    });
}

/// A new file at the old name of a staged rename, which the discard of the rename writes over: the copy has it.
#[test]
fn a_new_file_at_the_old_name_of_a_rename_is_in_the_copy() {
    check(&Scene {
        name: "old-name-in-use",
        setup: |dir| {
            git_ok(dir, &["mv", "old name.txt", "new name.txt"]);
            write(dir, "old name.txt", "another text at the old name\n");
        },
        list: DiscardList::Staged,
        chosen: &["new name.txt"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "new name.txt", "old name.txt"]],
        shown: &["new name.txt", "old name.txt"],
    });
}

#[test]
fn an_empty_file_and_one_that_only_became_empty() {
    check(&Scene {
        name: "empty",
        setup: |dir| {
            write(dir, "empty.txt", "");
            write(dir, "a.txt", "");
        },
        list: DiscardList::Unstaged,
        chosen: &["a.txt", "empty.txt"],
        git: &[&["restore", "--worktree", "--", "a.txt"], &["clean", "-f", "-q", "--", "empty.txt"]],
        shown: &["a.txt", "empty.txt"],
    });
}

// (Windows has no such names)
#[cfg(unix)]
#[test]
fn names_that_git_quotes() {
    check(&Scene {
        name: "quoted",
        setup: |dir| {
            write(dir, "q \"x\" [a-z]*.txt", "new\n");
            write(dir, "tab\there.txt", "staged\n");
            git_ok(dir, &["add", "--", "tab\there.txt"]);
            write(dir, "tab\there.txt", "staged and more\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["q \"x\" [a-z]*.txt", "tab\there.txt"],
        git: &[
            &["--literal-pathspecs", "clean", "-f", "-q", "--", "q \"x\" [a-z]*.txt"],
            &["--literal-pathspecs", "restore", "--worktree", "--", "tab\there.txt"],
        ],
        shown: &["\"q \\\"x\\\" [a-z]*.txt\"", "\"tab\\there.txt\""],
    });
}

#[cfg(unix)]
#[test]
fn a_read_only_file_goes_back() {
    let (sb, dir) = case("read-only");
    change_a(&dir);
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.join("a.txt"), std::fs::Permissions::from_mode(0o444)).unwrap();
    let before = state(&dir);
    let twin = sb.path("git");
    copy_folder(&dir, &twin);
    git_ok(&twin, &["restore", "--worktree", "--", "a.txt"]);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    let mode = |dir: &Path| std::fs::metadata(dir.join("a.txt")).unwrap().permissions().mode() & 0o777;
    assert_eq!((state(&dir), mode(&dir)), (state(&twin), mode(&twin)));
    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!((state(&dir), mode(&dir)), (before, 0o444));
}

/// A row of a deletion was chosen, and its file is the old name of a rename by now: the new name was not chosen.
#[test]
fn a_file_that_became_one_side_of_a_rename_is_left_alone() {
    let (_sb, dir) = case("became-a-rename");
    git_ok(&dir, &["rm", "-q", "--cached", "old name.txt"]);
    std::fs::rename(dir.join("old name.txt"), dir.join("new name.txt")).unwrap();
    let git = engine();
    let chosen = rows(&git, &dir, DiscardList::Staged, &["old name.txt"]);
    git_ok(&dir, &["add", "new name.txt"]);
    let error = git.discard_preview(&location(&dir), &chosen, DiscardList::Staged).expect_err("previewed");
    assert!(format!("{error:#}").contains("old name.txt changed since it was read"), "{error:#}");

    // the same new name with another old one
    let (_sb, dir) = case("another-old-name");
    git_ok(&dir, &["mv", "old name.txt", "new name.txt"]);
    let mut chosen = rows(&git, &dir, DiscardList::Staged, &["new name.txt"]);
    chosen[0].old_path = Some("sub/c.txt".to_string());
    assert!(git.discard_preview(&location(&dir), &chosen, DiscardList::Staged).is_err());
}

#[test]
fn a_mark_that_was_set_after_the_question_opened_is_noticed() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        for list in [DiscardList::Unstaged, DiscardList::Staged] {
            let (_sb, dir) = case("marked");
            staged_and_more(&dir);
            let git = engine();
            let seen = preview(&git, &dir, list, &["a.txt"]).unwrap();
            git_ok(&dir, &["update-index", flag, "a.txt"]);
            let before = (files(&dir), stash_list(&dir));
            let error = git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new()).expect_err("discarded");
            assert!(format!("{error:#}").contains("a.txt changed since it was read"), "{error:#}");
            assert_eq!((files(&dir), stash_list(&dir)), before);
        }
    }
}

#[test]
fn nothing_chosen_is_no_discard() {
    let (_sb, dir) = case("nothing-chosen");
    change_a(&dir);
    let git = engine();
    assert!(git.discard_preview(&location(&dir), &[], DiscardList::Unstaged).is_err());
}

/// Every hook that `git restore` runs, for each kind of file alone: a staged new file is one of them.
#[test]
fn the_hook_of_the_files_runs_when_git_restore_runs_it() {
    type Row = (&'static str, fn(&Path), DiscardList, &'static str, &'static [&'static str]);
    let rows: &[Row] = &[
        (
            "hook-added",
            |dir| {
                write(dir, "new.txt", "new\n");
                git_ok(dir, &["add", "new.txt"]);
            },
            DiscardList::Staged,
            "new.txt",
            &["restore", "--staged", "--worktree", "--source=HEAD", "--", "new.txt"],
        ),
        (
            "hook-added-gone",
            |dir| {
                write(dir, "new.txt", "new\n");
                git_ok(dir, &["add", "new.txt"]);
                remove(dir, "new.txt");
            },
            DiscardList::Staged,
            "new.txt",
            &["restore", "--staged", "--worktree", "--source=HEAD", "--", "new.txt"],
        ),
        (
            "hook-staged",
            |dir| {
                change_a(dir);
                git_ok(dir, &["add", "a.txt"]);
            },
            DiscardList::Staged,
            "a.txt",
            &["restore", "--staged", "--worktree", "--source=HEAD", "--", "a.txt"],
        ),
        (
            "hook-new",
            |dir| write(dir, "new.txt", "new\n"),
            DiscardList::Unstaged,
            "new.txt",
            &["clean", "-fq", "--", "new.txt"],
        ),
    ];
    let git = engine();
    for (name, setup, list, path, command) in rows {
        let (sb, dir) = case(name);
        setup(&dir);
        let twin = sb.path("git");
        copy_folder(&dir, &twin);
        for dir in [&dir, &twin] {
            let text = "#!/bin/sh\necho \"$*\" >> .git/hooks.log\n";
            common::write_hook(dir.join(".git/hooks/post-checkout"), text).unwrap();
            write(dir, ".git/hooks.log", "");
        }
        git_ok(&twin, command);
        discard(&git, &dir, *list, &[path]).unwrap();
        assert_eq!(read(&dir, ".git/hooks.log"), read(&twin, ".git/hooks.log"), "{name}");
    }
}

/// A copy with a staged part, applied from the stash list while something else is staged: as with a stash of Git's own it is
/// refused, and the last line, which is the one that the app shows, names the way. Each way works.
#[test]
fn the_copy_comes_back_from_the_list_while_other_files_are_staged() {
    let git = engine();
    let change_two = |dir: &Path| {
        write(dir, "a.txt", "one\nTWO\nthree\n");
        write(dir, "b.txt", "changed bee\n");
        write(dir, "new.txt", "new\n");
        git_ok(dir, &["add", "a.txt", "b.txt", "new.txt"]);
    };
    type Way = fn(&Git, &Path);
    let ways: [(&str, Way); 2] = [
        ("unstaged", |git, dir| git.unstage(&location(dir), &git.status(&location(dir)).unwrap().changes).unwrap()),
        ("committed", |git, dir| {
            git.commit(&location(dir), "the others", None, None, &Cancel::new()).unwrap();
        }),
    ];
    for (name, way) in ways {
        let (_sb, dir) = case(name);
        change_two(&dir);
        discard(&git, &dir, DiscardList::Staged, &["a.txt"]).unwrap();
        let before = (state(&dir), stash_list(&dir));
        let error = git.apply_stash(&location(&dir), &entry(&git, &dir), true, &Cancel::new()).expect_err("applied");
        let said = format!("{error:#}");
        assert_eq!((state(&dir), stash_list(&dir)), before, "{said}");
        assert_eq!(
            said.lines().last(),
            Some(
                "b.txt and new.txt are staged, and the stash has staged changes of its own. Nothing was changed. Unstage \
                 or commit them, and try again."
            ),
            "{said}"
        );
        way(&git, &dir);
        let applied = git.apply_stash(&location(&dir), &entry(&git, &dir), true, &Cancel::new()).unwrap();
        assert!(applied.index_restored && applied.dropped && !applied.has_conflicts(), "{name}: {applied:?}");
        assert_eq!(read(&dir, "a.txt"), "one\nTWO\nthree\n", "{name}");
        assert_eq!(read(&dir, "b.txt"), "changed bee\n", "{name}");
        assert_eq!(read(&dir, "new.txt"), "new\n", "{name}");
        assert!(git_ok(&dir, &["diff", "--cached", "--name-only"]).contains("a.txt"), "{name}: staged again");
    }
}

/// `.git/objects`: how many bytes.
fn stored(dir: &Path) -> u64 {
    fn walk(folder: &Path) -> u64 {
        let entries = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap());
        entries
            .map(|entry| if entry.path().is_dir() { walk(&entry.path()) } else { entry.metadata().unwrap().len() })
            .sum()
    }
    walk(&dir.join(".git/objects"))
}

/// New files too large for a copy are deleted without being stored first, whatever their size and the settings of line ends
/// (the default of Git for Windows would have a file of more than 256 MiB converted, which is refused elsewhere).
#[test]
fn a_file_too_large_for_a_copy_is_only_deleted() {
    let git = engine();
    for (name, size) in [("large", sgd_core::COPY_LIMIT + 1), ("very-large", 300 * 1024 * 1024)] {
        let (_sb, dir) = case(name);
        git_ok(&dir, &["config", "core.autocrlf", "true"]);
        // (its bytes do not shrink: what is stored would be seen)
        let mut bytes = vec![0u8; 1024 * 1024];
        let mut seed = 7u64;
        for byte in &mut bytes {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *byte = (seed >> 56) as u8;
        }
        std::fs::write(dir.join("large.bin"), &bytes).unwrap();
        std::fs::File::options().write(true).open(dir.join("large.bin")).unwrap().set_len(size).unwrap();
        change_a(&dir);
        let seen = preview(&git, &dir, DiscardList::Unstaged, &["a.txt", "large.bin"]).unwrap();
        assert_eq!(seen.cannot_keep, Some(CannotKeep::TooLarge));
        let before = stored(&dir);
        let done = git.discard(&location(&dir), &seen, &Keep::Nothing, None, &Cancel::new()).unwrap();
        assert_eq!((done.deleted, done.restored), (vec!["large.bin".to_string()], vec!["a.txt".to_string()]));
        assert!(!dir.join("large.bin").exists());
        assert_eq!(read(&dir, "a.txt"), "one\r\ntwo\r\nthree\r\n");
        assert!(stored(&dir) - before < 1024 * 1024, "{} bytes more", stored(&dir) - before);
        assert_eq!(git_ok(&dir, &["status", "--porcelain"]), "");
    }
}

/// A folder whose `.git` is no repository: its files are single rows. One of them is deleted as Git deletes it, and the
/// `.git` stays; a real repository stays refused.
#[test]
fn a_file_beside_a_damaged_git_folder_is_deleted_alone() {
    fn damaged(dir: &Path) {
        write(dir, "inner/.git/config", "[core]\n\tbare = false\n");
        write(dir, "inner/file.txt", "a file of the folder\n");
        write(dir, "inner/other.txt", "another\n");
    }
    let (sb, dir) = case("damaged-inside");
    damaged(&dir);
    let twin = sb.path("git");
    copy_folder(&dir, &twin);
    let before = state(&dir);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["inner/file.txt"]).unwrap();
    git_ok(&twin, &["clean", "-f", "-q", "--", "inner/file.txt"]);
    assert_eq!(state(&dir), state(&twin));
    assert!(dir.join("inner/.git/config").exists() && dir.join("inner/other.txt").exists());
    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!(state(&dir), before);
}

/// New files where the index still has a file of another kind: a folder in the place of a deleted file, and a file in that of
/// a deleted folder. The others stay deleted, Git shows and applies the copy, and Undo brings the new ones back. The engine's
/// own apply says what is in the way of such a stash, whoever made it, and that way works.
#[test]
fn new_files_in_the_place_of_deleted_ones() {
    let git = engine();
    for (name, tracked, new) in [("deleted-file", "b.txt", "b.txt/new"), ("deleted-folder", "d/f.txt", "d")] {
        let (sb, dir) = case(name);
        remove(&dir, tracked);
        let _ = std::fs::remove_dir(dir.join(new));
        write(&dir, new, "new\n");
        let before = state(&dir);
        let twin = sb.path("git");
        copy_folder(&dir, &twin);
        git_ok(&twin, &["clean", "-f", "-q", "--", new]);
        let done = discard(&git, &dir, DiscardList::Unstaged, &[new]).unwrap();
        assert_eq!(state(&dir), state(&twin), "{name}: beside Git");
        assert_eq!(git_ok(&dir, &["stash", "show", "--include-untracked", "--name-only"]).trim(), new, "{name}");
        let trial = sb.path("apply");
        copy_folder(&dir, &trial);
        git_ok(&trial, &["stash", "apply"]);
        assert_eq!(state(&trial), before, "{name}: git stash apply");

        let trial = sb.path("own-apply");
        copy_folder(&dir, &trial);
        let after = state(&trial);
        let apply = || git.apply_stash(&location(&trial), &entry(&git, &trial), false, &Cancel::new());
        match apply() {
            Ok(_) => assert_eq!(state(&trial), before, "{name}: the engine's apply"),
            Err(error) => {
                let said = format!("{error:#}");
                println!("{name}: {said}");
                assert!(said.contains(tracked) && said.contains("commit it first"), "{name}: {said}");
                assert_eq!(state(&trial), after, "{name}: {said}");
                git_ok(&trial, &["commit", "-q", "-am", "the deletion"]);
                apply().unwrap();
                assert_eq!(files(&trial), before.files, "{name}: the engine's apply after a commit");
            }
        }
        let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
        assert!(notices.is_empty(), "{name}: {notices:?}");
        assert_eq!((state(&dir), stash_list(&dir)), (before, String::new()), "{name}: after Undo");
    }
}

/// A file of HEAD whose place in the index another staged one has, in a folder of its name or as its folder, and nothing on
/// the disk says so: only one of the two can be staged, so it refuses until both are chosen. (`git restore` throws the staged
/// one away, whose content is nowhere else.)
#[test]
fn a_file_whose_place_in_the_index_is_taken() {
    let folder_for_file: fn(&Path) = |dir| {
        git_ok(dir, &["rm", "-q", "b.txt"]);
        write(dir, "b.txt/inside", "staged only\n");
        git_ok(dir, &["add", "b.txt/inside"]);
        std::fs::remove_dir_all(dir.join("b.txt")).unwrap();
    };
    let file_for_folder: fn(&Path) = |dir| {
        git_ok(dir, &["rm", "-q", "-r", "d"]);
        write(dir, "d", "staged only\n");
        git_ok(dir, &["add", "d"]);
        remove(dir, "d");
    };
    let restore = &["restore", "--staged", "--worktree", "--source=HEAD", "--"];
    for (name, setup, back, committed, there) in [
        ("folder-for-file-in-index", folder_for_file, "b.txt", "bee\n", "b.txt/inside"),
        ("file-for-folder-in-index", file_for_folder, "d/f.txt", "dee eff\n", "d"),
    ] {
        let (_sb, dir) = case(name);
        setup(&dir);
        let words = format!(
            "{there} is staged where {back} has to be, and it was not chosen. Choose it as well, or unstage it"
        );
        refused_with(&dir, DiscardList::Staged, &[back], &words);
        // the same with a new file at the name of the one that comes back; with the content that comes back too, where no file
        // has to be written and only the index would say it
        for text in ["a new one\n", committed] {
            write(&dir, back, text);
            refused_with(&dir, DiscardList::Staged, &[back], &words);
        }
    }
    type Both = (&'static str, fn(&Path), &'static [&'static str]);
    let both: [Both; 2] = [
        ("folder-for-file-in-index-both", folder_for_file, &["b.txt", "b.txt/inside"]),
        ("file-for-folder-in-index-both", file_for_folder, &["d", "d/f.txt"]),
    ];
    for (name, setup, chosen) in both {
        // (Git finds no file that has to go where HEAD has one with the name of its folder, so it gets one name after the other)
        let (sb, dir) = case(name);
        setup(&dir);
        let before = state(&dir);
        let twin = sb.path("git");
        copy_folder(&dir, &twin);
        for path in if chosen[0] == "d" { [chosen[0], chosen[1]] } else { [chosen[1], chosen[0]] } {
            git_ok(&twin, &[restore as &[&str], &[path]].concat());
        }
        let git = engine();
        let done = discard(&git, &dir, DiscardList::Staged, chosen).unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_eq!(state(&dir), state(&twin), "{name}: beside Git");
        git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
        assert_eq!((state(&dir), stash_list(&dir)), (before, String::new()), "{name}: after Undo");
    }
}

/// The file that has the place in the index can have a name that is not text: it is shown with other letters in place of the
/// bytes, and kept like every other. (Other systems have no such names.)
#[cfg(target_os = "linux")]
#[test]
fn a_staged_name_that_is_not_text_keeps_its_place() {
    let (_sb, dir) = case("not-text-in-the-place");
    git_ok(&dir, &["rm", "-q", "b.txt"]);
    let id = common::run_input(&dir, "in the index alone\n", &["hash-object", "-w", "--stdin"]);
    let entry = format!("100644 {}\t\"b.txt/x\\377\"\n", id.trim());
    common::run_input(&dir, &entry, &["update-index", "--index-info"]);
    let words = "b.txt/x\u{fffd} is staged where b.txt has to be, and it was not chosen";
    refused_with(&dir, DiscardList::Staged, &["b.txt"], words);
}

/// Git takes the move of a folder's last file for a move of the folder, and stops an apply where the other side has a file in it
/// that is new or was moved there: "file location", or before it begins where that file has a further change. A stash that Git
/// makes itself of the same files has the same trees and stops with the same words; without the guess the copy applies.
#[test]
fn a_move_that_git_takes_for_one_of_its_folder() {
    // (`git mv` leaves the folder that it empties)
    fn out(dir: &Path) {
        git_ok(dir, &["mv", "k/m.txt", "i j.txt"]);
        let _ = std::fs::remove_dir(dir.join("k"));
    }
    fn new(dir: &Path) {
        write(dir, "k/l.txt", &lines(100, 112));
        git_ok(dir, &["add", "k/l.txt"]);
    }
    fn into(dir: &Path) {
        std::fs::create_dir_all(dir.join("k")).unwrap();
        git_ok(dir, &["mv", "d/f.txt", "k/l.txt"]);
        let _ = std::fs::remove_dir(dir.join("d"));
    }
    fn new_and_changed(dir: &Path) {
        new(dir);
        write(dir, "k/l.txt", "changed further\n");
    }
    fn into_and_a_file_for_the_folder(dir: &Path) {
        into(dir);
        write(dir, "d", "a file now\n");
        git_ok(dir, &["add", "d"]);
    }
    fn out_and_a_folder_for_a_file(dir: &Path) {
        out(dir);
        git_ok(dir, &["rm", "-q", "b.txt"]);
        write(dir, "b.txt/inside", "staged only\n");
        git_ok(dir, &["add", "b.txt/inside"]);
        std::fs::remove_dir_all(dir.join("b.txt")).unwrap();
    }
    const LOCATION: &str = "CONFLICT (file location): k/l.txt added in";
    // (the change that is chosen, the one that stays staged, and what Git says)
    type Step = fn(&Path);
    type Row = (&'static str, &'static [&'static str], Step, Step, &'static [&'static str]);
    let scenes: [Row; 6] = [
        ("out-chosen-new-stays", &["i j.txt"], out, new, &[LOCATION]),
        ("new-chosen-out-stays", &["k/l.txt"], new, out, &[LOCATION]),
        ("out-chosen-into-stays", &["i j.txt"], out, into, &[LOCATION]),
        ("into-chosen-out-stays", &["k/l.txt"], into, out, &[LOCATION]),
        (
            "out-chosen-new-and-changed-stays",
            &["i j.txt"],
            out,
            new_and_changed,
            &["changes to the following files would be overwritten by merge:\n\tk/l.txt"],
        ),
        (
            "into-chosen-out-stays-beside-a-taken-place",
            &["d", "k/l.txt"],
            into_and_a_file_for_the_folder,
            out_and_a_folder_for_a_file,
            &[LOCATION, "CONFLICT (file/directory): directory in the way of b.txt"],
        ),
    ];
    for (name, chosen, change, beside, words) in scenes {
        let (sb, dir) = case(name);
        write(&dir, "k/m.txt", &lines(200, 212));
        git_ok(&dir, &["add", "-A"]);
        git_dated_ok(&dir, T0 + 1, &["commit", "-q", "-m", "k"]);
        // (Git cannot be told the old name of a staged move, so its stash is made before the other change)
        let twin = sb.path("git");
        copy_folder(&dir, &twin);
        change(&twin);
        git_ok(&twin, &["stash", "push", "-q"]);
        beside(&twin);
        change(&dir);
        beside(&dir);
        let before = state(&dir);
        let git = engine();
        let done = discard(&git, &dir, DiscardList::Staged, chosen).unwrap();
        let after = state(&dir);
        assert_eq!(after, state(&twin), "{name}: what is left beside Git's stash");
        let trees = |dir: &Path| git_ok(dir, &["rev-parse", "stash^{tree}", "stash^1^{tree}", "stash^2^{tree}"]);
        assert_eq!(trees(&dir), trees(&twin), "{name}: the copy beside Git's stash");
        let applied = |from: &Path, to: &str, setting: &[&str]| {
            let trial = sb.path(to);
            copy_folder(from, &trial);
            let said = git_try(&trial, &[setting, &["stash", "apply"]].concat());
            (said.ok(), said.text(), files(&trial))
        };
        let of_the_copy = applied(&dir, "apply", &[]);
        assert!(!of_the_copy.0, "{name}: {of_the_copy:?}");
        for words in words {
            assert!(of_the_copy.1.contains(words), "{name}: {words:?} is not in {of_the_copy:?}");
        }
        assert_eq!(of_the_copy, applied(&twin, "git-apply", &[]), "{name}: Git's own stash");
        let (ok, said, now) = applied(&dir, "no-guess", &["-c", "merge.directoryRenames=false"]);
        assert!(ok, "{name}: {said}");
        assert_eq!(now, before.files, "{name}: without the guess");
        let trial = sb.path("own-apply");
        copy_folder(&dir, &trial);
        let own = git.apply_stash(&location(&trial), &entry(&git, &trial), false, &Cancel::new());
        // (the engine does not come to the guess: something else is staged, and it says so)
        let error = format!("{:#}", own.err().unwrap_or_else(|| panic!("{name}: the engine's apply went through")));
        assert!(error.contains("Index was not unstashed"), "{name}: {error}");
        assert_eq!(state(&trial), after, "{name}: after the engine's refused apply");
        let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
        assert!(notices.is_empty(), "{name}: {notices:?}");
        assert_eq!((state(&dir), stash_list(&dir)), (before, String::new()), "{name}: after Undo");
    }
}

/// A chosen file stands where HEAD has another one, whose deletion is staged and was not chosen: the copy says nothing of that
/// one, so it can be applied over what the discard leaves, with its staged part too.
#[test]
fn the_copy_says_nothing_of_a_staged_deletion_in_its_place() {
    let folder_for_file: fn(&Path) = |dir| {
        git_ok(dir, &["rm", "-q", "b.txt"]);
        write(dir, "b.txt/inside", "staged only\n");
        git_ok(dir, &["add", "b.txt/inside"]);
    };
    check(&Scene {
        name: "staged-in-a-deleted-place",
        setup: folder_for_file,
        list: DiscardList::Staged,
        chosen: &["b.txt/inside"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "b.txt/inside"]],
        shown: &["b.txt/inside"],
    });
    check(&Scene {
        name: "staged-and-gone-in-a-deleted-place",
        setup: |dir| {
            git_ok(dir, &["rm", "-q", "b.txt"]);
            write(dir, "b.txt/inside", "staged only\n");
            git_ok(dir, &["add", "b.txt/inside"]);
            std::fs::remove_dir_all(dir.join("b.txt")).unwrap();
        },
        list: DiscardList::Staged,
        chosen: &["b.txt/inside"],
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", "b.txt/inside"]],
        // (the stash's working tree has as little of it as its base)
        shown: &[],
    });
    check(&Scene {
        name: "a-file-in-the-place-of-a-deleted-folder",
        setup: |dir| {
            git_ok(dir, &["rm", "-q", "-r", "d"]);
            write(dir, "d", "staged\n");
            git_ok(dir, &["add", "d"]);
        },
        list: DiscardList::Staged,
        chosen: &["d"],
        // (`d` alone would take everything below `d` that HEAD has)
        git: &[&["restore", "--staged", "--worktree", "--source=HEAD", "--", ":(glob)[d]"]],
        shown: &["d"],
    });
    check(&Scene {
        name: "new-in-a-deleted-place",
        setup: |dir| {
            git_ok(dir, &["rm", "-q", "b.txt"]);
            write(dir, "b.txt/new", "new\n");
        },
        list: DiscardList::Unstaged,
        chosen: &["b.txt/new"],
        git: &[&["clean", "-f", "-q", "--", "b.txt/new"]],
        shown: &["b.txt/new"],
    });
}

/// After a discard the index got a file where Undo has to put another one back, and the disk does not show it: one of the two
/// would leave the index. Undo says which and changes nothing, and the way that it names works.
#[test]
fn undo_with_its_place_in_the_index_taken() {
    let git = engine();
    let (_sb, dir) = case("undo-index-taken");
    git_ok(&dir, &["rm", "-q", "-r", "d"]);
    write(&dir, "d", "staged\n");
    git_ok(&dir, &["add", "d"]);
    let before = state(&dir);
    let done = discard(&git, &dir, DiscardList::Staged, &["d"]).unwrap();
    write(&dir, "d/later", "staged after the discard, and nowhere else\n");
    git_ok(&dir, &["add", "d/later"]);
    std::fs::remove_dir_all(dir.join("d")).unwrap();
    let after = (state(&dir), stash_list(&dir));
    let error = match git.undo_discard(&location(&dir), &done, None, &Cancel::new()) {
        Ok(notices) => panic!("undone: {notices:?}, {}", state(&dir).index),
        Err(error) => format!("{error:#}"),
    };
    let words = "d/later is in the index where d has to be. Unstage it, or stage its deletion, and try again";
    assert!(error.contains(words), "{error}");
    assert_eq!((state(&dir), stash_list(&dir)), after);
    git_ok(&dir, &["rm", "-q", "--cached", "d/later"]);
    let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!((state(&dir), stash_list(&dir)), (before, String::new()));
}
