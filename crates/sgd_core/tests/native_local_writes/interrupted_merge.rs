//! A merge that is stopped between the index and `MERGE_HEAD` is known by its note (`sgd-merging`) and can be continued.

use super::support::*;
use sgd_core::native_write::{create_branch, delete_branch, rename_branch, set_failpoint};
use sgd_core::{Cancel, Git, InterruptedMerge, InterruptedMergeState as State, RepositoryLocation};
use std::path::{Path, PathBuf};

/// `side` adds new.txt (and changes a.txt as `main` does, for a conflict), `other` adds other.txt.
fn begin(name: &str, conflict: bool) -> (Sandbox, Pair) {
    let sb = Sandbox::new(name);
    let pair = Pair::empty(&sb);
    pair.both(|d| {
        let commit = |file: &str, text: &str, time: i64| {
            write(d, file, text);
            git_ok(d, &["add", "-A"]);
            git_dated_ok(d, time, &["commit", "-q", "-m", text.trim()]);
        };
        commit("a.txt", "base\n", T0);
        git_ok(d, &["branch", "other"]);
        git_ok(d, &["switch", "-q", "-c", "side"]);
        commit("new.txt", "side\n", T0 + 10);
        if conflict {
            commit("a.txt", "theirs\n", T0 + 15);
        }
        git_ok(d, &["switch", "-q", "other"]);
        commit("other.txt", "other\n", T0 + 17);
        git_ok(d, &["switch", "-q", "main"]);
        commit("a.txt", "main\n", T0 + 20);
    });
    (sb, pair)
}

/// The Git folder of the checkout `d`, a linked worktree's own.
fn folder(d: &Path) -> PathBuf {
    PathBuf::from(git_ok(d, &["rev-parse", "--absolute-git-dir"]).trim())
}

/// The names in it (no Git program is run that would refresh the index).
fn files(d: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder(d))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn index(d: &Path) -> Vec<u8> {
    std::fs::read(folder(d).join("index")).unwrap()
}

fn note(d: &Path) -> PathBuf {
    folder(d).join("sgd-merging")
}

fn at(d: &Path) -> RepositoryLocation {
    native().open(d).unwrap()
}

fn merge(d: &Path, source: &str) -> anyhow::Result<()> {
    native_dated(T0 + 100).merge_branch(&at(d), "main", &head_id(d), source, None, &Cancel::new())
}

/// The process dies at the step `name` of the merge. False when the merge never came there.
fn die_at(d: &Path, source: &str, name: &'static str) -> bool {
    set_failpoint(Some(Box::new(move |step| (step == name).then_some(true))));
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| merge(d, source))).is_err();
    set_failpoint(None);
    died
}

fn seen(d: &Path) -> Option<InterruptedMerge> {
    native().interrupted_merge(&at(d)).unwrap()
}

fn commit(d: &Path) -> anyhow::Result<()> {
    let git = native_dated(T0 + 200);
    let request = sgd_core::native_write::CommitRequest { message: "joined".into(), ..Default::default() };
    sgd_core::native_write::commit(&git, &at(d), &request, &Cancel::new()).map(|_| ())
}

fn state_files(d: &Path) -> Vec<Option<String>> {
    ["MERGE_HEAD", "MERGE_MODE", "MERGE_MSG"].map(|name| std::fs::read_to_string(folder(d).join(name)).ok()).to_vec()
}

fn parents(d: &Path) -> usize {
    git_ok(d, &["rev-list", "--parents", "-n1", "HEAD"]).split_whitespace().count() - 1
}

const STEPS: [&str; 9] = [
    "merge-note:write",
    "merge-note:written",
    "index:written",
    "index:install",
    "merge:index-saved",
    "merge:hooked",
    "merge:head",
    "merge:mode",
    "merge:recorded",
];

