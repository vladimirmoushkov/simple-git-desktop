//! Repositories and files with something of their own: conversions, Git LFS, a sparse checkout, a bare one, many files, and
//! what `git gc` leaves of the copy.

use super::*;

/// What Git's `stash apply` gives of a copy.
#[derive(PartialEq)]
enum ByGit {
    TheBytes,
    /// Other line ends, the same content for Git.
    TheText,
    /// Nothing: the file reads as changed whatever is done to it, and so it refuses each stash of it, its own too.
    Refused,
}

/// The engine's answer beside Git's `restore`, Undo, and the files that Git's `stash apply` gives.
fn there_and_back(name: &str, dir: &Path, chosen: &[&str], by_git: ByGit) {
    let git = engine();
    let before = state(dir);
    let bytes = |dir: &Path| chosen.iter().map(|path| std::fs::read(dir.join(path)).ok()).collect::<Vec<_>>();
    let had = bytes(dir);
    let beside = |what: &str| dir.with_file_name(format!("{what} of {name}"));
    let twin = beside("git");
    copy_folder(dir, &twin);
    let mut arguments = vec!["restore", "--worktree", "--"];
    arguments.extend(chosen);
    git_ok(&twin, &arguments);
    let done = discard(&git, dir, DiscardList::Unstaged, chosen).unwrap_or_else(|error| panic!("{name}: {error:#}"));
    assert!(done.notices.is_empty(), "{name}: {:?}", done.notices);
    assert_eq!((state(dir), bytes(dir)), (state(&twin), bytes(&twin)), "{name}: beside Git");
    let trial = beside("apply");
    copy_folder(dir, &trial);
    let applied = git_try(&trial, &["stash", "apply"]);
    assert_eq!(applied.ok(), by_git != ByGit::Refused, "{name}: {}", applied.text());
    match by_git {
        ByGit::TheBytes => assert_eq!(bytes(&trial), had, "{name}: git stash apply"),
        ByGit::TheText => {
            let text = |all: Vec<Option<Vec<u8>>>| {
                let texts = all.into_iter().map(|one| String::from_utf8_lossy(&one.unwrap()).replace("\r\n", "\n"));
                texts.collect::<Vec<_>>()
            };
            assert_eq!(text(bytes(&trial)), text(had.clone()), "{name}: git stash apply");
        }
        ByGit::Refused => {}
    }
    let notices = git
        .undo_discard(&location(dir), &done, None, &Cancel::new())
        .unwrap_or_else(|error| panic!("{name}: undo: {error:#}"));
    assert!(notices.is_empty(), "{name}: {notices:?}");
    assert_eq!((state(dir), bytes(dir), stash_list(dir)), (before, had, String::new()), "{name}: after Undo");
}

fn commit_all(dir: &Path) {
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + 1, &["commit", "-q", "-m", "more"]);
}

/// The repository has CRLF in the content where its attributes say that it has none: what a checkout writes is not what
/// staging makes of it.
#[test]
fn a_content_that_staging_would_change() {
    let (_sb, dir) = case("not-normal");
    write(&dir, "crlf.txt", "one\r\ntwo\r\n");
    commit_all(&dir);
    write(&dir, ".gitattributes", "*.txt text eol=lf\n");
    git_ok(&dir, &["add", ".gitattributes"]);
    git_dated_ok(&dir, T0 + 2, &["commit", "-q", "-m", "attributes"]);
    write(&dir, "crlf.txt", "one\ntwo\n");
    there_and_back("only the line ends", &dir, &["crlf.txt"], ByGit::Refused);
    write(&dir, "crlf.txt", "one\nTWO\r\n");
    there_and_back("and a word", &dir, &["crlf.txt"], ByGit::Refused);
}

#[test]
fn line_ends_that_a_checkout_writes() {
    let (_sb, dir) = case("eol-crlf");
    write(&dir, ".gitattributes", "*.txt text eol=crlf\n");
    commit_all(&dir);
    write(&dir, "a.txt", "one\r\nTWO\r\nthree\r\n");
    there_and_back("written with CRLF", &dir, &["a.txt"], ByGit::TheBytes);
    write(&dir, "a.txt", "one\nTWO\r\nthree\n");
    there_and_back("mixed", &dir, &["a.txt"], ByGit::TheText);
}

