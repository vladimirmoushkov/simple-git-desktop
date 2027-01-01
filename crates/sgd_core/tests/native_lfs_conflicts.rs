//! A conflict in a Git LFS file: Git merges the pointers as text, and what the working folder has is a text with markers, or
//! the whole content of one version. It can be aborted, skipped, and settled by taking a side, as with Git and the real
//! git-lfs, and what the person put there meanwhile is in the store before it goes.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, CherryPickOptions, ConflictSide, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

fn big(seed: u8, length: usize) -> Vec<u8> {
    (0..length).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

struct Case {
    sandbox: Sandbox,
    seed: PathBuf,
}

/// `main` and `side` both change `a.bin`; `side` deletes `mine.bin`, which `main` changes, and `main` deletes `theirs.bin`,
/// which `side` changes. `other.bin` is changed by `side` alone.
fn case(name: &str) -> Case {
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for these tests");
    let sandbox = Sandbox::new(name);
    let seed = sandbox.init("seed");
    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.process", "git-lfs filter-process"),
        ("filter.lfs.required", "true"),
    ] {
        run(&seed, &["config", key, value]);
    }
    sandbox.write(&seed, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    for (name, content) in [("a.bin", 1), ("mine.bin", 2), ("theirs.bin", 3), ("other.bin", 4)] {
        sandbox.write_bytes(&seed, name, &big(content, 3_000));
    }
    sandbox.commit(&seed, "one");
    run(&seed, &["switch", "--quiet", "-c", "side"]);
    sandbox.write_bytes(&seed, "a.bin", &big(11, 400_000));
    std::fs::remove_file(seed.join("mine.bin")).unwrap();
    sandbox.write_bytes(&seed, "theirs.bin", &big(13, 5_000));
    sandbox.write_bytes(&seed, "other.bin", &big(14, 6_000));
    sandbox.commit(&seed, "side");
    run(&seed, &["switch", "--quiet", "main"]);
    sandbox.write_bytes(&seed, "a.bin", &big(21, 7_000));
    sandbox.write_bytes(&seed, "mine.bin", &big(22, 8_000));
    std::fs::remove_file(seed.join("theirs.bin")).unwrap();
    sandbox.commit(&seed, "main");
    Case { sandbox, seed }
}

fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let entries = std::fs::read_dir(folder).unwrap().flatten();
    let mut found: Vec<_> = entries
        .filter(|entry| entry.path().is_file() && entry.file_name() != ".git")
        .map(|entry| (entry.file_name().into_string().unwrap(), std::fs::read(entry.path()).unwrap()))
        .collect();
    found.sort();
    found
}

/// The entries of the index with their stages, the status as Git with git-lfs sees it, and the files.
fn state(folder: &Path) -> (String, String, Vec<(String, Vec<u8>)>) {
    let entries = run(folder, &["ls-files", "--stage"]);
    (entries, run(folder, &["--no-optional-locks", "status", "--porcelain"]), files(folder))
}

/// Each file with its size and its beginning.
fn shown(files: &[(String, Vec<u8>)]) -> Vec<String> {
    let start = |bytes: &[u8]| String::from_utf8_lossy(&bytes[..bytes.len().min(400)]).into_owned();
    files.iter().map(|(name, bytes)| format!("{name} {} {:?}", bytes.len(), start(bytes))).collect()
}