#[test]
fn a_merge_killed_at_any_step_can_be_brought_to_its_end() {
    let mut reached = std::collections::BTreeMap::new();
    for conflict in [false, true] {
        for linked in [false, true] {
            for hooked in [false, true] {
                for step in STEPS {
                    let name = format!("{step} conflict={conflict} linked={linked} hook={hooked}");
                    let (_sb, pair) =
                        begin(&format!("imk_{}_{conflict}_{linked}_{hooked}", step.replace([':', '-'], "_")), conflict);
                    if hooked {
                        pair.both(|d| {
                            let hooks = folder(d).join("hooks");
                            std::fs::create_dir_all(&hooks).unwrap();
                            crate::common::write_hook(hooks.join("pre-merge-commit"), "#!/bin/sh\nexit 0\n").unwrap();
                        });
                    }
                    let (mut d, mut by_git) = (pair.native.clone(), pair.git.clone());
                    if linked {
                        for side in [&mut d, &mut by_git] {
                            let beside =
                                side.with_file_name(format!("{}-linked", side.file_name().unwrap().to_str().unwrap()));
                            git_ok(side, &["switch", "-q", "--detach"]);
                            git_ok(side, &["worktree", "add", "-q", beside.to_str().unwrap(), "main"]);
                            *side = beside;
                        }
                    }
                    let d = d.as_path();
                    let tip = head_id(d);
                    if !die_at(d, "side", step) {
                        assert!(conflict && step == "merge:hooked", "{name}: not reached");
                        continue;
                    }
                    *reached.entry(step).or_insert(0) += 1;
                    assert_eq!(head_id(d), tip, "{name}");
                    // a lock that the dead merge left is for the person to remove, as Git says
                    let _ = std::fs::remove_file(folder(d).join("index.lock"));

                    let before = (snapshot(d), files(d), std::fs::read(note(d)).ok(), index(d));
                    let found = seen(d);
                    assert_eq!(
                        (snapshot(d), files(d), std::fs::read(note(d)).ok(), index(d)),
                        before,
                        "{name}: a look changed something"
                    );
                    let old_index = STEPS.iter().position(|s| *s == step).unwrap() < 4;
                    let recorded = step == "merge:head" || step == "merge:mode" || step == "merge:recorded";
                    match &found {
                        None => assert!(step == "merge-note:write" || recorded, "{name}: not found"),
                        Some(found) => match &found.state {
                            State::Restorable => assert!(!old_index && !recorded, "{name}: {found}"),
                            State::NothingToRestore { files } => {
                                assert!(old_index && files.contains(&"new.txt".to_string()), "{name}: {found}");
                            }
                            other => panic!("{name}: {other:?}"),
                        },
                    }
                    if old_index {
                        // nothing says that a merge is in progress, and merging again finishes it
                        assert_eq!(state_files(d)[0], None, "{name}");
                        let again = merge(d, "side");
                        assert_eq!(again.is_err(), conflict, "{name}: {again:?}");
                    } else if !recorded {
                        let error = commit(d).expect_err("a merge that nobody saw was committed").to_string();
                        assert!(error.contains("'side'") && error.contains("in progress again"), "{name}: {error}");
                        assert_eq!(head_id(d), tip, "{name}");
                    }
                    if !old_index || conflict {
                        // what Git has at that point
                        let _ = git_dated_try(&by_git, T0 + 100, &["merge", "--no-commit", "side"]);
                        std::fs::write(folder(&by_git).join("MERGE_MODE"), "").unwrap();
                        if conflict {
                            assert_eq!(snapshot(d), snapshot(&by_git), "{name}");
                            for side in [d, &by_git] {
                                write(side, "a.txt", "both\n");
                                git_ok(side, &["add", "a.txt"]);
                            }
                        }
                        // (the first write after `merge:head` completes what is missing)
                        commit(d).unwrap_or_else(|error| panic!("{name}: {error:#}"));
                    }
                    assert_eq!(parents(d), 2, "{name}: the branches are not joined");
                    assert_eq!(read(d, "new.txt"), "side\n", "{name}");
                    assert!(!note(d).exists(), "{name}: the note is left");
                    assert_eq!(git_ok(d, &["status", "--porcelain"]), "", "{name}");
                    assert_eq!(seen(d), None, "{name}");
                    let _ = git_ok(d, &["fsck"]);
                }
            }
        }
    }
    assert_eq!(reached.len(), STEPS.len(), "{reached:?}");
}

