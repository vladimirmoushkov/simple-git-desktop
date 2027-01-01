//! A file whose attributes name a filter (`filter=x`). Git runs the commands that the settings have for `x`; where they have
//! none, there is no filter, and every action goes on. The engine runs no program of the person's: with a command it is
//! done as by Git or refused by name with nothing changed, and without one it is done as by Git.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, CherryPickOptions, ConflictSide, native_write};
use std::path::Path;
use std::time::{Duration, SystemTime};
use support::*;

const LINES: &str = "1\n2\n3\n4\n5\n";
const RULE: &str = ".gitattributes";

/// What the settings say about the filter `x`, and whether Git runs something for it.
#[derive(Clone, Copy)]
struct Filter {
    what: &'static str,
    settings: &'static str,
    runs: bool,
}

const COMMANDS: &str = "[filter \"x\"]\n\tclean = sed s/^x//\n\tsmudge = sed s/^/x/\n";

const FILTERS: [Filter; 11] = [
    Filter { what: "nothing", settings: "", runs: false },
    Filter { what: "empty commands", settings: "[filter \"x\"]\n\tclean =\n\tsmudge =\n\tprocess =\n", runs: false },
    Filter { what: "not required", settings: "[filter \"x\"]\n\trequired = false\n", runs: false },
    Filter { what: "another word", settings: "[filter \"x\"]\n\tother = cat\n", runs: false },
    Filter { what: "other capitals", settings: "[filter \"X\"]\n\tclean = false\n\trequired\n", runs: false },
    Filter {
        what: "a command taken back",
        settings: "[filter \"x\"]\n\tclean = false\n\trequired = true\n\tclean =\n\trequired = false\n",
        runs: false,
    },
    Filter { what: "both commands", settings: COMMANDS, runs: true },
    Filter {
        what: "both commands, required",
        settings: "[filter \"x\"]\n\tclean = sed s/^x//\n\tsmudge = sed s/^/x/\n\trequired = true\n",
        runs: true,
    },
    Filter { what: "clean alone", settings: "[filter \"x\"]\n\tclean = sed s/^x//\n", runs: true },
    Filter { what: "smudge alone", settings: "[filter \"x\"]\n\tsmudge = sed s/^/x/\n", runs: true },
    Filter { what: "required without a command", settings: "[filter \"x\"]\n\trequired = true\n", runs: true },
];

/// What `side` does with the attributes file.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rule {
    Stays,
    Comes,
    Goes,
}

/// How the file with the filter stands in the working folder.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stand {
    /// Its size and times are those in the index.
    Settled,
    /// The same content with another time.
    Touched,
    /// Written in the moment of the index, so that Git reads it.
    Racy,
    Changed,
}

/// The settings of git-lfs without its hooks: `core.hooksPath` names a file, so there is no folder to write them into.
const GIT_LFS: &str = "[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\tsmudge = git-lfs smudge -- %f\n\t\
                       process = git-lfs filter-process\n\trequired = true\n[core]\n\thooksPath = .git/HEAD\n";

fn is_git_lfs(dir: &Path) -> bool {
    read(&git_dir(dir), "config").contains("git-lfs")
}

fn add_settings(dir: &Path, more: &str) {
    let settings = read(&git_dir(dir), "config") + more;
    std::fs::write(git_dir(dir).join("config"), settings).unwrap();
}

fn rule(dir: &Path) {
    write(dir, RULE, if is_git_lfs(dir) { "*.flt filter=lfs -text\n" } else { "*.flt filter=x\n" });
}

fn commit(dir: &Path, time: i64, message: &str) {
    git_ok(dir, &["add", "-A"]);
    git_dated_ok(dir, T0 + time, &["commit", "-q", "-m", message]);
}

/// `side` changes `f.flt` and adds `n.flt`; `main` has a commit of its own, which changes `f.flt` too where they shall conflict.
fn histories(dir: &Path, file: Rule, conflict: bool) {
    if file != Rule::Comes {
        rule(dir);
    }
    for name in ["f.flt", "in/g.flt", "a.txt", "m.txt"] {
        write(dir, name, LINES);
    }
    commit(dir, 10, "base");
    // (else Git reads the files again for the next commit, or not, as the second falls)
    stand(dir, Stand::Settled);
    git_ok(dir, &["switch", "-q", "-c", "side"]);
    match file {
        Rule::Stays => {}
        Rule::Comes => rule(dir),
        Rule::Goes => std::fs::remove_file(dir.join(RULE)).unwrap(),
    }
    write(dir, "f.flt", "side\n2\n3\n4\n5\n");
    write(dir, "n.flt", "new\n");
    commit(dir, 20, "side");
    git_ok(dir, &["switch", "-q", "main"]);
    write(dir, if conflict { "f.flt" } else { "m.txt" }, "main\n2\n3\n4\n5\n");
    commit(dir, 30, "main");
}