/// A file that Git calls changed for its line ends alone, or that only left the index: the content is the one it goes back to
/// already, and it still has to become what a checkout writes. Its row would stay else, with nothing said.
#[test]
fn a_file_that_differs_only_in_its_line_ends() {
    let (sb, dir) = case("line-ends-only");
    git_ok(&dir, &["config", "core.autocrlf", "true"]);
    write(&dir, "a.txt", "one\r\ntwo\nthree\r\n");
    assert_eq!(git_ok(&dir, &["status", "--porcelain"]), " M a.txt\n");
    there_and_back("the line ends and no word", &dir, &["a.txt"], ByGit::TheText);

    git_ok(&dir, &["rm", "-q", "--cached", "a.txt"]);
    let before = state(&dir);
    let twin = sb.path("git");
    copy_folder(&dir, &twin);
    git_ok(&twin, &["restore", "--staged", "--worktree", "--source=HEAD", "--", "a.txt"]);
    let git = engine();
    let done = discard(&git, &dir, DiscardList::Staged, &["a.txt"]).unwrap();
    assert_eq!(state(&dir), state(&twin), "out of the index: beside Git");
    assert_eq!(git_ok(&dir, &["status", "--porcelain"]), "");
    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!((state(&dir), stash_list(&dir)), (before, String::new()), "out of the index: after Undo");

    // the rules go back too: what is right by the ones on the disk is not by those that come back
    let (_sb, dir) = case("line-ends-and-rules");
    write(&dir, ".gitattributes", "*.txt text eol=crlf\n");
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 1, &["commit", "-q", "-m", "attributes"]);
    write(&dir, "a.txt", "one\r\ntwo\r\nthree\r\n");
    git_ok(&dir, &["add", "a.txt"]);
    write(&dir, ".gitattributes", "*.txt text eol=lf\n");
    write(&dir, "a.txt", "one\ntwo\nthree\n");
    there_and_back("the rules and the line ends", &dir, &[".gitattributes", "a.txt"], ByGit::TheText);

    // and a file that is what a checkout writes is not touched, where Git writes it anew
    let (_sb, dir) = case("right-already");
    git_ok(&dir, &["rm", "-q", "--cached", "a.txt"]);
    let written = |dir: &Path| std::fs::metadata(dir.join("a.txt")).unwrap().modified().unwrap();
    let before = written(&dir);
    discard(&git, &dir, DiscardList::Staged, &["a.txt"]).unwrap();
    assert_eq!((written(&dir), git_ok(&dir, &["status", "--porcelain"]).as_str()), (before, ""));

    // nor is one that Git calls changed because its entry has another size, as after `core.autocrlf` was set: the entry gets the
    // size that the file has, else the row would stay
    let (_sb, dir) = case("right-with-an-old-size");
    git_ok(&dir, &["config", "core.autocrlf", "true"]);
    write(&dir, "a.txt", "one\r\ntwo\r\nthree\r\n");
    assert_eq!(git_ok(&dir, &["status", "--porcelain"]), " M a.txt\n");
    there_and_back("right, with an old size", &dir, &["a.txt"], ByGit::TheBytes);
    let before = written(&dir);
    discard(&git, &dir, DiscardList::Unstaged, &["a.txt"]).unwrap();
    assert_eq!((written(&dir), git_ok(&dir, &["status", "--porcelain"]).as_str()), (before, ""));
    assert_eq!(git.status(&location(&dir)).unwrap().changes, Vec::new());
}

