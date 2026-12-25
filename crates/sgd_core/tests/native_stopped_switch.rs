//! A switch of branches that stopped halfway, and a stash that did: what the next command makes of what they left. (Git keeps
//! no record of either; what it says of the files is asked with its own commands.)

mod common;

use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git, RepositoryLocation, StashEntry};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct Case {
    _sandbox: common::Sandbox,
    folder: PathBuf,
}

const MINE: [(&str, &str); 4] = [
    ("mine.txt", "my text\n"),
    ("part.txt", "on the disk\n"),
    ("new.txt", "staged new\n"),
    ("dir/loose.txt", "loose\n"),
];

impl Case {
    /// On `main`; `side` changes `a.txt` and `deep/b.txt`, adds `added.txt` and removes `gone.txt`.
    fn new(name: &str) -> Case {
        let sandbox = common::Sandbox::new(name);
        let folder = sandbox.path(&["r"]);
        std::fs::create_dir_all(&folder).unwrap();
        let case = Case { _sandbox: sandbox, folder };
        case.git(&["init", "-q", "-b", "main"]);
        for (key, value) in [("user.name", "A"), ("user.email", "a@example.invalid"), ("core.autocrlf", "false")] {
            case.git(&["config", key, value]);
        }
        for path in ["a.txt", "deep/b.txt", "gone.txt", "mine.txt", "part.txt"] {
            case.write(path, &format!("{path} of main\n"));
        }
        case.commit("main");
        case.git(&["switch", "-q", "-c", "side"]);
        for path in ["a.txt", "deep/b.txt", "added.txt"] {
            case.write(path, &format!("{path} of side\n"));
        }
        std::fs::remove_file(case.folder.join("gone.txt")).unwrap();
        case.commit("side");
        case.git(&["switch", "-q", "main"]);
        case
    }