fn times(file: &Path, time: SystemTime) {
    std::fs::File::options().append(true).open(file).unwrap().set_modified(time).unwrap();
}

fn stand(dir: &Path, stand: Stand) {
    let (settled, other) = (SystemTime::now() - Duration::from_secs(5000), Duration::from_secs(100));
    for name in [RULE, "f.flt", "in/g.flt", "a.txt", "m.txt"] {
        if dir.join(name).exists() {
            times(&dir.join(name), settled);
        }
    }
    // (it ends with 1 where a file is changed)
    git_try(dir, &["update-index", "--refresh", "-q"]);
    match stand {
        Stand::Settled => {}
        Stand::Touched => ["f.flt", "in/g.flt"].iter().for_each(|name| times(&dir.join(name), settled + other)),
        Stand::Racy => times(&git_dir(dir).join("index"), settled),
        Stand::Changed => write(dir, "f.flt", "1\n2\n3\n4\nchanged\n"),
    }
}

/// Everything that an action can change. The status is asked without the filter, which can be one that stops Git.
fn look(dir: &Path) -> String {
    let refs = git_ok(dir, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    let without = ["-c", "filter.x.clean=", "-c", "filter.x.process=", "-c", "filter.x.required=false"];
    let status = git_ok(dir, &[&without[..], &["status", "--porcelain", "--untracked-files=all"]].concat());
    let index = git_ok(dir, &["ls-files", "-s", "-v"]);
    let states =
        ["HEAD", "MERGE_HEAD", "MERGE_MSG", "CHERRY_PICK_HEAD", "ORIG_HEAD"].map(|name| read(&git_dir(dir), name));
    format!("{refs}{index}{status}{}{states:#?}\n{:#?}", worktree_files(dir), reflogs(dir))
}

/// The lines that only one of the two has.
fn apart(git: &str, ours: &str) -> String {
    let only = |one: &str, other: &str, mark: &str| -> String {
        one.lines().filter(|line| !other.lines().any(|it| it == *line)).map(|line| format!("{mark} {line}\n")).collect()
    };
    only(git, ours, "Git: ") + &only(ours, git, "ours:")
}

struct Action {
    name: &'static str,
    conflict: bool,
    /// What the person has done before. It is done by Git in both copies.
    before: fn(&Path),
    command: &'static [&'static str],
    ours: fn(&sgd_core::Git, &Path) -> anyhow::Result<()>,
}

fn nothing(_: &Path) {}

fn all_changes(git: &sgd_core::Git, dir: &Path) -> anyhow::Result<Vec<sgd_core::Change>> {
    Ok(git.status(&location(dir))?.changes)
}