#[test]
fn a_restored_merge_has_the_files_git_has() {
    for conflict in [false, true] {
        let (_sb, pair) = begin(&format!("im_files_{conflict}"), conflict);
        assert!(die_at(&pair.native, "side", "merge:index-saved"));
        let found = seen(&pair.native).unwrap();
        native().finish_interrupted_merge(&at(&pair.native), &found).unwrap();
        let _ = git_dated_try(&pair.git, T0 + 100, &["merge", "--no-commit", "side"]);
        let of_git = state_files(&pair.git);
        let ours = state_files(&pair.native);
        assert_eq!((&ours[0], &ours[2]), (&of_git[0], &of_git[2]), "{conflict}");
        assert_eq!(staged(&pair.native), staged(&pair.git), "{conflict}");
        assert!(!note(&pair.native).exists());
        // twice does nothing
        let error = native().finish_interrupted_merge(&at(&pair.native), &found).unwrap_err().to_string();
        assert!(error.contains("changed since it was shown"), "{error}");
    }
}

/// Files as new as the index, which are looked at before the index is replaced or passed over when the merge replaces them,
/// and an edit in another file that no time or size shows: the note names the index as it was and as it is saved.
/// (Not covered: an index that another program replaces between the merge's first look and its lock. It is read again then,
/// before the note is begun.)
#[test]
fn the_note_knows_the_index_whatever_is_compared_for_it() {
    for conflict in [false, true] {
        for edited in [false, true] {
            for step in ["merge-note:written", "index:install", "merge:index-saved"] {
                let case = format!("{step} conflict={conflict} edited={edited}");
                let (_sb, pair) =
                    begin(&format!("imk_racy_{}_{conflict}_{edited}", step.replace([':', '-'], "_")), conflict);
                let d = pair.native.as_path();
                git_ok(d, &["config", "core.trustctime", "false"]);
                write(d, "keep.txt", "keep\n");
                git_ok(d, &["add", "keep.txt"]);
                git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "keep"]);
                let written = std::fs::metadata(d.join("keep.txt")).unwrap().modified().unwrap();
                let set = |path: &Path, time| {
                    std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
                };
                set(&folder(d).join("index"), written - std::time::Duration::from_secs(1));
                if edited {
                    write(d, "keep.txt", "KEEP\n");
                    set(&d.join("keep.txt"), written);
                }
                assert!(die_at(d, "side", step), "{case}");
                let _ = std::fs::remove_file(folder(d).join("index.lock"));
                let found = seen(d).unwrap_or_else(|| panic!("{case}: not found"));
                if step == "merge:index-saved" {
                    assert_eq!(found.state, State::Restorable, "{case}");
                } else {
                    assert!(matches!(found.state, State::NothingToRestore { .. }), "{case}: {found:?}");
                }
                let shown = git_ok(d, &["status", "--porcelain", "--", "keep.txt"]);
                assert_eq!(shown, if edited { " M keep.txt\n" } else { "" }, "{case}");
            }
        }
    }
}

