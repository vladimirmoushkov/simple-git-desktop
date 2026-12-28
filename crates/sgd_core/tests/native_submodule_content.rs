//! The built-in status reports `submodule_content` as the command route does (this binary: a private global
//! configuration without a submodule rule; `native_submodule_content_global.rs`: one with `diff.ignoreSubmodules`).

mod common;
mod submodule_fixture;

use common::{Sandbox, run, run_input};
use sgd_core::{Cancel, WatchJournal};
use std::path::Path;
use submodule_fixture::{changes_of, dirty, engines, open, superproject};

/// `submodule_content` of the built-in status is the command route's, for the same checkout and configuration: false
/// (the content is read apart, a submodule is listed when its recorded commit moved) unless a configuration sets a
/// submodule ignore rule, then true. Without a rule the rows are the command route's too.
#[test]
fn the_built_in_status_reports_submodule_content_as_the_command_route_does() {
    let cases: [(&str, &[&str], &str); 3] = [
        ("no rule", &[], ""),
        ("a local submodule.<name>.ignore", &["config", "submodule.libs/lib-a.ignore", "dirty"], ""),
        ("an ignore line in .gitmodules", &[], "\tignore = dirty\n"),
    ];
    let mut failures = Vec::new();
    for (label, local, gitmodules_extra) in cases {
        let name = label.replace(|c: char| !c.is_alphanumeric(), "_");
        let sandbox = Sandbox::new(&format!("native_submodule_content_{name}"));
        let sup = superproject(&sandbox);
        if !local.is_empty() {
            run(&sup, local);
        }
        if !gitmodules_extra.is_empty() {
            let mut text = std::fs::read_to_string(sup.join(".gitmodules")).unwrap();
            // a rule of the first submodule: its section with the added line
            text = text.replacen("path = libs/lib-a\n", &format!("path = libs/lib-a\n{gitmodules_extra}"), 1);
            sandbox.write(&sup, ".gitmodules", &text);
        }
        dirty(&sandbox, &sup);
        let (gits, native) = engines(&sandbox, "");
        let expected = gits.status(&sup);
        let actual = native.status(&open(&native, &sup)).unwrap();
        if actual.submodule_content != expected.submodule_content {
            failures.push(format!(
                "{label}: submodule_content is {}, Git says {}",
                actual.submodule_content, expected.submodule_content
            ));
        }
        if label == "no rule" && changes_of(&actual) != changes_of(&expected) {
            failures.push(format!(
                "{label}: rows differ\n  native  {:?}\n  Git     {:?}",
                changes_of(&actual),
                changes_of(&expected)
            ));
        }
        if !native.cli_attempts().is_empty() {
            failures.push(format!("{label}: a Git program was asked for: {:?}", native.cli_attempts()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The list of submodules says how many files changed inside each: 2 for a submodule with an edited file and an
/// untracked one, from the built-in engine alone (the status leaves the content out, so the count is read apart).
#[test]
fn a_submodule_with_an_edited_and_an_untracked_file_counts_two_inside() {
    let sandbox = Sandbox::new("native_submodule_count_two");
    let sup = superproject(&sandbox);
    sandbox.write(&sup, "libs/lib-a/src/one.txt", "edited inside\n");
    sandbox.write(&sup, "libs/lib-a/new.txt", "new inside\n");
    let (_, native) = engines(&sandbox, "");
    let location = open(&native, &sup);
    let status = native.status(&location).unwrap();
    assert!(!status.submodule_content, "the content is left out, as on the command route");
    assert!(
        status.changes.iter().all(|change| change.path != "libs/lib-a"),
        "a submodule whose commit did not move is not listed: {:?}",
        status.changes
    );
    let submodules = native.list_submodule_checkouts(&location).unwrap();
    let lib_a = submodules.iter().find(|submodule| submodule.path == "libs/lib-a").unwrap();
    assert_eq!(native.count_changes_inside(lib_a, 100, &Cancel::new()).unwrap(), 2);
    assert!(native.cli_attempts().is_empty(), "{:?}", native.cli_attempts());
}

/// Where Git looks for what is there outside a sparse checkout, and the two settings with which it does not.
const LOOKS: [(&str, &str); 3] =
    [("", ""), ("expected outside", "sparse.expectFilesOutsideOfPatterns=true"), ("off", "core.sparseCheckout=false")];

/// Leaves `path` out of the checkout at `directory` as an update from elsewhere does: the index says so, and what is on the
/// disk stays.
fn leave_out(sandbox: &Sandbox, directory: &Path, path: &str, setting: &str) {
    run(directory, &["config", "core.sparseCheckout", "true"]);
    run(directory, &["config", "core.sparseCheckoutCone", "false"]);
    if let Some((name, value)) = setting.split_once('=') {
        run(directory, &["config", name, value]);
    }
    sandbox.write(directory, ".git/info/sparse-checkout", &format!("/*\n!/{path}/\n"));
    run(directory, &["update-index", "--skip-worktree", path]);
}

/// A submodule outside the sparse checkout that is checked out all the same has the rows `git status` gives it, is in the list
/// as in `git submodule status`, and its edits are counted. (Git itself takes the mark off the entry when it writes
/// the index, so such an entry comes from our own writes or from a Git that has only read.)
#[test]
fn a_submodule_outside_that_is_checked_out_is_listed_with_its_edits() {
    type Act = fn(&Sandbox, &Path);
    const PATH: &str = "libs/lib-a";
    #[cfg_attr(not(unix), allow(unused_mut))] // (more cases follow on Unix)
    let mut cases: Vec<(&str, usize, Act)> = vec![
        ("clean", 0, |_, _| {}),
        ("edited inside", 1, |sandbox, sup| _ = sandbox.write(sup, "libs/lib-a/src/one.txt", "edited inside\n")),
        ("untracked inside", 1, |sandbox, sup| _ = sandbox.write(sup, "libs/lib-a/new.txt", "new\n")),
        ("moved", 0, |sandbox, sup| {
            sandbox.write(sup, "libs/lib-a/more.txt", "more\n");
            sandbox.commit(&sup.join(PATH), "Move it");
        }),
        ("moved, its branch packed", 0, |sandbox, sup| {
            sandbox.write(sup, "libs/lib-a/more.txt", "more\n");
            sandbox.commit(&sup.join(PATH), "Move it");
            run(&sup.join(PATH), &["pack-refs", "--all"]);
        }),
        ("moved, without a branch", 0, |sandbox, sup| {
            sandbox.write(sup, "libs/lib-a/more.txt", "more\n");
            sandbox.commit(&sup.join(PATH), "Move it");
            run(&sup.join(PATH), &["switch", "--quiet", "--detach"]);
        }),
        ("on a branch without a commit", 2, |_, sup| {
            run(&sup.join(PATH), &["switch", "--quiet", "--orphan", "fresh"]);
            std::fs::write(sup.join(PATH).join("one.txt"), "one\n").unwrap();
            std::fs::write(sup.join(PATH).join("two.txt"), "two\n").unwrap();
        }),
        ("staged", 0, |sandbox, sup| {
            sandbox.write(sup, "libs/lib-a/more.txt", "more\n");
            sandbox.commit(&sup.join(PATH), "Move it");
            run(sup, &["add", PATH]);
        }),
        ("staged and moved again", 0, |sandbox, sup| {
            for text in ["more\n", "still more\n"] {
                sandbox.write(sup, "libs/lib-a/more.txt", text);
                sandbox.commit(&sup.join(PATH), "Move it");
                if text == "more\n" {
                    run(sup, &["add", PATH]);
                }
            }
        }),
        ("not declared", 1, |sandbox, sup| {
            sandbox.write(sup, "libs/lib-a/src/one.txt", "edited inside\n");
            let text = std::fs::read_to_string(sup.join(".gitmodules")).unwrap();
            sandbox.write(sup, ".gitmodules", &text.replace("libs/lib-a", "libs/other"));
        }),
        ("clean, with a filter for its name", 0, |sandbox, sup| {
            run(sup, &["config", "filter.own.clean", "cat"]);
            sandbox.write(sup, ".gitattributes", "libs/lib-a filter=own\n");
        }),
        ("gone", 0, |_, sup| common::try_delete(&sup.join(PATH))),
        ("an empty folder", 0, |_, sup| {
            common::try_delete(&sup.join(PATH));
            std::fs::create_dir(sup.join(PATH)).unwrap();
        }),
        ("a folder without a repository", 0, |sandbox, sup| {
            common::try_delete(&sup.join(PATH));
            sandbox.write(sup, "libs/lib-a/own.txt", "own\n");
        }),
        ("a file in its place", 0, |sandbox, sup| {
            common::try_delete(&sup.join(PATH));
            sandbox.write(sup, PATH, "own\n");
        }),
    ];
    #[cfg(unix)]
    cases.extend::<[(&str, usize, Act); 3]>([
        ("a link in its place", 0, |_, sup| {
            common::try_delete(&sup.join(PATH));
            std::os::unix::fs::symlink("lib-b", sup.join(PATH)).unwrap();
        }),
        ("behind a link", 0, |_, sup| {
            std::fs::rename(sup.join("libs"), sup.with_file_name("elsewhere")).unwrap();
            std::os::unix::fs::symlink("../elsewhere", sup.join("libs")).unwrap();
        }),
        ("behind a link to another folder", 0, |sandbox, sup| {
            std::fs::rename(sup.join("libs"), sup.with_file_name("elsewhere")).unwrap();
            sandbox.write(sup, "../other/own.txt", "own\n");
            std::os::unix::fs::symlink("../other", sup.join("libs")).unwrap();
        }),
    ]);
    let mut failures = Vec::new();
    for (number, (label, inside, act)) in cases.iter().enumerate() {
        for (setting, value) in LOOKS {
            let sandbox = Sandbox::new(&format!("native_submodule_outside_{number}_{}", setting.replace(' ', "_")));
            let sup = superproject(&sandbox);
            run(&sup, &["submodule", "--quiet", "init"]);
            act(&sandbox, &sup);
            leave_out(&sandbox, &sup, PATH, value);
            let (gits, native) = engines(&sandbox, "");
            let location = open(&native, &sup);
            let mut wrong = |what: &str, ours: String, git: String| {
                if ours != git {
                    failures.push(format!("{label}, {setting}: {what}\n  ours {ours}\n  Git  {git}"));
                }
            };
            let status = native.status(&location).unwrap();
            let expected = gits.status(&sup);
            wrong("the rows", format!("{:?}", changes_of(&status)), format!("{:?}", changes_of(&expected)));
            wrong("what is not read", format!("{:?}", status.unread), "[]".into());
            let entries = native.list_submodules(&location).unwrap();
            let entry = entries.iter().find(|entry| entry.path == PATH);
            // (Git asks `.gitmodules` first and stops there when a submodule is not declared)
            let is_checked_out = match *label {
                "not declared" => true,
                // (and stops at a link)
                link if link.contains("a link") => false,
                _ => !run(&sup, &["submodule", "status", "--cached", PATH]).starts_with('-'),
            };
            wrong(
                "the list",
                entry.is_some_and(|entry| entry.is_initialized()).to_string(),
                is_checked_out.to_string(),
            );
            let scanned = native.list_submodule_checkouts(&location).unwrap();
            let scanned = scanned.iter().find(|submodule| submodule.path == PATH);
            wrong("an entry in the list", entry.is_some().to_string(), is_checked_out.to_string());
            wrong("the scan", scanned.is_some().to_string(), is_checked_out.to_string());
            if let Some(submodule) = scanned {
                let count = native.count_changes_inside(submodule, 100, &Cancel::new()).unwrap();
                wrong("the changes inside", count.to_string(), inside.to_string());
                let above = native.find_superproject(&submodule.directory).map(|above| above.path);
                let declared = (*label != "not declared").then(|| PATH.to_string());
                wrong("the repository around it", format!("{above:?}"), format!("{declared:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The status after a few paths changed says of such a submodule what a whole one says: also when the change was elsewhere.
#[test]
fn a_status_from_the_journal_follows_a_submodule_outside() {
    const PATH: &str = "libs/lib-a";
    let sandbox = Sandbox::new("native_submodule_outside_journal");
    let sup = superproject(&sandbox);
    leave_out(&sandbox, &sup, PATH, "");
    let (gits, native) = engines(&sandbox, "");
    let location = open(&native, &sup);
    native.status_since(&location, &WatchJournal { since: u64::MAX, now: 0, paths: None }).unwrap();
    let mut position = 0;
    let mut read = |what: &str, path: &str, listed: bool| {
        let journal = WatchJournal { since: position, now: position + 1, paths: Some(vec![path.to_string()]) };
        position += 1;
        let ours = native.status_since(&location, &journal).unwrap();
        assert_eq!(native.last_route("status"), Some("incremental"), "{what}");
        assert_eq!(ours.unread, [], "{what}");
        let theirs = gits.status(&sup);
        assert_eq!(changes_of(&ours), changes_of(&theirs), "{what}");
        assert_eq!(ours.changes.iter().any(|change| change.path == PATH), listed, "{what}");
    };
    sandbox.write(&sup, "README.md", "edited\n");
    read("an edit elsewhere", "README.md", false);
    sandbox.write(&sup, "libs/lib-a/more.txt", "more\n");
    sandbox.commit(&sup.join(PATH), "Move it");
    read("another commit in it", "libs/lib-a/more.txt", true);
    sandbox.write(&sup, "README.md", "edited again\n");
    read("an edit elsewhere after it moved", "README.md", true);
    common::try_delete(&sup.join(PATH));
    read("it went away", PATH, false);
}

/// With an `ignore` setting the status reads what is inside each submodule. One outside is listed then where Git lists it, for each
/// value and wherever it is set, and what is staged is shown whatever the setting says.
#[test]
fn a_submodule_outside_follows_its_ignore_setting() {
    type Act = fn(&Sandbox, &Path);
    const PATH: &str = "libs/lib-a";
    // (whether something changed inside it)
    let states: [(&str, bool, Act); 7] = [
        ("clean", false, |_, _| {}),
        ("edited inside", true, |sandbox, sup| _ = sandbox.write(sup, "libs/lib-a/src/one.txt", "edited inside\n")),
        ("a new file inside", true, |sandbox, sup| _ = sandbox.write(sup, "libs/lib-a/new.txt", "new\n")),
        ("moved", false, |sandbox, sup| {
            sandbox.write(sup, "libs/lib-a/more.txt", "more\n");
            sandbox.commit(&sup.join(PATH), "Move it");
        }),
        ("moved, and a new file inside", true, |sandbox, sup| {
            sandbox.write(sup, "libs/lib-a/more.txt", "more\n");
            sandbox.commit(&sup.join(PATH), "Move it");
            sandbox.write(sup, "libs/lib-a/new.txt", "new\n");
        }),
        ("staged, then edited inside", true, |sandbox, sup| {
            sandbox.write(sup, "libs/lib-a/more.txt", "more\n");
            sandbox.commit(&sup.join(PATH), "Move it");
            run(sup, &["add", PATH]);
            sandbox.write(sup, "libs/lib-a/more.txt", "edited inside\n");
        }),
        ("a file in its place", false, |sandbox, sup| {
            common::try_delete(&sup.join(PATH));
            sandbox.write(sup, PATH, "own\n");
        }),
    ];
    const OUTSIDE: &str = ".gitmodules, which is outside too";
    const GONE: &str = ".gitmodules, which only the last commit has";
    // (Git takes the marks off what is there whenever it writes the index with the sparse checkout in force)
    let mark = |sup: &Path, paths: &[&str]| {
        let arguments = ["-c", "core.sparseCheckout=false", "update-index", "--skip-worktree"];
        run(sup, &[&arguments, paths].concat());
    };
    let mut failures = Vec::new();
    let (mut listed, mut left_out) = (0, 0);
    for (number, (label, is_changed_inside, act)) in states.into_iter().enumerate() {
        let sandbox = Sandbox::new(&format!("native_submodule_outside_ignore_{number}"));
        let sup = superproject(&sandbox);
        act(&sandbox, &sup);
        leave_out(&sandbox, &sup, PATH, "");
        let (_, native) = engines(&sandbox, "");
        let location = open(&native, &sup);
        let declared = std::fs::read_to_string(sup.join(".gitmodules")).unwrap();
        for value in ["none", "untracked", "dirty", "all"] {
            for place in ["submodule.libs/lib-a.ignore", "diff.ignoreSubmodules", ".gitmodules", OUTSIDE, GONE] {
                if place.starts_with(".gitmodules") {
                    let own = format!("path = libs/lib-a\n\tignore = {value}\n");
                    let text = declared.replacen("path = libs/lib-a\n", &own, 1);
                    assert_ne!(text, declared, "the fixture");
                    sandbox.write(&sup, ".gitmodules", &text);
                    if place == OUTSIDE {
                        run(&sup, &["add", ".gitmodules"]);
                        mark(&sup, &[".gitmodules", PATH]);
                        std::fs::remove_file(sup.join(".gitmodules")).unwrap();
                    } else if place == GONE {
                        run(&sup, &["add", ".gitmodules"]);
                        run(&sup, &["commit", "-q", "-m", "a rule", ".gitmodules"]);
                        run(&sup, &["rm", "-q", ".gitmodules"]);
                        mark(&sup, &[PATH]);
                    }
                } else {
                    run(&sup, &["config", place, value]);
                }
                let status = native.status(&location).unwrap();
                let row = status.changes.iter().find(|change| change.path == PATH);
                let ours = row.map(|row| format!("{}{}", row.index_code, row.worktree_code));
                let answer = run(&sup, &["--no-optional-locks", "status", "--porcelain=v2"]);
                let mut lines = answer.lines().filter(|line| line.ends_with(" libs/lib-a"));
                let git = lines.next().map(|line| line.split(' ').nth(1).unwrap().to_string());
                *(if git.is_some() { &mut listed } else { &mut left_out }) += 1;
                if ours != git || !status.unread.is_empty() || !status.submodule_content {
                    let notes = (&status.unread, &status.notes);
                    failures.push(format!("{label}, {place} = {value}: Git {git:?}, ours {ours:?} {notes:?}"));
                }
                if row.is_some_and(|row| row.worktree_code == 'M' && row.changed_inside != is_changed_inside) {
                    failures.push(format!("{label}, {place} = {value}: the content was not read: {row:?}"));
                }
                if place.starts_with(".gitmodules") {
                    sandbox.write(&sup, ".gitmodules", &declared);
                    if place == OUTSIDE {
                        run(&sup, &["update-index", "--no-skip-worktree", ".gitmodules"]);
                    } else if place == GONE {
                        run(&sup, &["reset", "-q", "--soft", "HEAD~1"]);
                    }
                    if place != ".gitmodules" {
                        run(&sup, &["add", ".gitmodules"]);
                        mark(&sup, &[PATH]);
                    }
                } else {
                    run(&sup, &["config", "--unset", place]);
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(listed > 50 && left_out > 35, "{listed} listed, {left_out} left out");
}

/// A `.gitmodules` that is not on the disk counts as the index has it, but in conflict it sets no rule, whatever its sides say.
#[test]
fn a_gitmodules_in_conflict_sets_no_rule() {
    let sandbox = Sandbox::new("native_submodule_modules_in_conflict");
    let sup = superproject(&sandbox);
    let declared = std::fs::read_to_string(sup.join(".gitmodules")).unwrap();
    let text = declared.replace("\tpath = ", "\tignore = all\n\tpath = ");
    assert_ne!(text, declared, "the fixture");
    sandbox.write(&sup, ".gitmodules", &text);
    run(&sup, &["add", ".gitmodules"]);
    dirty(&sandbox, &sup);
    std::fs::remove_file(sup.join(".gitmodules")).unwrap();
    let (_, native) = engines(&sandbox, "");
    let location = open(&native, &sup);
    // (the submodule that moved: whether its content was read, whether the status names its rule, and its row)
    let read = || {
        let status = native.status(&location).unwrap();
        let row = status.changes.iter().find(|change| change.path == "libs/lib-c").unwrap();
        let ours = format!("{}{}", row.index_code, row.worktree_code);
        let answer = run(&sup, &["--no-optional-locks", "status", "--porcelain=v2"]);
        let line = answer.lines().find(|line| line.ends_with(" libs/lib-c"));
        let git = line.and_then(|line| line.split(' ').nth(1)).map(str::to_string);
        let is_named = status.notes.iter().any(|note| note.starts_with("libs/lib-c: a submodule ignore setting"));
        (status.submodule_content, is_named, ours, git)
    };
    let moved = || ".M".to_string();
    // (a rule: the row in full, with a note that Git may leave it out)
    assert_eq!(read(), (true, true, moved(), None));
    let id = run(&sup, &["rev-parse", ":.gitmodules"]).trim().to_string();
    let sides = [1, 2, 3].map(|stage| format!("100644 {id} {stage}\t.gitmodules\n")).concat();
    let none = "0".repeat(id.len());
    run_input(&sup, &format!("0 {none}\t.gitmodules\n{sides}"), &["update-index", "--index-info"]);
    assert_eq!(read(), (false, false, moved(), Some(moved())));
}

/// The same one level down: what changed in a submodule outside the sparse checkout of a submodule is a change inside that one,
/// where `git status` says so.
#[test]
fn a_submodule_outside_in_a_submodule_counts_as_git_shows_it() {
    type Act = fn(&Sandbox, &Path);
    let cases: [(&str, Act); 4] = [
        ("clean", |_, _| {}),
        ("edited", |sandbox, inner| _ = sandbox.write(inner, "one.txt", "edited\n")),
        ("untracked", |sandbox, inner| _ = sandbox.write(inner, "new.txt", "new\n")),
        ("moved", |sandbox, inner| {
            sandbox.write(inner, "one.txt", "more\n");
            sandbox.commit(inner, "Move it");
        }),
    ];
    let mut failures = Vec::new();
    for (label, act) in cases {
        for (setting, value) in LOOKS {
            let sandbox = Sandbox::new(&format!("native_submodule_outside_in_{label}_{}", setting.replace(' ', "_")));
            let sup = superproject(&sandbox);
            let library = sup.join("libs/lib-a");
            let inner = library.join("vendor/inner");
            std::fs::create_dir_all(&inner).unwrap();
            run(&inner, &["init", "--quiet", "--initial-branch=main"]);
            sandbox.write(&inner, "one.txt", "one\n");
            sandbox.commit(&inner, "One");
            let declared = "[submodule \"inner\"]\n\tpath = vendor/inner\n\turl = ../inner.git\n";
            sandbox.write(&library, ".gitmodules", declared);
            sandbox.commit(&library, "Add it");
            act(&sandbox, &inner);
            leave_out(&sandbox, &library, "vendor/inner", value);
            let (_, native) = engines(&sandbox, "");
            let submodules = native.list_submodule_checkouts(&open(&native, &sup)).unwrap();
            let submodule = submodules.iter().find(|submodule| submodule.path == "libs/lib-a").unwrap();
            let ours = native.count_changes_inside(submodule, 100, &Cancel::new());
            let rows = run(&library, &["--no-optional-locks", "status", "--porcelain=v2", "--no-renames"]);
            let git = rows.lines().count();
            if !ours.as_ref().is_ok_and(|ours| *ours == git) {
                failures.push(format!("{label}, {setting}: ours {ours:?}, Git {git}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The file `.gitmodules` can be outside itself. The submodules are there all the same, and an edit in one is shown.
#[test]
fn the_submodules_are_listed_when_gitmodules_is_outside() {
    let sandbox = Sandbox::new("native_submodule_modules_outside");
    let sup = superproject(&sandbox);
    run(&sup, &["sparse-checkout", "set", "--no-cone", "/libs/"]);
    assert!(!sup.join(".gitmodules").exists(), "the premise");
    sandbox.write(&sup, "libs/lib-a/src/one.txt", "edited inside\n");
    let (_, native) = engines(&sandbox, "");
    let location = open(&native, &sup);
    let listed = native.list_submodules(&location).unwrap();
    let listed: Vec<_> = listed.iter().map(|entry| (entry.path.as_str(), entry.is_initialized())).collect();
    let all = [("libs/lib-a", true), ("libs/lib-b", true), ("libs/lib-c", true), ("libs/lib-d", false)];
    assert_eq!(listed, all);
    let scanned = native.list_submodule_checkouts(&location).unwrap();
    assert_eq!(scanned.len(), 3);
    assert_eq!(native.count_changes_inside(&scanned[0], 100, &Cancel::new()).unwrap(), 1);
    // a repository in a folder that was never declared is no submodule, whatever the patterns are
    run(&sup, &["rm", "--quiet", "--cached", "--sparse", ".gitmodules"]);
    assert_eq!(native.list_submodules(&location).unwrap(), []);
    assert_eq!(native.list_submodule_checkouts(&location).unwrap().len(), 0);
}