const ACTIONS: [Action; 11] = [
    Action {
        name: "a switch that leaves the files out",
        conflict: false,
        before: |d| {
            git_ok(d, &["config", "core.sparseCheckout", "true"]);
            write(&git_dir(d), "info/sparse-checkout", "/a.txt\n/m.txt\n");
        },
        command: &["switch", "-q", "side"],
        ours: |git, d| native_write::switch_branch(git, &location(d), "side", &Cancel::new()),
    },
    Action {
        name: "a switch",
        conflict: false,
        before: nothing,
        command: &["switch", "-q", "side"],
        ours: |git, d| native_write::switch_branch(git, &location(d), "side", &Cancel::new()),
    },
    Action {
        name: "a merge",
        conflict: false,
        before: nothing,
        command: &["merge", "-q", "--no-edit", "side"],
        ours: |git, d| native_write::merge_branch(git, &location(d), "main", &head_id(d), "side", None, &Cancel::new()),
    },
    Action {
        name: "a merge that conflicts",
        conflict: true,
        before: nothing,
        command: &["merge", "-q", "--no-edit", "side"],
        ours: |git, d| native_write::merge_branch(git, &location(d), "main", &head_id(d), "side", None, &Cancel::new()),
    },
    Action { name: "a cherry-pick", conflict: false, before: nothing, command: &["cherry-pick", "side"], ours: pick },
    Action {
        name: "a cherry-pick that conflicts",
        conflict: true,
        before: nothing,
        command: &["cherry-pick", "side"],
        ours: pick,
    },
    Action {
        name: "a side of a conflict",
        conflict: true,
        before: |d| {
            assert!(!git_dated_try(d, T0 + 40, &["merge", "side"]).ok());
        },
        command: &["checkout", "-q", "--theirs", "--", "f.flt"],
        ours: |git, d| git.take_conflict_side(&location(d), "f.flt", ConflictSide::Theirs, &Cancel::new()),
    },
    Action {
        name: "a stash",
        conflict: false,
        before: |d| write(d, "a.txt", "changed\n"),
        command: &["stash", "push", "-q", "-m", "work"],
        ours: |git, d| git.stash(&location(d), Some("work"), false, &Cancel::new()).map(drop),
    },
    Action {
        name: "a stash comes back",
        conflict: false,
        before: |d| {
            write(d, "f.flt", "1\n2\n3\nstashed\n5\n");
            write(d, "in/g.flt", "stashed\n");
            git_dated_ok(d, T0 + 40, &["stash", "-q"]);
        },
        command: &["stash", "apply", "-q", "--index"],
        ours: |git, d| {
            let stash = git.stashes(&location(d))?.remove(0);
            git.apply_stash(&location(d), &stash, false, &Cancel::new()).map(drop)
        },
    },
    Action {
        name: "staging all",
        conflict: false,
        before: |d| {
            write(d, "a.txt", "changed\n");
            write(d, "in/new.flt", "changed\n");
        },
        command: &["add", "-A"],
        ours: |git, d| git.stage(&location(d), &all_changes(git, d)?),
    },
    Action {
        name: "a new worktree",
        conflict: false,
        before: nothing,
        command: &["worktree", "add", "-q", "-b", "linked", "linked", "side"],
        ours: |git, d| git.add_worktree(&location(d), &d.join("linked"), "linked", Some("side"), None, &Cancel::new()),
    },
];

fn pick(git: &sgd_core::Git, d: &Path) -> anyhow::Result<()> {
    let side = git_ok(d, &["rev-parse", "side"]).trim().to_string();
    let options = CherryPickOptions { record_origin: false, ..Default::default() };
    let done = git.cherry_pick(&location(d), &[side], &options, None, &Cancel::new())?;
    anyhow::ensure!(done.stop.is_none(), "stopped");
    Ok(())
}

/// (each filter is a test of its own, so that they run beside each other)
macro_rules! tables {
    ($($name:ident $filter:literal)*) => { $(
        #[test]
        fn $name() {
            // (nothing set, and a filter as people have it, in every state; it is the same for the others)
            let every = [Stand::Settled, Stand::Touched, Stand::Racy, Stand::Changed];
            table(&FILTERS[$filter], |_| if [0, 7].contains(&$filter) { &every } else { &[Stand::Touched] });
        }
    )* };
}

tables! {
    nothing_set_is_no_filter 0
    empty_commands_are_no_filter 1
    not_required_is_no_filter 2
    another_word_is_no_filter 3
    other_capitals_are_another_filter 4
    a_command_that_is_taken_back_is_no_filter 5
    a_filter_with_both_commands_is_refused_by_name 6
    a_required_filter_with_both_commands_is_refused_by_name 7
    a_filter_with_clean_alone_is_refused_by_name 8
    a_filter_with_smudge_alone_is_refused_by_name 9
    a_required_filter_without_a_command_is_refused_by_name 10
}

/// Git LFS is no program of the person's here: the engine does it itself, so the rows are as with Git and git-lfs. Two
/// differ, both only where the rule comes or goes with the move:
/// - A side of a conflict in which one version is no pointer is not taken: refused by name.
/// - A file that the move leaves alone and that was touched since the index was written is shown as changed afterwards, for the
///   new rules read it in another way. Git has noted its new time before, and so does not look (not asserted here; whether Git
///   itself looks at a file of the index's own moment changes from run to run).
#[test]
fn the_filter_of_git_lfs_is_done_as_by_git() {
    let version = common::command().args(["lfs", "version"]).output();
    assert!(version.is_ok_and(|out| out.status.success()), "git-lfs is needed on the PATH for this test");
    let stands: fn(Rule) -> &'static [Stand] =
        |file| if file == Rule::Stays { &[Stand::Settled, Stand::Racy] } else { &[Stand::Settled] };
    table(&Filter { what: "git-lfs", settings: GIT_LFS, runs: false }, stands);
}