/// A file changed here and deleted there is in conflict, and the merge leaves it as HEAD has it: the index before the merge has
/// it as the merge made it, too. Killed before the index is replaced, nothing was changed since; with something else staged
/// afterwards it was.
#[test]
fn a_conflict_that_keeps_the_file_of_head_is_not_a_changed_index() {
    for staged in [false, true] {
        let (_sb, pair) = begin(&format!("imk_kept_{staged}"), false);
        let d = pair.native.as_path();
        git_ok(d, &["switch", "-q", "other"]);
        git_ok(d, &["rm", "-q", "a.txt"]);
        git_dated_ok(d, T0 + 40, &["commit", "-q", "-m", "gone"]);
        git_ok(d, &["switch", "-q", "main"]);
        assert!(die_at(d, "other", "index:install"), "staged={staged}");
        let _ = std::fs::remove_file(folder(d).join("index.lock"));
        if staged {
            write(d, "later.txt", "later\n");
            git_ok(d, &["add", "later.txt"]);
        }
        let found = seen(d).expect("an interrupted merge").state;
        match staged {
            false => assert!(matches!(found, State::NothingToRestore { .. }), "{found:?}"),
            true => assert_eq!(found, State::IndexChanged),
        }
    }
}

#[test]
fn a_commit_in_a_terminal_that_did_not_join_the_branches_is_named() {
    for conflict in [false, true] {
        let (_sb, pair) = begin(&format!("im_terminal_{conflict}"), conflict);
        let d = &pair.native;
        assert!(die_at(d, "side", if conflict { "merge:index-saved" } else { "merge:hooked" }));
        write(d, "a.txt", "mine\n");
        git_ok(d, &["add", "a.txt"]);
        git_dated_ok(d, T0 + 110, &["commit", "-q", "-m", "by hand"]);
        let alone = head_id(d);
        git_dated_ok(d, T0 + 120, &["commit", "-q", "--allow-empty", "-m", "one more"]);
        let found = seen(d).expect("not reported");
        assert_eq!(found.state, State::CommittedAlone { commit: alone }, "{conflict}");
        assert!(found.to_string().contains("were not joined. Merge 'side' again."), "{found}");

        // other writes go on, and do not take the message away
        write(d, "b.txt", "b\n");
        git_ok(d, &["add", "b.txt"]);
        commit(d).unwrap();
        assert_eq!(seen(d), Some(found.clone()));
        // merging something else would
        let error = merge(d, "other").expect_err("the message was lost").to_string();
        assert!(error.contains("'side'") && error.contains("Nothing was changed"), "{error}");
        assert_eq!(seen(d), Some(found.clone()));
        if conflict {
            native().forget_interrupted_merge(&at(d), &found).unwrap();
        } else {
            merge(d, "side").unwrap();
            assert_eq!(parents(d), 2);
        }
        assert_eq!(seen(d), None);
        assert!(!note(d).exists());
        merge(d, "other").unwrap();
    }
}

#[test]
fn what_was_staged_since_is_the_persons_to_decide() {
    for forget in [false, true] {
        let (_sb, pair) = begin(&format!("im_staged_{forget}"), false);
        let d = &pair.native;
        assert!(die_at(d, "side", "merge:index-saved"));
        write(d, "more.txt", "more\n");
        git_ok(d, &["add", "more.txt"]);
        let found = seen(d).unwrap();
        assert_eq!(found.state, State::IndexChanged);
        let before = (snapshot(d), files(d));
        for _ in 0..2 {
            let error = commit(d).expect_err("the side was lost").to_string();
            assert!(error.contains("were changed since") && error.contains("Nothing was changed"), "{error}");
            assert_eq!((snapshot(d), files(d)), before);
        }
        // a second merge begun meanwhile
        assert!(merge(d, "other").is_err());
        assert_eq!((snapshot(d), files(d)), before);
        // what does not touch the merge goes on
        rename_branch(&native(), &at(d), "other", "another", &Cancel::new()).unwrap();
        delete_branch(&native(), &at(d), "another", true, &Cancel::new()).unwrap();
        assert!(create_branch(&native(), &at(d), "fresh", &Cancel::new()).is_err(), "HEAD was moved");
        let staged = index(d);
        if forget {
            native().forget_interrupted_merge(&at(d), &found).unwrap();
            assert_eq!(state_files(d)[0], None);
        } else {
            native().finish_interrupted_merge(&at(d), &found).unwrap();
        }
        assert_eq!(index(d), staged, "the index was written");
        commit(d).unwrap();
        assert_eq!(parents(d), if forget { 1 } else { 2 });
        assert!(!note(d).exists());
    }
}