/// What the engine does not convert, it neither reads for a copy nor writes back: it refuses by name.
#[test]
fn files_that_a_program_or_an_encoding_converts() {
    for (name, attributes) in [("encoding", "*.txt working-tree-encoding=UTF-16\n"), ("filter", "*.txt filter=own\n")] {
        let (_sb, dir) = case(name);
        git_ok(&dir, &["config", "filter.own.clean", "tr a-z A-Z"]);
        git_ok(&dir, &["config", "filter.own.smudge", "tr A-Z a-z"]);
        git_ok(&dir, &["config", "filter.own.required", "true"]);
        std::fs::write(dir.join(".git/info/attributes"), attributes).unwrap();
        write(&dir, "a.txt", "changed\n");
        write(&dir, "new.txt", "new\n");
        let git = engine();
        let before = (files(&dir), stash_list(&dir), index_bytes(&dir));
        for chosen in ["a.txt", "new.txt"] {
            let all = git.status(&location(&dir)).unwrap();
            let of_it: Vec<Change> = all.changes.into_iter().filter(|change| change.path == chosen).collect();
            let unread: Vec<String> = all.unread.iter().map(|unread| unread.path.clone()).collect();
            if of_it.is_empty() {
                assert!(unread.contains(&chosen.to_string()), "{name}: {chosen} is nowhere: {unread:?}");
                continue;
            }
            let done = git
                .discard_preview(&location(&dir), &of_it, DiscardList::Unstaged)
                .and_then(|seen| git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new()));
            match done {
                Ok(done) => {
                    // done with the conversion: then Undo gives the bytes
                    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
                }
                Err(error) => {
                    let said = format!("{error:#}");
                    println!("{name}, {chosen}: {said}");
                    assert!(said.contains(chosen) && said.contains("nothing was changed"), "{name}: {said}");
                }
            }
            assert_eq!((files(&dir), stash_list(&dir)), (before.0.clone(), before.1.clone()), "{name}: {chosen}");
        }
        assert!(!dir.join(".git/index.lock").exists());
    }
}