/// Git's command, which may end with a conflict.
fn git(folder: &Path, arguments: &[&str]) {
    let out = common::command().current_dir(folder).args(arguments).output().unwrap();
    assert!(out.status.code().is_some_and(|code| code < 2), "{arguments:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn has_stored(folder: &Path, content: &[u8]) -> bool {
    fn walk(folder: &Path, content: &[u8]) -> bool {
        let Ok(entries) = std::fs::read_dir(folder) else { return false };
        entries.flatten().map(|entry| entry.path()).any(|path| {
            if path.is_dir() { walk(&path, content) } else { std::fs::read(&path).is_ok_and(|found| found == content) }
        })
    }
    walk(&folder.join(".git/lfs/objects"), content)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    Merge,
    Pick,
    Stash,
}

const ALL: [How; 3] = [How::Merge, How::Pick, How::Stash];

/// Two equal repositories: Git's, and the engine's.
struct Pair {
    theirs: Case,
    ours: Case,
    git: Git,
    at: RepositoryLocation,
}

/// Both stopped at the conflict, each by its own program, and found in the same state.
fn stopped(name: &str, how: How) -> Pair {
    stopped_in(name, how, false)
}

/// `pointers`: as after a clone without the contents. Neither repository has one, and no program for them; Git stops both.
fn stopped_in(name: &str, how: How, pointers: bool) -> Pair {
    common::git_executable();
    let (theirs, ours) = (case(&format!("{name}_git")), case(&format!("{name}_ours")));
    let git_engine = common::native([]);
    let at = git_engine.open(&ours.seed).unwrap();
    let cancel = Cancel::new();
    let head = |case: &Case| run(&case.seed, &["rev-parse", "HEAD"]).trim().to_string();
    if pointers {
        for case in [&theirs, &ours] {
            run(&case.seed, &["config", "--remove-section", "filter.lfs"]);
            std::fs::remove_dir_all(case.seed.join(".git/lfs")).unwrap();
            for name in ["a.bin", "mine.bin", "other.bin"] {
                std::fs::remove_file(case.seed.join(name)).unwrap();
            }
            run(&case.seed, &["checkout", "--quiet", "--", "."]);
            assert!(text(&case.seed, "a.bin").starts_with("version https://git-lfs"));
        }
    }
    match how {
        How::Merge if pointers => {
            for case in [&theirs, &ours] {
                git(&case.seed, &["merge", "side"]);
            }
        }
        How::Pick if pointers => {
            for case in [&theirs, &ours] {
                git(&case.seed, &["cherry-pick", "side"]);
            }
        }
        How::Merge => {
            // (the engine merges by the short name, which is in the markers)
            git(&theirs.seed, &["merge", "side"]);
            git_engine.merge_branch(&at, "main", &head(&ours), "side", None, &cancel).expect_err("a conflict");
        }
        How::Pick => {
            git(&theirs.seed, &["cherry-pick", "side"]);
            let side = run(&ours.seed, &["rev-parse", "side"]).trim().to_string();
            let _ = git_engine.cherry_pick(&at, &[side], &CherryPickOptions::default(), None, &cancel);
        }
        How::Stash => {
            for case in [&theirs, &ours] {
                case.sandbox.write_bytes(&case.seed, "a.bin", &big(31, 9_000));
                run(&case.seed, &["stash", "push", "--quiet"]);
                case.sandbox.write_bytes(&case.seed, "a.bin", &big(32, 9_500));
                case.sandbox.commit(&case.seed, "after the stash");
            }
            git(&theirs.seed, &["stash", "apply"]);
            let stashes = git_engine.stashes(&at).unwrap();
            let _ = git_engine.apply_stash(&at, &stashes[0], false, &cancel);
        }
    }
    let (want, found) = (state(&theirs.seed), state(&ours.seed));
    assert!(want.1.contains("UU a.bin"), "{how:?}: the premise: {}", want.1);
    assert_eq!((&found.0, &found.1), (&want.0, &want.1), "{how:?}");
    Pair { theirs, ours, git: git_engine, at }
}

impl Pair {
    fn assert_same(&self, what: &str) {
        let (want, found) = (state(&self.theirs.seed), state(&self.ours.seed));
        assert_eq!((&found.0, &found.1), (&want.0, &want.1), "{what}");
        assert_eq!(shown(&found.2), shown(&want.2), "{what}");
        assert!(found.2 == want.2, "{what}: the files differ");
    }
}

fn text(folder: &Path, name: &str) -> String {
    String::from_utf8_lossy(&std::fs::read(folder.join(name)).unwrap()).into_owned()
}

fn is_text_of_the_merge(text: &str) -> bool {
    text.contains("<<<<<<<") && text.contains("oid sha256:")
}

/// Nothing was downloaded: the conflict ends all the same, and the files have the pointers that they had before.
#[test]
fn a_conflict_ends_with_pointers_where_the_content_is_not_there() {
    type End = fn(&Pair) -> Vec<String>;
    let ends: [(&str, How, &[&[&str]], End); 5] = [
        ("abort", How::Merge, &[&["merge", "--abort"]], |pair| {
            pair.git.abort_merge(&pair.at, &[], None, &Cancel::new()).unwrap()
        }),
        ("ours", How::Merge, &[&["checkout", "--ours", "--", "a.bin"], &["add", "a.bin"]], |pair| {
            pair.git.take_conflict_side_noticing(&pair.at, "a.bin", ConflictSide::Ours, &Cancel::new()).unwrap()
        }),
        ("theirs", How::Merge, &[&["checkout", "--theirs", "--", "a.bin"], &["add", "a.bin"]], |pair| {
            pair.git.take_conflict_side_noticing(&pair.at, "a.bin", ConflictSide::Theirs, &Cancel::new()).unwrap()
        }),
        ("abort a pick", How::Pick, &[&["cherry-pick", "--abort"]], |pair| {
            pair.git.abort_cherry_pick_noticing(&pair.at, None, &Cancel::new()).unwrap()
        }),
        ("skip", How::Pick, &[&["cherry-pick", "--skip"]], |pair| {
            pair.git.skip_cherry_pick(&pair.at, None, &Cancel::new()).unwrap().notices
        }),
    ];
    for (what, how, commands, end) in ends {
        let pair = stopped_in("lfs_conflict_pointers", how, true);
        let notices = end(&pair).join("\n");
        for command in commands {
            git(&pair.theirs.seed, command);
        }
        pair.assert_same(what);
        let there = text(&pair.ours.seed, "a.bin");
        assert!(there.starts_with("version https://git-lfs") && !there.contains("<<<<"), "{what}: {there}");
        assert!(notices.contains("a.bin") && notices.contains("Download LFS files"), "{what}: {notices}");
        assert!(!notices.contains("prune"), "{what}: {notices}");
    }
}

/// One of the contents is there: that file gets it, and only the other one is named.
#[test]
fn an_abort_writes_each_content_that_is_there() {
    let pair = stopped_in("lfs_conflict_some", How::Merge, true);
    let pointer = run(&pair.ours.seed, &["show", "main:other.bin"]);
    let oid = pointer.lines().nth(1).unwrap().trim_start_matches("oid sha256:").to_string();
    let object = format!(".git/lfs/objects/{}/{}/{oid}", &oid[..2], &oid[2..4]);
    pair.ours.sandbox.write_bytes(&pair.ours.seed, &object, &big(4, 3_000));
    let notices = pair.git.abort_merge(&pair.at, &[], None, &Cancel::new()).unwrap().join("\n");
    assert_eq!(std::fs::read(pair.ours.seed.join("other.bin")).unwrap(), big(4, 3_000));
    assert!(text(&pair.ours.seed, "a.bin").starts_with("version https://git-lfs"));
    assert!(notices.contains("a.bin") && !notices.contains("other.bin"), "{notices}");
}

/// What the merge wrote into the file is nothing to keep, what a person changed in it is, and the message says where it is.
#[test]
fn only_what_a_person_made_of_a_conflict_is_kept() {
    for how in [How::Merge, How::Pick] {
        for touched in [false, true] {
            let pair = stopped("lfs_conflict_kept", how);
            let mut there = text(&pair.ours.seed, "a.bin");
            assert!(is_text_of_the_merge(&there), "{there}");
            if touched {
                there.push_str("a line of mine\n");
                pair.ours.sandbox.write(&pair.ours.seed, "a.bin", &there);
            }
            let notices = match how {
                How::Pick => pair.git.abort_cherry_pick_noticing(&pair.at, None, &Cancel::new()).unwrap(),
                _ => {
                    let lost = pair.git.count_lost_with_merge(&pair.at).unwrap();
                    pair.git.abort_merge(&pair.at, &lost, None, &Cancel::new()).unwrap()
                }
            };
            assert_eq!(std::fs::read(pair.ours.seed.join("a.bin")).unwrap(), big(21, 7_000));
            assert_eq!(has_stored(&pair.ours.seed, there.as_bytes()), touched, "{how:?}");
            let kept = notices.iter().find(|notice| notice.contains("git lfs prune"));
            assert_eq!(kept.is_some(), touched, "{notices:?}");
            if let Some(kept) = kept {
                assert_eq!(named_object(&pair.ours.seed, kept).unwrap(), there.as_bytes());
                // (a commit that names the content protects it from prune)
                assert!(kept.contains("may delete it") && kept.contains(" .git/lfs/objects/"), "{kept}");
            }
        }
    }
}

#[test]
fn a_merge_with_a_conflict_in_a_large_file_is_aborted() {
    for own in [false, true] {
        let pair = stopped("lfs_conflict_abort", How::Merge);
        if own {
            // the person's own half-done resolution, which is in no store
            pair.ours.sandbox.write_bytes(&pair.ours.seed, "a.bin", &big(99, 12_000));
        }
        let lost = pair.git.count_lost_with_merge(&pair.at).unwrap();
        assert_eq!(lost, if own { vec!["a.bin"] } else { vec![] });
        pair.git.abort_merge(&pair.at, &lost, None, &Cancel::new()).unwrap();
        git(&pair.theirs.seed, &["merge", "--abort"]);
        pair.assert_same("aborted");
        assert_eq!(std::fs::read(pair.ours.seed.join("a.bin")).unwrap(), big(21, 7_000));
        assert_eq!(has_stored(&pair.ours.seed, &big(99, 12_000)), own);
    }
}

/// A content that was changed in its old size and time after the person was asked is no content the person agreed to lose.
#[test]
fn a_large_file_in_conflict_that_was_changed_since_it_was_shown_stays() {
    for taken_over in [false, true] {
        let pair = stopped("lfs_conflict_seen", How::Merge);
        let file = pair.ours.seed.join("a.bin");
        std::fs::write(&file, big(99, 12_000)).unwrap();
        let seen = pair.git.merge_to_abort(&pair.at).unwrap();
        assert_eq!(seen.lost, ["a.bin"]);
        let to = file.clone();
        let change = move || {
            let time = std::fs::metadata(&to).unwrap().modified().unwrap();
            std::fs::write(&to, big(98, 12_000)).unwrap();
            std::fs::File::options().write(true).open(&to).unwrap().set_modified(time).unwrap();
        };
        let hits = std::rc::Rc::new(std::cell::Cell::new(0));
        if taken_over {
            let hit = hits.clone();
            sgd_core::native_write::set_failpoint(Some(Box::new(move |step: &str| {
                if step == "abort:between" {
                    hit.set(hit.get() + 1);
                    change();
                }
                None
            })));
        } else {
            change();
        }
        let done = pair.git.abort_merge_as_seen(&pair.at, &seen, None, &Cancel::new());
        sgd_core::native_write::set_failpoint(None);
        assert_eq!(hits.get(), usize::from(taken_over), "the step was not met");
        let error = done.expect_err("refused").to_string();
        assert!(error.starts_with("error: the merge in progress is not as it was when it was shown"), "{error}");
        assert!(std::fs::read(&file).unwrap() == big(98, 12_000), "taken over {taken_over}");
        assert!(pair.ours.seed.join(".git/MERGE_HEAD").is_file() && !pair.ours.seed.join(".git/index.lock").exists());
    }
}

/// The same resolution, in a file that the index trusts by its times: its pointer is in Git, its content only in the file.
#[test]
fn a_content_that_only_the_file_has_is_stored_when_its_times_are_trusted() {
    let pair = stopped("lfs_conflict_trusted", How::Merge);
    pair.ours.sandbox.write_bytes(&pair.ours.seed, "a.bin", &big(99, 12_000));
    let index = std::fs::File::options().write(true).open(pair.ours.seed.join(".git/index")).unwrap();
    index.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    pair.git.abort_merge(&pair.at, &["a.bin".to_string()], None, &Cancel::new()).unwrap();
    assert_eq!(std::fs::read(pair.ours.seed.join("a.bin")).unwrap(), big(21, 7_000));
    assert!(has_stored(&pair.ours.seed, &big(99, 12_000)));
}

#[test]
fn a_pick_with_a_conflict_in_a_large_file_is_aborted_and_skipped() {
    for skip in [false, true] {
        let pair = stopped("lfs_conflict_pick", How::Pick);
        if skip {
            pair.git.skip_cherry_pick(&pair.at, None, &Cancel::new()).unwrap();
            git(&pair.theirs.seed, &["cherry-pick", "--skip"]);
        } else {
            pair.git.abort_cherry_pick(&pair.at, None, &Cancel::new()).unwrap();
            git(&pair.theirs.seed, &["cherry-pick", "--abort"]);
        }
        pair.assert_same(if skip { "skipped" } else { "aborted" });
        assert_eq!(std::fs::read(pair.ours.seed.join("a.bin")).unwrap(), big(21, 7_000));
    }
}

/// Each side of each conflict: the content is written, and what the person had put there is in the store.
#[test]
fn a_side_of_a_large_file_is_taken() {
    for how in ALL {
        for side in [ConflictSide::Ours, ConflictSide::Theirs] {
            let pair = stopped("lfs_conflict_side", how);
            pair.ours.sandbox.write_bytes(&pair.ours.seed, "a.bin", &big(98, 11_000));
            pair.git.take_conflict_side(&pair.at, "a.bin", side, &Cancel::new()).unwrap();
            let flag = if side == ConflictSide::Ours { "--ours" } else { "--theirs" };
            git(&pair.theirs.seed, &["checkout", flag, "--", "a.bin"]);
            git(&pair.theirs.seed, &["add", "a.bin"]);
            pair.assert_same(&format!("{how:?} {side:?}"));
            assert!(has_stored(&pair.ours.seed, &big(98, 11_000)), "{how:?} {side:?}");
        }
    }
}

/// One side changed the file, the other deleted it: the working folder has the whole content.
#[test]
fn a_side_that_deleted_a_large_file_is_taken() {
    for (file, side, deleted) in [
        ("mine.bin", ConflictSide::Ours, false),
        ("mine.bin", ConflictSide::Theirs, true),
        ("theirs.bin", ConflictSide::Ours, true),
        ("theirs.bin", ConflictSide::Theirs, false),
    ] {
        let pair = stopped("lfs_conflict_deleted", How::Merge);
        pair.git.take_conflict_side(&pair.at, file, side, &Cancel::new()).unwrap();
        git(&pair.theirs.seed, &[if deleted { "rm" } else { "add" }, "--", file]);
        pair.assert_same(&format!("{file} {side:?}"));
    }
}

/// The object that a sentence names, read where the person is.
fn named_object(folder: &Path, said: &str) -> Option<Vec<u8>> {
    let word = said.split_whitespace().find(|word| word.contains("lfs/objects/"))?;
    // (a whole path replaces the folder)
    Some(std::fs::read(folder.join(word)).unwrap_or_else(|error| panic!("{word}: {error}")))
}

fn copy_folder(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_folder(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// It stops at any step: once the person's file has gone, a sentence of that try or of the next says where the content is.
#[test]
fn a_stop_halfway_says_where_the_content_is() {
    type End = fn(&Git, &RepositoryLocation) -> anyhow::Result<Vec<String>>;
    let mine = big(97, 12_000);
    let ends: [(&str, How, End); 4] = [
        ("abort", How::Merge, |git, at| git.abort_merge(at, &["a.bin".to_string()], None, &Cancel::new())),
        ("abort a pick", How::Pick, |git, at| git.abort_cherry_pick_noticing(at, None, &Cancel::new())),
        ("skip", How::Pick, |git, at| git.skip_cherry_pick(at, None, &Cancel::new()).map(|result| result.notices)),
        ("ours", How::Merge, |git, at| {
            git.take_conflict_side_noticing(at, "a.bin", ConflictSide::Ours, &Cancel::new())
        }),
    ];
    for (what, how, end) in ends {
        let pair = stopped("lfs_conflict_halfway", how);
        let git = &pair.git;
        pair.ours.sandbox.write_bytes(&pair.ours.seed, "a.bin", &mine);
        // (which step fails, 0: none. What was said, how many steps there were, and whether the file had gone)
        let try_with = |failing: usize| {
            let folder = pair.ours.sandbox.path(&[&format!("try{failing}")]);
            copy_folder(&pair.ours.seed, &folder);
            let at = git.open(&folder).unwrap();
            let words = |answer: anyhow::Result<Vec<String>>| match answer {
                Ok(notices) => notices.join("\n"),
                Err(error) => error.to_string(),
            };
            let steps = std::rc::Rc::new(std::cell::Cell::new(0));
            let counted = steps.clone();
            sgd_core::native_write::set_failpoint(Some(Box::new(move |_| {
                counted.set(counted.get() + 1);
                (counted.get() == failing).then_some(false)
            })));
            let first = end(git, &at);
            sgd_core::native_write::set_failpoint(None);
            let gone = std::fs::read(folder.join("a.bin")).ok().as_ref() != Some(&mine);
            // (it may also end with the file left as it is, and says so)
            let said = if gone || first.is_ok() { words(first) } else { words(end(git, &at)) };
            assert!(
                named_object(&folder, &said).is_some_and(|object| object == mine),
                "{what}, step {failing}: {said}"
            );
            std::fs::remove_dir_all(&folder).unwrap();
            (steps.get(), gone)
        };
        let (steps, _) = try_with(0);
        let halfway = (1..=steps).filter(|step| try_with(*step).1).count();
        assert!(halfway > 1, "{what}: no stop after the file was replaced");
    }
}

/// The store of a linked worktree is in the folder of the main one, where `.git` below the worktree leads nowhere.
#[test]
fn the_notice_names_the_real_place_in_a_linked_worktree() {
    let case = case("lfs_conflict_linked");
    let linked = case.sandbox.path(&["linked"]);
    run(&case.seed, &["worktree", "add", "--quiet", "-b", "other", linked.to_str().unwrap(), "main"]);
    git(&linked, &["merge", "side"]);
    case.sandbox.write_bytes(&linked, "a.bin", &big(97, 12_000));
    let engine = common::native([]);
    let at = engine.open(&linked).unwrap();
    let notices = engine.abort_merge(&at, &["a.bin".to_string()], None, &Cancel::new()).unwrap().join("\n");
    assert_eq!(named_object(&linked, &notices), Some(big(97, 12_000)), "{notices}");
}

/// The text that applying a stash wrote is nobody's work, whoever applied it, and with a line of the person it is.
#[test]
fn a_side_taken_after_a_stash_keeps_only_what_a_person_made() {
    for (style, touched) in [("merge", false), ("diff3", false), ("merge", true)] {
        for by_git in [false, true] {
            let pair = stopped("lfs_conflict_stash_text", How::Stash);
            // (`theirs` was stopped by Git)
            let folder = if by_git { &pair.theirs.seed } else { &pair.ours.seed };
            let at = pair.git.open(folder).unwrap();
            if style == "diff3" {
                run(folder, &["config", "merge.conflictStyle", style]);
                run(folder, &["reset", "--quiet", "--hard"]);
                if by_git {
                    git(folder, &["stash", "apply"]);
                } else {
                    let stashes = pair.git.stashes(&at).unwrap();
                    let _ = pair.git.apply_stash(&at, &stashes[0], false, &Cancel::new());
                }
            }
            let mut there = text(folder, "a.bin");
            assert!(is_text_of_the_merge(&there) && there.contains("|||||||") == (style == "diff3"), "{there}");
            if touched {
                there.push_str("a line of mine\n");
                std::fs::write(folder.join("a.bin"), &there).unwrap();
            }
            let taken = pair.git.take_conflict_side_noticing(&at, "a.bin", ConflictSide::Ours, &Cancel::new());
            let notices = taken.unwrap().join("\n");
            assert_eq!(notices.contains("prune"), touched, "{style}, by Git {by_git}: {notices}");
            assert_eq!(has_stored(folder, there.as_bytes()), touched, "{style}, by Git {by_git}");
        }
    }
}