#[test]
fn a_merge_taken_back_in_a_terminal_is_not_restored() {
    let (_sb, pair) = begin("im_reset", false);
    let d = &pair.native;
    for other_merge in [false, true] {
        assert!(die_at(d, "side", "merge:index-saved"));
        git_ok(d, &["reset", "-q", "--hard"]);
        if other_merge {
            git_ok(d, &["merge", "-q", "--no-commit", "other"]);
        } else {
            write(d, "b.txt", "b\n");
            git_ok(d, &["add", "b.txt"]);
        }
        let found = seen(d).unwrap();
        assert_eq!(found.state, State::NothingToRestore { files: vec![] }, "{other_merge}: {found}");
        commit(d).unwrap();
        assert_eq!(parents(d), if other_merge { 2 } else { 1 });
        assert!(git_ok(d, &["branch", "--no-merged"]).contains("side"));
        assert!(note(d).exists(), "the person has not seen it");
    }
    native().forget_interrupted_merge(&at(d), &seen(d).unwrap()).unwrap();
    assert!(!note(d).exists());
}

#[test]
fn a_file_of_that_name_that_is_not_ours_is_left_alone() {
    let kinds: &[&str] =
        if cfg!(unix) { &["text", "folder", "link", "broken"] } else { &["text", "folder", "junction"] };
    for kind in kinds {
        let (sb, pair) = begin(&format!("im_foreign_{kind}"), false);
        let d = &pair.native;
        let target = sb.path("target");
        match *kind {
            "text" => std::fs::write(note(d), "somebody's\n").unwrap(),
            "folder" => std::fs::create_dir(note(d)).unwrap(),
            _ => {
                if *kind == "link" {
                    std::fs::write(&target, "sgd-merging 1\n").unwrap();
                }
                #[cfg(unix)]
                std::os::unix::fs::symlink(&target, note(d)).unwrap();
                #[cfg(windows)]
                {
                    std::fs::create_dir(&target).unwrap();
                    let mut made = std::process::Command::new("cmd");
                    let name = PathBuf::from(note(d).to_string_lossy().replace('/', "\\"));
                    made.args(["/C", "mklink", "/J"]).args([&name, &target]);
                    assert!(made.stdout(std::process::Stdio::null()).status().unwrap().success(), "mklink");
                }
            }
        }
        let look = || {
            let meta = std::fs::symlink_metadata(note(d)).unwrap();
            (format!("{:?}", meta.file_type()), std::fs::read(note(d)).ok(), std::fs::read(&target).ok())
        };
        let (before, all) = (look(), snapshot(d));
        assert_eq!(seen(d), None, "{kind}");
        let error = merge(d, "side").expect_err("it was overwritten").to_string();
        assert!(error.contains("sgd-merging") && error.contains("Nothing was changed"), "{kind}: {error}");
        assert_eq!(snapshot(d), all, "{kind}");
        write(d, "b.txt", "b\n");
        git_ok(d, &["add", "b.txt"]);
        commit(d).unwrap();
        assert_eq!(look(), before, "{kind}");
    }
}