/// A large file of Git LFS: the copy has its pointer, the content is in the store, and not a second time among the objects.
#[test]
fn a_file_of_git_lfs_comes_back() {
    let (_sb, dir) = case("lfs");
    write(&dir, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    let content = |seed: u8| (0..600_000).map(|at: u32| (at.wrapping_mul(31) >> 3) as u8 ^ seed).collect::<Vec<u8>>();
    let git = engine();
    let stage = || {
        let status = git.status(&location(&dir)).unwrap();
        git.stage(&location(&dir), &status.changes).unwrap();
    };
    std::fs::write(dir.join("large.bin"), content(1)).unwrap();
    stage();
    git_ok(&dir, &["-c", "filter.lfs.clean=cat", "commit", "-q", "-m", "large"]);
    std::fs::write(dir.join("large.bin"), content(2)).unwrap();
    std::fs::write(dir.join("new.bin"), content(3)).unwrap();
    let done = discard(&git, &dir, DiscardList::Unstaged, &["large.bin", "new.bin"]).unwrap();
    assert!(done.notices.is_empty(), "{:?}", done.notices);
    assert!(std::fs::read(dir.join("large.bin")).unwrap() == content(1), "the committed content");
    assert!(!dir.join("new.bin").exists());
    let pointer = |name: &str| git_ok(&dir, &["cat-file", "blob", name]);
    for name in ["stash@{0}:large.bin", "stash@{0}^3:new.bin"] {
        assert!(pointer(name).starts_with("version https://git-lfs.github.com/spec/v1\n"), "{name}: {}", pointer(name));
    }
    let sizes = git_ok(&dir, &["cat-file", "--batch-all-objects", "--batch-check=%(objectsize)"]);
    assert!(sizes.lines().all(|size| size.parse::<u64>().unwrap() < 100_000), "a content among the objects: {sizes}");
    let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert!(std::fs::read(dir.join("large.bin")).unwrap() == content(2), "the changed one is back");
    assert!(std::fs::read(dir.join("new.bin")).unwrap() == content(3), "and the new one");
    assert_eq!(stash_list(&dir), "");
}

#[test]
fn a_sparse_checkout() {
    let (_sb, dir) = case("sparse");
    git_ok(&dir, &["sparse-checkout", "set", "--no-cone", "/*", "!/sub/"]);
    assert!(!dir.join("sub/c.txt").exists());
    // inside, with an entry outside that stays as it is
    change_a(&dir);
    write(&dir, "new.txt", "new\n");
    let git = engine();
    let before = (state(&dir), git_ok(&dir, &["ls-files", "-t"]));
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt", "new.txt"]).unwrap();
    assert_eq!(git_ok(&dir, &["status", "--porcelain"]), "");
    assert_eq!(git_ok(&dir, &["ls-files", "-t"]), before.1);
    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert_eq!((state(&dir), git_ok(&dir, &["ls-files", "-t"])), before);
    // a file that is there although it is outside
    write(&dir, "sub/c.txt", "changed outside\n");
    let status = git.status(&location(&dir)).unwrap();
    let outside: Vec<Change> = status.changes.into_iter().filter(|change| change.path == "sub/c.txt").collect();
    if !outside.is_empty() {
        let before = (files(&dir), stash_list(&dir));
        let error = git.discard_preview(&location(&dir), &outside, DiscardList::Unstaged).expect_err("a question");
        println!("outside: {error:#}");
        assert_eq!((files(&dir), stash_list(&dir)), before);
    }
}

#[test]
fn repositories_where_nothing_can_be_discarded() {
    let git = engine();
    let (sb, dir) = case("bare");
    change_a(&dir);
    let chosen = rows(&git, &dir, DiscardList::Unstaged, &["a.txt"]);
    let bare = sb.path("bare.git");
    git_ok(&dir, &["clone", "-q", "--bare", ".", &bare.to_string_lossy()]);
    let place = git.open(&bare).unwrap();
    let error = git.discard_preview(&place, &chosen, DiscardList::Unstaged).expect_err("a question");
    println!("bare: {error:#}");

    // a repository without a commit, from the Staged list: `git rm` of a new file
    let sb = Sandbox::new("unborn-staged");
    let dir = sb.path("engine");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    write(&dir, "x/staged.txt", "staged\n");
    write(&dir, "other.txt", "other\n");
    git_ok(&dir, &["add", "-A"]);
    let twin = sb.path("git");
    copy_folder(&dir, &twin);
    git_ok(&twin, &["rm", "-q", "-f", "--", "x/staged.txt"]);
    let seen = preview(&git, &dir, DiscardList::Staged, &["x/staged.txt"]).unwrap();
    assert_eq!(
        (seen.cannot_keep, seen.deletes.as_slice()),
        (Some(CannotKeep::NoCommit), &["x/staged.txt".to_string()][..])
    );
    git.discard(&location(&dir), &seen, &Keep::Nothing, None, &Cancel::new()).unwrap();
    assert_eq!(state(&dir), state(&twin));
}

/// The references of a reftable: the copy cannot be put into its list, and then nothing is discarded.
#[test]
fn a_reftable_is_refused_before_anything_changes() {
    let sb = Sandbox::new("reftable");
    let dir = sb.path("engine");
    std::fs::create_dir_all(&dir).unwrap();
    if !git_try(&dir, &["init", "-q", "--ref-format=reftable", "--initial-branch=main"]).ok() {
        common::not_run("a reftable: this Git has none");
        return;
    }
    write(&dir, "a.txt", "one\n");
    git_ok(&dir, &["add", "a.txt"]);
    git_ok(&dir, &["-c", "user.name=A", "-c", "user.email=a@example.com", "commit", "-q", "-m", "one"]);
    write(&dir, "a.txt", "changed\n");
    let git = engine();
    let place = git.open(&dir).unwrap();
    let status = git.status(&place).unwrap();
    let before = (files(&dir), index_bytes(&dir));
    let done = git
        .discard_preview(&place, &status.changes, DiscardList::Unstaged)
        .and_then(|seen| git.discard(&place, &seen, &keep(), None, &Cancel::new()));
    println!("reftable: {:#}", done.expect_err("discarded"));
    assert_eq!((files(&dir), index_bytes(&dir), stash_list(&dir)), (before.0, before.1, String::new()));
}

/// The copy stands by itself: a full `git gc` leaves all of it, and `git fsck` finds nothing wrong.
#[test]
fn the_copy_outlives_a_garbage_collection() {
    let git = engine();
    let (sb, dir) = case("collected");
    staged_and_more(&dir);
    write(&dir, "new.txt", "new\n");
    write(&dir, "b.txt", "with\r\nboth\n");
    git_ok(&dir, &["config", "core.autocrlf", "true"]);
    let before = state(&dir);
    let done = discard(&git, &dir, DiscardList::Unstaged, &["a.txt", "b.txt", "new.txt"]).unwrap();
    git_ok(&dir, &["fsck", "--strict", "--no-dangling"]);
    // (the bytes with their line ends are for Undo alone: an old object that nothing names goes after two weeks)
    git_ok(&dir, &["gc", "-q", "--prune=now"]);
    let trial = sb.path("apply");
    copy_folder(&dir, &trial);
    git_ok(&trial, &["stash", "apply"]);
    let text = |name: &str| read(&trial, name).replace("\r\n", "\n");
    assert_eq!([text("a.txt"), text("new.txt"), text("b.txt")], ["one\n2\nthree\n", "new\n", "with\nboth\n"]);
    // Undo gives the files, or says what is missing and changes nothing
    let after = (state(&dir), stash_list(&dir));
    match git.undo_discard(&location(&dir), &done, None, &Cancel::new()) {
        Ok(notices) => {
            println!("undo after gc: {notices:?}");
            let now = state(&dir);
            assert_eq!((now.index, now.status), (before.index, before.status));
            assert_eq!(read(&dir, "new.txt").trim_end(), "new");
            let exact = files(&dir) == before.files;
            assert!(exact || !notices.is_empty(), "other bytes without a word");
            assert!(exact || !stash_list(&dir).is_empty(), "and the copy is gone");
        }
        Err(error) => {
            println!("undo after gc: {error:#}");
            assert_eq!((state(&dir), stash_list(&dir)), after);
        }
    }
}

#[test]
fn ten_thousand_files_at_once() {
    let git = engine();
    let (_sb, dir) = case("many");
    for at in 0..5_000 {
        write(&dir, &format!("many/{}/old {at}", at % 50), &format!("old {at}\n"));
    }
    commit_all(&dir);
    for at in 0..5_000 {
        write(&dir, &format!("many/{}/old {at}", at % 50), &format!("changed {at}\n"));
        write(&dir, &format!("many/{}/new {at}", at % 50), &format!("new {at}\n"));
    }
    let before = state(&dir);
    let all = git.status(&location(&dir)).unwrap().changes;
    assert_eq!(all.len(), 10_000);
    let seen = git.discard_preview(&location(&dir), &all, DiscardList::Unstaged).unwrap();
    let done = git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new()).unwrap();
    assert_eq!((done.restored.len(), done.deleted.len(), done.notices.len()), (5_000, 5_000, 0));
    assert_eq!(git_ok(&dir, &["status", "--porcelain"]), "");
    // more than two are not named one by one in a refusal
    for at in 0..20 {
        write(&dir, &format!("many/{}/old {at}", at % 50), "newer\n");
    }
    let error = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).expect_err("undone");
    let said = format!("{error:#}");
    assert!(said.contains(" and 10 more changed after the discard"), "{said}");
    for at in 0..20 {
        git_ok(&dir, &["restore", "--", &format!("many/{}/old {at}", at % 50)]);
    }
    let notices = git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(state(&dir), before);
}