fn table<'a>(filter: &Filter, stands: impl Fn(Rule) -> &'a [Stand]) {
    common::require_git_at_least(2, 56);
    let mut wrong = Vec::new();
    for action in &ACTIONS {
        for file in [Rule::Stays, Rule::Comes, Rule::Goes] {
            let mut row = Vec::new();
            for &how in stands(file) {
                let sb = Sandbox::new("filters");
                let pair = Pair::empty(&sb);
                pair.both(|d| {
                    // (git-lfs has made what is committed, too)
                    if filter.settings == GIT_LFS {
                        add_settings(d, GIT_LFS);
                    }
                    histories(d, file, action.conflict);
                    if action.name != "a side of a conflict" {
                        (action.before)(d);
                        stand(d, how);
                    } else {
                        stand(d, how);
                        // (a changed file stops the merge)
                        if how == Stand::Changed {
                            git_ok(d, &["checkout", "-q", "f.flt"]);
                        }
                        (action.before)(d);
                    }
                    if filter.settings != GIT_LFS {
                        add_settings(d, filter.settings);
                    }
                });
                let before = look(&pair.native);
                let theirs = git_dated_try(&pair.git, T0 + 100, action.command);
                if action.name == "a side of a conflict" && theirs.ok() {
                    git_dated_try(&pair.git, T0 + 100, &["add", "f.flt"]);
                }
                let ours = (action.ours)(&native_dated(T0 + 100), &pair.native);
                let (git, native) = (look(&pair.git), look(&pair.native));
                let refused = ours.as_ref().is_err_and(|error| sgd_core::unsupported(error).is_some());
                let same = git == native && theirs.ok() == ours.is_ok();
                let what = match (same, refused) {
                    (true, _) => format!("as Git ({})", theirs.code),
                    (false, true) if native == before => format!("refused (Git {})", theirs.code),
                    _ => format!("OTHER (Git {}, ours {})", theirs.code, ours.is_ok()),
                };
                let is_mixed =
                    filter.settings == GIT_LFS && action.name == "a side of a conflict" && file == Rule::Comes;
                let by_name = |error: &anyhow::Error| format!("{error:#}").contains("filter");
                let may_refuse = filter.runs || is_mixed;
                if !same && (!may_refuse || !refused || native != before || !ours.as_ref().is_err_and(by_name)) {
                    wrong.push(format!(
                        "{}, {}, the rule {file:?}, the file {how:?}: {what}\nGit {}\nours {ours:?}\n{}",
                        filter.what,
                        action.name,
                        theirs.text(),
                        apart(&git, &native)
                    ));
                }
                row.push(format!("{how:?} {what}"));
            }
            evidence("filters", format!("{}|{}|{file:?}|{}", filter.what, action.name, row.join("|")));
        }
    }
    let shown: Vec<&str> = wrong.iter().take(30).map(String::as_str).collect();
    let heads: Vec<&str> = wrong.iter().filter_map(|text| text.lines().next()).collect();
    assert!(wrong.is_empty(), "{} rows\n{}\n\n{}", wrong.len(), heads.join("\n"), shown.join("\n==========\n"));
}

/// What a person sees of such a file: its change in the status, the comparison, and whether single lines can be staged.
#[test]
fn a_file_whose_filter_has_no_command_is_shown_like_any_other() {
    let mut wrong = Vec::new();
    for filter in FILTERS {
        let sb = Sandbox::new("filters_shown");
        let pair = Pair::empty(&sb);
        let dir = &pair.native;
        histories(dir, Rule::Stays, false);
        stand(dir, Stand::Changed);
        times(&dir.join("in/g.flt"), SystemTime::now());
        add_settings(dir, filter.settings);
        let (git, at) = (native(), location(dir));
        let status = git.status(&at).unwrap();
        let changed: Vec<&str> = status.changes.iter().map(|change| change.path.as_str()).collect();
        let request = sgd_core::DiffRequest {
            directory: dir.clone(),
            path: "f.flt".to_string(),
            old_path: None,
            kind: sgd_core::DiffKind::Worktree,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        let shown = git.patch(&at, &request).map(|lines| {
            let is_change = |line: &&sgd_core::PatchLine| {
                matches!(line.kind, sgd_core::PatchLineKind::Added | sgd_core::PatchLineKind::Removed)
            };
            lines.iter().filter(is_change).map(|line| line.text.to_string()).collect::<Vec<_>>()
        });
        let blocked = git.line_staging_blocker(&at, "f.flt").unwrap();
        evidence("filters shown", format!("{}|{changed:?}|{shown:?}|{blocked:?}", filter.what));
        let is_right = if filter.runs {
            shown.is_err() && blocked.is_some_and(|why| why.contains("“x” filter"))
        } else {
            changed == ["f.flt"] && shown.is_ok_and(|lines| lines == ["-5", "+changed"]) && blocked.is_none()
        };
        if !is_right {
            wrong.push(filter.what);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}