#[test]
fn a_note_that_is_cut_off_is_reported_and_never_restored() {
    let (_sb, pair) = begin("im_cut", false);
    let d = &pair.native;
    assert!(die_at(d, "side", "merge:index-saved"));
    let whole = std::fs::read(note(d)).unwrap();
    let tip = head_id(d);
    let zeros = vec![0u8; whole.len()];
    for cut in (0..whole.len()).map(|end| &whole[..end]).chain([zeros.as_slice()]) {
        std::fs::write(note(d), cut).unwrap();
        let found = seen(d).unwrap_or_else(|| panic!("{} bytes: not reported", cut.len()));
        assert_eq!(found.state, State::Unreadable, "{} bytes", cut.len());
    }
    for cut in [&whole[..0], &whole[..whole.len() / 2], &zeros] {
        std::fs::write(note(d), cut).unwrap();
        assert!(merge(d, "side").is_err());
        rename_branch(&native(), &at(d), "other", "another", &Cancel::new()).unwrap();
        rename_branch(&native(), &at(d), "another", "other", &Cancel::new()).unwrap();
        assert_eq!(std::fs::read(note(d)).unwrap(), cut, "it was removed");
        assert_eq!(state_files(d)[0], None, "it was restored");
    }
    assert_eq!(head_id(d), tip);
    native().forget_interrupted_merge(&at(d), &seen(d).unwrap()).unwrap();
    assert!(!note(d).exists());
}

/// Makes the note a file that can't be read, and on Unix one that can again. On Windows it gets the mark that files of OneDrive
/// have too, which was taken for a link (and nobody answers for this one, so that it can't be read: `common::marked`).
fn hide(note: &Path, hidden: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if hidden { 0 } else { 0o644 };
        std::fs::set_permissions(note, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(windows)]
    if hidden {
        crate::common::marked::mark(note, crate::common::marked::NOBODYS);
    }
    assert_eq!(std::fs::read(note).is_err(), hidden, "otherwise this shows nothing");
}

/// A note that is there and can't be read is no reason to go on as if there were none.
#[test]
fn a_note_that_cannot_be_read_stops_what_an_interrupted_merge_stops() {
    let (sb, pair) = begin("im_unread", false);
    let d = &pair.native;
    let linked = sb.path("linked");
    git_ok(d, &["switch", "-q", "--detach"]);
    git_ok(d, &["worktree", "add", "-q", linked.to_str().unwrap(), "main"]);
    assert!(die_at(&linked, "side", "merge:index-saved"));
    let (tip, before) = (head_id(&linked), index(&linked));
    hide(&note(&linked), true);
    let found = seen(&linked).expect("it is shown");
    assert_eq!(found.state, State::Unreadable);
    let commits = commit(&linked).expect_err("it was committed").to_string();
    let merges = merge(&linked, "other").expect_err("it was merged").to_string();
    let forgets = native().forget_interrupted_merge(&at(&linked), &found).expect_err("it was forgotten").to_string();
    for error in [commits, merges, forgets] {
        assert!(error.replace('\\', "/").contains("worktrees/linked/sgd-merging"), "the file is named: {error}");
        assert!(error.contains("Make that file readable"), "the way out: {error}");
        assert!(error.contains("Nothing was changed"), "{error}");
    }
    assert_eq!((head_id(&linked), index(&linked)), (tip, before));
    assert!(note(&linked).symlink_metadata().is_ok() && linked.join("new.txt").exists());
    if cfg!(unix) {
        hide(&note(&linked), false);
        let error = commit(&linked).expect_err("it was committed").to_string();
        assert!(error.contains("It is in progress again"), "{error}");
        commit(&linked).unwrap();
        assert_eq!(parents(&linked), 2);
    }
}

/// A virus scanner has the note for a moment: it is waited for. One that stays held is named, with nothing changed.
#[cfg(windows)]
#[test]
fn a_note_that_another_program_holds_is_waited_for() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_sb, pair) = begin("im_held", false);
    let d = &pair.native;
    assert!(die_at(d, "side", "merge:index-saved"));
    let before = (snapshot(d), files(d));
    let hold = || std::fs::OpenOptions::new().read(true).share_mode(0).open(note(d)).unwrap();
    let held = hold();
    let error = commit(d).expect_err("it was committed").to_string();
    drop(held);
    assert!(error.contains("sgd-merging") && error.contains("Make that file readable"), "{error}");
    assert_eq!((snapshot(d), files(d)), before);
    // (the wait of the write before does not count)
    let held = hold();
    let freed = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        drop(held);
    });
    let error = commit(d).expect_err("it was committed").to_string();
    freed.join().unwrap();
    assert!(error.contains("It is in progress again"), "{error}");
}