/// On a disk that does not tell capitals apart a tracked file that was renamed in its capitals alone is no new file.
#[test]
fn a_file_with_other_capitals_is_not_a_new_one() {
    common::on_both_disks_that_ignore_capitals("odd_repositories::a_file_with_other_capitals_is_not_a_new_one", || {
        let git = engine();
        let (_sb, dir) = case("capitals");
        if !dir.join("A.TXT").exists() {
            return println!("this disk tells capitals apart");
        }
        git_ok(&dir, &["config", "core.ignorecase", "false"]);
        std::fs::rename(dir.join("a.txt"), dir.join("A-between")).unwrap();
        std::fs::rename(dir.join("A-between"), dir.join("A.txt")).unwrap();
        write(&dir, "A.txt", "the only place of this text\n");
        let status = git.status(&location(&dir)).unwrap();
        println!("{:?}", status.changes.iter().map(|change| (&change.path, change.worktree_code)).collect::<Vec<_>>());
        for change in status.changes {
            let before = (files(&dir), stash_list(&dir));
            let one = std::slice::from_ref(&change);
            let done = git
                .discard_preview(&location(&dir), one, DiscardList::Unstaged)
                .and_then(|seen| git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new()));
            match done {
                Err(error) => {
                    println!("{}: {error:#}", change.path);
                    assert_eq!((files(&dir), stash_list(&dir)), before);
                }
                Ok(done) => {
                    git.undo_discard(&location(&dir), &done, None, &Cancel::new()).unwrap();
                    assert_eq!((files(&dir), stash_list(&dir)), before, "{}", change.path);
                }
            }
        }
        assert_eq!(read(&dir, "A.txt"), "the only place of this text\n");
    });
}