    fn git(&self, args: &[&str]) -> String {
        let done = common::command().current_dir(&self.folder).args(args).output().unwrap();
        assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).into_owned()
    }

    fn write(&self, path: &str, text: &str) {
        let full = self.folder.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.folder.join(path)).unwrap_or_else(|error| format!("({})", error.kind()))
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// Work of the person's: changed, partly staged, a staged new file, an untracked one.
    fn work(&self) {
        self.write("part.txt", "staged\n");
        self.git(&["add", "part.txt"]);
        for (path, text) in MINE {
            self.write(path, text);
        }
        self.git(&["add", "new.txt"]);
    }

    fn engine(&self) -> Git {
        Git::native(Vec::<(String, String)>::new())
    }

    fn at(&self) -> RepositoryLocation {
        self.engine().open(&self.folder).unwrap()
    }

    fn switch(&self, name: &str) -> anyhow::Result<Vec<String>> {
        self.engine().switch_noticing(&self.at(), name, None, &Cancel::new())
    }

    fn stash(&self) -> anyhow::Result<bool> {
        self.engine().stash(&self.at(), Some("again"), true, &Cancel::new()).map(|made| made.created)
    }

    fn stopped(&self) -> Option<sgd_core::StoppedSwitch> {
        self.engine().stopped_switch(&self.at(), &Cancel::new()).unwrap()
    }

    fn stop_switch(&self, step: &'static str) -> String {
        failing(step, || self.switch("side")).expect_err(step).to_string()
    }

    fn status(&self) -> String {
        self.git(&["--no-optional-locks", "status", "--porcelain", "-uall"])
    }

    /// Everything a refused command must leave: the files, the index, HEAD and the stash.
    fn all(&self) -> (BTreeMap<String, Vec<u8>>, String, String, String) {
        fn walk(top: &Path, folder: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path == top.join(".git") {
                    continue;
                }
                if path.is_dir() {
                    walk(top, &path, found);
                } else {
                    let name = path.strip_prefix(top).unwrap().to_string_lossy().replace('\\', "/");
                    found.insert(name, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut files = BTreeMap::new();
        walk(&self.folder, &self.folder, &mut files);
        (files, self.git(&["ls-files", "-s"]), self.git(&["symbolic-ref", "HEAD"]), self.git(&["stash", "list"]))
    }

    fn record(&self) -> PathBuf {
        self.folder.join(".git").join("sgd-written")
    }

    fn change_record(&self, keep: impl Fn(&str) -> bool) {
        let text = std::fs::read_to_string(self.record()).unwrap();
        let kept: String = text.lines().filter(|line| keep(line)).map(|line| format!("{line}\n")).collect();
        assert_ne!(kept, text, "nothing was taken out of the record");
        std::fs::write(self.record(), kept).unwrap();
    }

    fn newest(&self) -> StashEntry {
        self.engine().stashes(&self.at()).unwrap().remove(0)
    }
}

fn failing<T>(step: &'static str, work: impl FnOnce() -> T) -> T {
    set_failpoint(Some(Box::new(move |name| (name == step).then_some(false))));
    let answer = work();
    set_failpoint(None);
    answer
}

const SWITCH_STEPS: [&str; 5] = ["worktree:writes", "worktree:index", "index:written", "index:install", "switch:head"];

/// The files of `side` in the folder are nobody's changes: no stash takes them, and none is applied on them.
#[test]
fn a_stash_is_refused_until_a_switch_that_stopped_is_finished() {
    for step in SWITCH_STEPS {
        for work in [false, true] {
            let case = Case::new("stopped_switch");
            case.write("mine.txt", "in the stash\n");
            case.git(&["stash", "push", "-q", "-m", "before"]);
            if work {
                case.work();
            }
            let said = case.stop_switch(step);
            assert!(said.contains("stopped halfway"), "{step}: {said}");
            assert_eq!(case.git(&["branch", "--show-current"]), "main\n", "{step}");
            let before = case.all();
            for (what, answer) in [
                ("with the new files", case.stash().map(drop)),
                ("without", case.engine().stash(&case.at(), None, false, &Cancel::new()).map(drop)),
                ("apply", case.engine().apply_stash(&case.at(), &case.newest(), false, &Cancel::new()).map(drop)),
                ("pop", case.engine().apply_stash(&case.at(), &case.newest(), true, &Cancel::new()).map(drop)),
            ] {
                let said = answer.expect_err(what).to_string();
                assert!(said.contains("The switch to 'side' stopped halfway"), "{step}, {what}: {said}");
                assert!(case.all() == before, "{step}, {what}: something was changed");
            }
            assert_eq!(case.stopped().expect(step).target.as_deref(), Some("side"));

            case.switch("side").unwrap_or_else(|error| panic!("{step}: {error:#}"));
            assert_eq!(case.stopped(), None, "{step}");
            assert!(!case.record().exists(), "{step}");
            let mine = if work { " M mine.txt\nA  new.txt\nMM part.txt\n?? dir/loose.txt\n" } else { "" };
            assert_eq!(case.status(), mine, "{step}: the switch is not finished as Git finishes one");
            assert_eq!(case.stash().unwrap(), work, "{step}");
        }
    }
}

/// What the person writes into a file of `side` before the switch is finished is theirs, and shows as their change after it.
#[test]
fn an_edit_of_a_file_that_was_written_is_kept_when_the_switch_is_finished() {
    for step in &SWITCH_STEPS[1..] {
        let case = Case::new("stopped_edited");
        case.stop_switch(step);
        case.write("a.txt", "a.txt of side\nand a line of mine\n");
        case.write("added.txt", "all mine\n");
        assert!(case.stash().unwrap_err().to_string().contains("'side' stopped halfway"), "{step}");
        // (a second stop on the way loses nothing either)
        if *step == "worktree:index" {
            case.stop_switch(step);
        }
        let notices = case.switch("side").unwrap_or_else(|error| panic!("{step}: {error:#}"));
        if *step != "switch:head" {
            assert_eq!(
                notices.iter().filter(|notice| notice.contains("stays as you have it")).count(),
                2,
                "{notices:?}"
            );
        }
        assert_eq!(case.read("a.txt"), "a.txt of side\nand a line of mine\n", "{step}");
        assert_eq!(case.read("added.txt"), "all mine\n", "{step}");
        assert_eq!(case.read("deep/b.txt"), "deep/b.txt of side\n", "{step}");
        assert_eq!(case.git(&["branch", "--show-current"]), "side\n");
        assert_eq!(case.status(), " M a.txt\n M added.txt\n", "{step}");
    }
}

/// Only the files edited are left of `side`: they still count.
#[test]
fn an_edited_file_alone_still_keeps_a_stash_away() {
    let case = Case::new("stopped_only_edited");
    case.stop_switch("worktree:index");
    case.git(&["checkout", "-q", "--", "deep/b.txt", "gone.txt"]);
    std::fs::remove_file(case.folder.join("added.txt")).unwrap();
    case.write("a.txt", "a.txt of side\nmine\n");
    assert_eq!(case.stopped().unwrap().files, ["a.txt"]);
    let before = case.all();
    case.stash().unwrap_err();
    assert!(case.all() == before);
}

/// After a kill nobody knows whether `a.txt` was written before it was edited: the edit stays, and the text says what to do.
#[test]
fn an_edit_after_a_kill_is_refused_with_what_to_do_and_kept() {
    let case = Case::new("stopped_killed");
    case.stop_switch("worktree:index");
    case.change_record(|line| !line.starts_with("wrote "));
    case.write("a.txt", "mine\n");
    let before = case.all();
    let said = case.switch("side").unwrap_err().to_string();
    assert!(said.contains("stopped halfway") && said.contains("Keep a copy") && said.contains("a.txt"), "{said}");
    assert!(case.all() == before);
    case.git(&["checkout", "-q", "--", "a.txt"]);
    case.switch("side").unwrap();
    assert_eq!(case.status(), "");
}

/// A record without a name, as versions before this one left it.
#[test]
fn a_record_that_names_no_branch_is_told_without_a_guess() {
    let case = Case::new("stopped_old_record");
    case.stop_switch("worktree:index");
    case.change_record(|line| !["to ", "gone ", "wrote "].iter().any(|word| line.starts_with(word)));
    assert_eq!(case.stopped().unwrap().target, None);
    let said = case.stash().unwrap_err().to_string();
    assert!(said.contains("does not say which one") && !said.contains("side'"), "{said}");
    case.switch("side").unwrap();
    assert_eq!(case.status(), "");
    assert_eq!(case.stopped(), None);
}

/// The person discarded the files instead: the record alone stops nothing.
#[test]
fn a_record_whose_files_are_gone_stops_nothing() {
    let case = Case::new("stopped_discarded");
    case.stop_switch("worktree:index");
    case.git(&["reset", "-q", "--hard"]);
    case.git(&["clean", "-qfd"]);
    assert!(case.record().exists(), "the premise");
    assert_eq!(case.stopped(), None);
    // The look took the record away: a later edit of a.txt is an edit of main's file, and refuses the switch as Git does.
    assert!(!case.record().exists());
    case.write("a.txt", "mine\n");
    assert!(case.switch("side").unwrap_err().to_string().contains("would be overwritten by checkout"));
    case.git(&["checkout", "-q", "--", "a.txt"]);
    case.work();
    assert!(case.stash().unwrap());
    assert_eq!(case.status(), "");
}

/// Finished, gone back or committed with Git itself: nothing is refused and nothing is shown.
#[test]
fn a_record_that_git_has_made_out_of_date_stops_nothing() {
    for (what, commands) in [
        ("finished", &[&["checkout", "-q", "-f", "side"][..], &["clean", "-qfd"]][..]),
        ("gone back", &[&["checkout", "-q", "-f", "main"], &["clean", "-qfd"]]),
        ("committed", &[&["add", "-A"], &["commit", "-q", "-m", "all of it"]]),
        (
            "gone back, and the branch is deleted",
            &[&["reset", "-q", "--hard"], &["clean", "-qfd"], &["branch", "-qD", "side"]],
        ),
    ] {
        for step in SWITCH_STEPS {
            let case = Case::new("stopped_by_git");
            case.stop_switch(step);
            for command in commands {
                case.git(command);
            }
            assert_eq!(case.stopped(), None, "{what}, {step}");
            case.write("mine.txt", "mine\n");
            assert!(case.stash().unwrap(), "{what}, {step}");
            assert_eq!(case.status(), "", "{what}, {step}");
        }
    }
}

const BACK_STEPS: [&str; 4] = ["worktree:writes", "worktree:index", "index:written", "index:install"];

impl Case {
    fn back(&self) -> anyhow::Result<Vec<String>> {
        self.engine().leave_stopped_switch(&self.at(), &Cancel::new())
    }

    /// As before the switch; `None` where nobody has stopped anywhere.
    fn is_back(&self, before: &(BTreeMap<String, Vec<u8>>, String, String, String), what: &str) {
        assert!(self.all() == *before, "{what}: not as before the switch\n{}", self.status());
        assert_eq!(self.stopped(), None, "{what}");
        assert!(!self.record().exists(), "{what}");
    }
}

/// Every file, the index with what the person has staged, and HEAD are as before the switch.
#[test]
fn the_way_back_leaves_everything_as_before_the_switch() {
    for step in SWITCH_STEPS {
        for work in [false, true] {
            let case = Case::new("stopped_back");
            if work {
                case.work();
            }
            let before = case.all();
            let said = case.stop_switch(step);
            assert!(case.stopped().unwrap().to_string().contains("go back to 'main'"), "{said}");
            assert_eq!(case.back().unwrap_or_else(|error| panic!("{step}: {error:#}")), Vec::<String>::new());
            case.is_back(&before, step);
            assert_eq!(case.stash().unwrap(), work, "{step}");
        }
    }
}

/// The way back that stops itself is tried again, or the switch is finished after all.
#[test]
fn a_way_back_that_stops_is_gone_again_or_the_switch_finished() {
    for step in SWITCH_STEPS {
        for second in BACK_STEPS {
            for finish in [false, true] {
                let case = Case::new("stopped_back_twice");
                case.work();
                let (before, what) = (case.all(), format!("{step}, {second}"));
                case.stop_switch(step);
                let halfway = case.all().0;
                let said = failing(second, || case.back()).expect_err(&what).to_string();
                if said.contains("no file was changed") || said.contains("nothing was changed") {
                    assert!(case.all().0 == halfway, "{what}: {said}");
                } else {
                    assert!(said.contains("go back again, or finish the switch"), "{what}: {said}");
                }
                if finish {
                    case.switch("side").unwrap_or_else(|error| panic!("{what}: {error:#}"));
                    assert_eq!(case.status(), " M mine.txt\nA  new.txt\nMM part.txt\n?? dir/loose.txt\n", "{what}");
                    assert_eq!(case.git(&["branch", "--show-current"]), "side\n");
                } else {
                    // (all files can be back already when it stopped: then nothing has to be done, and it says so)
                    if case.stopped().is_some() {
                        case.back().unwrap_or_else(|error| panic!("{what}: {error:#}"));
                    }
                    assert_eq!(case.all().0, before.0, "{what}");
                }
            }
        }
    }
}

/// What the person changed since the switch stopped stays and is named; then a stash and a commit work again.
#[test]
fn the_way_back_keeps_and_names_what_was_changed_since() {
    for (step, killed) in [("worktree:index", false), ("worktree:index", true), ("switch:head", false)] {
        let case = Case::new("stopped_back_edited");
        case.stop_switch(step);
        if killed {
            case.change_record(|line| !line.starts_with("wrote "));
        }
        case.write("a.txt", "mine\n");
        case.write("gone.txt", "a new one of mine\n");
        let left = case.back().unwrap();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left[0].starts_with("a.txt was changed") && left[1].starts_with("gone.txt was changed"), "{left:?}");
        assert_eq!((case.read("a.txt"), case.read("gone.txt")), ("mine\n".into(), "a new one of mine\n".into()));
        assert_eq!(case.status(), " M a.txt\n M gone.txt\n", "{step}");
        assert_eq!(case.stopped(), None);
        assert!(!case.record().exists());
        assert!(case.stash().unwrap());
        case.git(&["stash", "pop", "-q"]);
        case.commit("mine");
    }
}

/// The branch is deleted, or its text can no longer be read: the switch cannot be finished, and there is the way back.
#[test]
fn the_way_back_needs_neither_the_branch_nor_its_other_files() {
    for (step, delete) in [("worktree:index", true), ("switch:head", true), ("worktree:index", false)] {
        let case = Case::new("stopped_back_missing");
        let commit = case.git(&["rev-parse", "side"]).trim().to_string();
        let before = case.all();
        case.stop_switch(step);
        if delete {
            case.git(&["branch", "-qD", "side"]);
        }
        std::fs::remove_file(case.folder.join(".git/objects").join(&commit[..2]).join(&commit[2..])).unwrap();
        case.switch("side").unwrap_err();
        assert!(case.stash().unwrap_err().to_string().contains("go back to 'main'"), "{step}");
        assert_eq!(case.back().unwrap(), Vec::<String>::new(), "{step}");
        case.is_back(&before, step);
    }
}

/// A folder of `side` where main has a file, and the other way round.
#[test]
fn the_way_back_turns_folders_and_files_back() {
    for step in SWITCH_STEPS {
        let case = Case::new("stopped_back_folders");
        case.write("turns", "a file\n");
        case.write("other/x.txt", "in a folder\n");
        case.commit("both kinds");
        case.git(&["switch", "-q", "side"]);
        case.git(&["merge", "-q", "-s", "ours", "main"]);
        case.write("turns/y.txt", "now a folder\n");
        case.write("other", "now a file\n");
        case.commit("the other way round");
        case.git(&["switch", "-q", "main"]);
        let before = case.all();
        case.stop_switch(step);
        // a file of the person's in the folder that has to go: named, and nothing is changed
        if case.folder.join("turns").is_dir() {
            case.write("turns/mine.txt", "mine\n");
            let halfway = case.all();
            let said = case.back().unwrap_err().to_string();
            assert!(said.contains("turns"), "{step}: {said}");
            assert!(case.all() == halfway, "{step}: {said}");
            std::fs::remove_file(case.folder.join("turns/mine.txt")).unwrap();
        }
        assert_eq!(case.back().unwrap_or_else(|error| panic!("{step}: {error:#}")), Vec::<String>::new());
        case.is_back(&before, step);
    }
}

/// A file that cannot be put back is named, and nothing is given up: the same again when the reason is gone.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_put_back_can_be_tried_again() {
    use std::os::unix::fs::PermissionsExt as _;
    let case = Case::new("stopped_back_stuck");
    let before = case.all();
    case.stop_switch("worktree:index");
    let (deep, allow) = (case.folder.join("deep"), |mode| std::fs::Permissions::from_mode(mode));
    std::fs::set_permissions(&deep, allow(0o555)).unwrap();
    let answer = case.back();
    std::fs::set_permissions(&deep, allow(0o755)).unwrap();
    let said = answer.unwrap_err().to_string();
    assert!(said.contains("deep/b.txt") && said.contains("go back again"), "{said}");
    assert_eq!(case.stopped().unwrap().files, ["deep/b.txt"]);
    assert_eq!(case.back().unwrap(), Vec::<String>::new());
    case.is_back(&before, "after the second try");
}