/// The note `d` has, as another process or another computer would have written it.
fn rewrite(d: &Path, key: &str, value: &str) {
    let text = std::fs::read_to_string(note(d)).unwrap();
    let changed: Vec<String> = text
        .split('\n')
        .map(|line| if line.starts_with(&format!("{key} ")) { format!("{key} {value}") } else { line.to_string() })
        .collect();
    assert_ne!(changed.join("\n"), text, "{key}");
    std::fs::write(note(d), changed.join("\n")).unwrap();
}

#[test]
fn a_merge_on_another_computer_is_left_alone_until_the_person_says_so() {
    for forget in [false, true] {
        let (_sb, pair) = begin(&format!("im_elsewhere_{forget}"), false);
        let d = &pair.native;
        assert!(die_at(d, "side", "merge:index-saved"));
        rewrite(d, "host", "the-old-name");
        let found = seen(d).unwrap();
        assert_eq!((&found.state, found.elsewhere.as_deref()), (&State::Restorable, Some("the-old-name")));
        assert!(found.to_string().contains("'the-old-name'"), "{found}");
        // (the name changed after the question was opened: it is asked again)
        let mut earlier = found.clone();
        earlier.elsewhere = None;
        let error = native().finish_interrupted_merge(&at(d), &earlier).unwrap_err();
        assert!(sgd_core::interrupted_merge_changed(&error), "{error:#}");
        assert!(error.to_string().contains("has changed since it was shown"), "{error}");
        assert_eq!(state_files(d)[0], None);
        let before = (snapshot(d), files(d));
        let error = commit(d).expect_err("the side was lost").to_string();
        assert!(error.contains("'the-old-name'"), "{error}");
        assert_eq!((snapshot(d), files(d)), before);
        if forget {
            native().forget_interrupted_merge(&at(d), &found).unwrap();
        } else {
            native().finish_interrupted_merge(&at(d), &found).unwrap();
        }
        commit(d).unwrap();
        assert_eq!(parents(d), if forget { 1 } else { 2 });
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_merge_that_runs_in_another_process_is_not_interrupted() {
    let (_sb, pair) = begin("im_running", false);
    let d = &pair.native;
    assert!(die_at(d, "side", "merge:index-saved"));
    let mut other = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    rewrite(d, "pid", &other.id().to_string());
    rewrite(d, "start", &sgd_core::native_write::lock_owner::process_start(other.id()).unwrap().to_string());
    let before = (snapshot(d), files(d));
    assert_eq!(seen(d), None);
    let error = commit(d).expect_err("it committed another program's merge");
    assert!(sgd_core::native_write::lock_held(&error).is_some(), "{error:#}");
    assert_eq!((snapshot(d), files(d)), before);
    other.kill().unwrap();
    other.wait().unwrap();
    assert_eq!(seen(d).unwrap().state, State::Restorable);
}

/// `MERGE_HEAD` could not be written: the note stays, and the person is told how to go on.
#[test]
fn a_merge_that_could_not_be_recorded_can_be_continued() {
    let (_sb, pair) = begin("im_unrecorded", true);
    let d = &pair.native;
    let merged = crate::held_locks::held_after_the_files(d, "MERGE_HEAD.lock", || merge(d, "side"));
    let error = merged.unwrap_err().to_string();
    assert!(error.contains("continue the interrupted merge"), "{error}");
    let found = seen(d).expect("the merge is forgotten");
    assert_eq!(found.state, State::Restorable);
    std::fs::remove_file(folder(d).join("MERGE_HEAD.lock")).unwrap();
    native().finish_interrupted_merge(&at(d), &found).unwrap();
    write(d, "a.txt", "both\n");
    git_ok(d, &["add", "a.txt"]);
    commit(d).unwrap();
    assert_eq!(parents(d), 2);
}

#[test]
fn removing_a_worktree_names_a_note_that_cannot_be_read() {
    let (sb, pair) = begin("im_remove_unread", false);
    let d = &pair.native;
    git_ok(d, &["switch", "-q", "--detach"]);
    let linked = sb.path("linked");
    git_ok(d, &["worktree", "add", "-q", linked.to_str().unwrap(), "main"]);
    assert!(die_at(&linked, "side", "merge:index-saved"));
    // (nothing else speaks against the removal)
    git_dated_ok(&linked, T0 + 110, &["commit", "-q", "-m", "by hand"]);
    hide(&note(&linked), true);
    let worktree = native().worktrees(&at(d)).unwrap().into_iter().nth(1).unwrap();
    let error = native().remove_worktree(&at(d), &worktree).expect_err("it was lost").to_string();
    assert!(error.contains("interrupted merge") && error.contains("cannot be read"), "{error}");
    assert!(linked.join("new.txt").exists());
}

#[test]
fn removing_a_worktree_names_its_interrupted_merge() {
    let (sb, pair) = begin("im_remove", false);
    let d = &pair.native;
    git_ok(d, &["switch", "-q", "--detach"]);
    let linked = sb.path("linked");
    git_ok(d, &["worktree", "add", "-q", linked.to_str().unwrap(), "main"]);
    assert!(die_at(&linked, "side", "merge:index-saved"));
    git_dated_ok(&linked, T0 + 110, &["commit", "-q", "-m", "by hand"]);
    let git: Git = native();
    let worktree = git.worktrees(&at(d)).unwrap().into_iter().nth(1).unwrap();
    let error = git.remove_worktree(&at(d), &worktree).expect_err("it was lost").to_string();
    assert!(error.contains("'side'") && error.contains("not joined"), "{error}");
    assert!(linked.join("new.txt").exists());
    // moving it takes nothing away
    let moved = sb.path("moved");
    git.move_worktree(&at(d), &worktree, &moved).unwrap();
    let found = seen(&moved).expect("the note is gone");
    assert!(matches!(found.state, State::CommittedAlone { .. }));
    git.forget_interrupted_merge(&at(&moved), &found).unwrap();
    let worktree = git.worktrees(&at(d)).unwrap().into_iter().nth(1).unwrap();
    git.remove_worktree(&at(d), &worktree).unwrap();
}

/// The power went while the merge was being committed: the note reached the disk, and what the other files hold did not.
#[test]
fn state_files_that_did_not_reach_the_disk_are_made_again() {
    for (step, name, lost) in [
        ("merge:head", "MERGE_HEAD", &b""[..]),
        ("merge:head", "MERGE_HEAD", &[0; 41]),
        ("merge:recorded", "MERGE_HEAD", &[0; 41]),
        ("merge:recorded", "MERGE_MSG", &b""[..]),
        ("merge:recorded", "MERGE_MSG", &[0; 20]),
    ] {
        let case = format!("{step} {name} {}", lost.len());
        let (_sb, pair) = begin(&format!("im_power_{}", case.replace([' ', ':'], "_")), false);
        let d = &pair.native;
        assert!(die_at(d, "side", step), "{case}");
        std::fs::write(folder(d).join(name), lost).unwrap();
        if name == "MERGE_HEAD" {
            assert_eq!(seen(d).expect(&case).state, State::Restorable, "{case}");
            commit(d).expect_err("a merge that nobody saw was committed");
        }
        commit(d).unwrap_or_else(|error| panic!("{case}: {error:#}"));
        assert_eq!(parents(d), 2, "{case}");
        assert!(!note(d).exists(), "{case}");
    }
}