/// Nothing an ignored file held can be missing after the way back: the switch does not begin when one is in its way.
#[test]
fn a_switch_never_writes_over_an_ignored_file() {
    let case = Case::new("stopped_ignored");
    std::fs::write(case.folder.join(".git/info/exclude"), "added.txt\n").unwrap();
    case.write("added.txt", "ignored, and mine\n");
    let before = case.all();
    case.switch("side").unwrap_err();
    assert!(case.all() == before);
    assert_eq!(case.stopped(), None);
    assert!(case.back().unwrap_err().to_string().contains("nothing was changed"));
}

const STASH_STEPS: [&str; 5] =
    ["worktree:writes", "worktree:create:part.txt", "worktree:index", "index:written", "index:install"];

/// The stash is complete when the folder could not be cleared after it: a second one is refused and the first one named, and
/// everything is there once after the rest was discarded and the stash applied.
#[test]
fn stashing_again_after_a_stop_is_refused_and_names_the_complete_stash() {
    for step in STASH_STEPS {
        let case = Case::new("stopped_stash");
        case.work();
        let (first, status) = (case.all(), case.status());
        let engine = case.engine();
        let made = failing(step, || engine.stash(&case.at(), Some("all of it"), true, &Cancel::new()));
        let said = made.expect_err(step).to_string();
        assert!(
            said.contains("“On main: all of it”") && said.contains("nothing has to be stashed again"),
            "{step}: {said}"
        );
        assert_ne!(case.status(), "", "{step}: the premise");
        let before = case.all();
        assert_eq!(before.3.lines().count(), 1, "{step}");

        let said = case.stash().expect_err(step).to_string();
        assert!(said.contains("“On main: all of it” (the newest one) already holds everything"), "{step}: {said}");
        assert!(case.all() == before, "{step}: something was changed");
        // (at once, on what is left: whatever the answer, nothing of the person's is gone)
        if case.engine().apply_stash(&case.at(), &case.newest(), true, &Cancel::new()).is_err() {
            assert!(case.all() == before, "{step}: a refused pop changed something");
            case.git(&["reset", "-q", "--hard"]);
            case.git(&["clean", "-qfd"]);
            case.engine().apply_stash(&case.at(), &case.newest(), true, &Cancel::new()).unwrap();
        }
        assert_eq!(case.all().0, first.0, "{step}: the files");
        assert_eq!(case.git(&["stash", "list"]), "", "{step}");
        assert_eq!((case.status(), case.all().1), (status, first.1), "{step}: what was staged");
    }
}

/// Something new since then is worth a stash of its own.
#[test]
fn a_new_change_after_a_stop_is_stashed() {
    for step in STASH_STEPS {
        for (path, text) in [("mine.txt", "newer\n"), ("other.txt", "new\n")] {
            let case = Case::new("stopped_stash_more");
            case.work();
            failing(step, || case.stash()).expect_err(step);
            case.write(path, text);
            assert!(case.stash().unwrap_or_else(|error| panic!("{step}, {path}: {error:#}")), "{step}, {path}");
            assert_eq!(case.git(&["stash", "list"]).lines().count(), 2, "{step}, {path}");
        }
    }
}
