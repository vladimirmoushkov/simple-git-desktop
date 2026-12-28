//! `submodule.recurse`: which writes Git moves the submodules along with, beside the engine, which leaves them where they are
//! and says so. Git runs each write with the setting on, and once more without it: that is what the engine's own must end as.

mod common;

use common::{Sandbox, command, run};
use sgd_core::{Cancel, CherryPickOptions, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

/// What Git does with the submodule when the setting is on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Gits {
    Moves,
    Leaves,
    /// A file it would write is changed there, also by a commit of the submodule's own: nothing is done at all.
    Refuses,
}
use Gits::{Leaves, Moves, Refuses};

type Step = fn(&Path);
type Ours = fn(&Git, &RepositoryLocation) -> anyhow::Result<Vec<String>>;

/// Git clones a submodule from a folder only when that is allowed for the person.
fn allow_folders() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        common::prepare();
        let config = PathBuf::from(std::env::var_os("HOME").expect("the test home")).join(".gitconfig");
        let mut text = std::fs::read_to_string(&config).unwrap_or_default();
        text.push_str("[protocol \"file\"]\n\tallow = always\n[advice]\n\tdetachedHead = false\n");
        std::fs::write(&config, text).unwrap();
    });
}

/// A repository whose submodules at `paths` are at the commit "one" on the branch `old`, and at "two" on `main` (one commit
/// after it), on `far` of the remote, and on `moves-and-x` (which changes `x`, too). `side` and `side-y` come from `old` and
/// change `x` and `y`. It stands on `main`.
fn scene(sandbox: &Sandbox, name: &str, paths: &[&str]) -> PathBuf {
    allow_folders();
    let library = sandbox.path(&["library"]);
    if !library.exists() {
        sandbox.init("library");
        for word in ["one", "two"] {
            sandbox.write(&library, "f", &format!("{word}\n"));
            sandbox.commit(&library, word);
            run(&library, &["tag", word]);
        }
    }
    let repo = sandbox.init(name);
    let all_at = |word: &str| {
        for path in paths {
            run(&repo.join(path), &["checkout", "--quiet", word]);
        }
    };
    sandbox.write(&repo, "x", "base\n");
    sandbox.write(&repo, "y", "y\n");
    let address = library.to_string_lossy().replace('\\', "/");
    for path in paths {
        run(&repo, &["submodule", "--quiet", "add", &address, path]);
    }
    all_at("one");
    sandbox.commit(&repo, "A");
    run(&repo, &["branch", "old"]);
    all_at("two");
    sandbox.commit(&repo, "B moves");
    let branch = |name: &str, word: &str, file: &str, message: &str| {
        run(&repo, &["switch", "--quiet", "--create", name, "old"]);
        all_at(word);
        sandbox.write(&repo, file, &format!("{message}\n"));
        sandbox.commit(&repo, message);
    };
    branch("moves-and-x", "two", "x", "D moves, and x");
    branch("side", "one", "x", "C x");
    branch("side-y", "one", "y", "E y");
    run(&repo, &["remote", "add", "origin", &address]);
    run(&repo, &["update-ref", "refs/remotes/origin/far", "main"]);
    at(&repo, "main");
    repo
}

fn at(repo: &Path, branch: &str) {
    run(repo, &["switch", "--quiet", branch]);
    run(repo, &["submodule", "--quiet", "update"]);
}

fn turned_on(repo: &Path) {
    run(repo, &["config", "submodule.recurse", "true"]);
}

/// Whether Git's command ended well.
fn asked(repo: &Path, args: &[&str]) -> bool {
    command().current_dir(repo).args(args).output().unwrap().status.success()
}

/// The commit of the submodule, its file, and what Git says of the repository around it.
fn looks(repo: &Path) -> [String; 4] {
    let inside = repo.join("sub");
    let there = inside.join(".git").exists();
    [
        if there { run(&inside, &["log", "-1", "--format=%s"]) } else { "not checked out".to_string() },
        std::fs::read_to_string(inside.join("f")).unwrap_or_default(),
        run(repo, &["status", "--porcelain", "--branch", "--untracked-files=all"]),
        run(repo, &["log", "-1", "--format=%s %T"]),
    ]
}

/// The write in three repositories: by Git with the setting (which must do as `wanted` says), by Git without it, and by the
/// engine with it. The engine's ends as the second; its notices.
fn beside_git(what: &str, before: Step, args: &[&str], ours: Ours, wanted: Gits) -> anyhow::Result<Vec<String>> {
    let sandbox = Sandbox::new("recurse");
    let [on, off, engine] = ["on", "off", "engine"].map(|name| {
        let repo = scene(&sandbox, name, &["sub"]);
        before(&repo);
        repo
    });
    turned_on(&on);
    turned_on(&engine);
    let was = looks(&on);
    let done = asked(&on, args);
    let now = looks(&on);
    asked(&off, args);
    let without = looks(&off);
    let gits = match () {
        _ if now[0] != without[0] && done => Moves,
        _ if !done && now == was && without != was => Refuses,
        _ => Leaves,
    };
    assert_eq!(gits, wanted, "{what}: Git's own: was {was:?}, now {now:?}, without the setting {without:?}");
    let git = common::native([]);
    let said = ours(&git, &git.open(&engine).unwrap());
    assert_eq!(looks(&engine), without, "{what}: {said:?}");
    said
}

fn switch(git: &Git, here: &RepositoryLocation, to: &str) -> anyhow::Result<Vec<String>> {
    git.switch_noticing(here, to, None, &Cancel::new())
}

/// The setting `name` of the repository, and nothing else that says whether the submodule is in use.
fn only(repo: &Path, name: &str, value: &str) {
    for name in ["submodule.sub.active", "submodule.sub.url"] {
        asked(repo, &["config", "--unset", name]);
    }
    if !name.is_empty() {
        run(repo, &["config", name, value]);
    }
}

#[test]
fn a_switch_names_the_submodules_that_git_would_have_moved() {
    let rows: Vec<(&str, Step, &str, Gits)> = vec![
        ("moved", |_| (), "old", Moves),
        ("a branch of the remote", |repo| at(repo, "old"), "far", Moves),
        ("the same commit on both", |repo| at(repo, "old"), "side", Leaves),
        ("a changed file in it", |repo| std::fs::write(repo.join("sub/f"), "mine\n").unwrap(), "old", Refuses),
        ("a new file in it", |repo| std::fs::write(repo.join("sub/new"), "mine\n").unwrap(), "old", Moves),
        ("a commit of its own", |repo| own_commit(repo, "mine\n"), "old", Refuses),
        ("a commit of its own that changes no file", |repo| own_commit(repo, "two\n"), "old", Moves),
        ("on a branch of its own", |repo| run_all(&repo.join("sub"), "switch --quiet --create work"), "old", Moves),
        ("at that commit already", |repo| run_all(&repo.join("sub"), "checkout --quiet one"), "old", Leaves),
        ("not checked out", |repo| run_all(repo, "submodule --quiet deinit --force sub"), "old", Leaves),
        ("not active", |repo| run_all(repo, "config submodule.sub.active false"), "old", Leaves),
        ("without an address", |repo| only(repo, "", ""), "old", Leaves),
        ("with an address", |repo| only(repo, "submodule.sub.url", "/nowhere"), "old", Moves),
        ("a word that says neither", |repo| only(repo, "submodule.sub.active", "perhaps"), "old", Refuses),
        ("in the patterns", |repo| only(repo, "submodule.active", "s*"), "old", Moves),
        ("not in the patterns", |repo| only(repo, "submodule.active", "other"), "old", Leaves),
        ("update = none", |repo| run_all(repo, "config submodule.sub.update none"), "old", Moves),
    ];
    for (what, before, to, wanted) in rows {
        let ours: Ours = match to {
            "far" => |git, here| switch(git, here, "far"),
            "side" => |git, here| switch(git, here, "side"),
            _ => |git, here| switch(git, here, "old"),
        };
        let notices = beside_git(what, before, &["switch", "--quiet", to], ours, wanted).unwrap();
        assert_eq!(notices.len(), usize::from(wanted != Leaves), "{what}: {notices:?}");
        let words = match what {
            "a word that says neither" => "bad boolean config value 'perhaps' for 'submodule.sub.active'",
            _ => "the submodule 'sub' was not moved",
        };
        assert!(notices.iter().all(|note| note.contains(words)), "{what}: {notices:?}");
    }
}

/// A commit in the submodule that no commit around it records, with `f` as `content`.
fn own_commit(repo: &Path, content: &str) {
    std::fs::write(repo.join("sub/f"), content).unwrap();
    run_all(&repo.join("sub"), "commit --quiet --all --allow-empty -m own");
}

fn run_all(repo: &Path, args: &str) {
    run(repo, &args.split(' ').collect::<Vec<_>>());
}

#[test]
fn a_few_of_many_submodules_are_named_and_without_the_setting_none() {
    let sandbox = Sandbox::new("recurse_many");
    let git = common::native([]);
    let five = scene(&sandbox, "five", &["a", "b", "c", "d", "e"]);
    let here = git.open(&five).unwrap();
    for value in ["", "false"] {
        if !value.is_empty() {
            run(&five, &["config", "submodule.recurse", value]);
        }
        assert_eq!(switch(&git, &here, "old").unwrap(), Vec::<String>::new());
        assert_eq!(switch(&git, &here, "main").unwrap(), Vec::<String>::new());
    }
    turned_on(&five);
    assert_eq!(
        switch(&git, &here, "old").unwrap(),
        [
            "submodule.recurse is on, but the submodules 'a', 'b', 'c' and 2 more were not moved to the commits recorded here. They \
          show as changed, and staging them would record the commits they are at now; \"Check out recorded\" moves them"
        ]
    );
    // back where they are: nothing to say
    assert_eq!(switch(&git, &here, "main").unwrap(), Vec::<String>::new());
}

/// `main`, beside a branch `without` that has no submodule.
fn gone_on_another(repo: &Path) {
    run(repo, &["switch", "--quiet", "--create", "without", "main"]);
    run_all(repo, "rm --quiet sub");
    run_all(repo, "commit --quiet --all -m gone");
    run_all(repo, "switch --quiet main");
    run_all(repo, "submodule --quiet update --init");
}

/// Git takes the folder away with the setting. Without it, and in the engine, it stays and shows as new, which is said.
#[test]
fn a_submodule_that_the_other_branch_does_not_have_stays_and_is_named() {
    const STAYS: [&str; 1] = ["sub was left in place: it is a submodule, and it holds files"];
    let ours: Ours = |git, here| switch(git, here, "without");
    let notices = beside_git("gone", gone_on_another, &["switch", "--quiet", "without"], ours, Moves).unwrap();
    assert_eq!(notices, STAYS);
    let sandbox = Sandbox::new("recurse_gone");
    let off = scene(&sandbox, "off", &["sub"]);
    gone_on_another(&off);
    let git = common::native([]);
    assert_eq!(switch(&git, &git.open(&off).unwrap(), "without").unwrap(), STAYS);
}

/// On `side`, a pick of `main` (which moves the submodule) and of `moves-and-x`, which stops in `x`.
fn stopped_at_the_second(repo: &Path) {
    at(repo, "side");
    assert!(!asked(repo, &["-c", "advice.mergeConflict=false", "cherry-pick", "main", "moves-and-x"]));
}

fn abort_pick(git: &Git, here: &RepositoryLocation) -> anyhow::Result<Vec<String>> {
    git.abort_cherry_pick_noticing(here, None, &Cancel::new())
}

#[test]
fn the_abort_of_several_picks_names_the_submodule_that_git_would_have_moved_back() {
    const ABORT: [&str; 2] = ["cherry-pick", "--abort"];
    // (the first of the picks was brought into the submodule by hand)
    let updated: Step = |repo| {
        stopped_at_the_second(repo);
        run(&repo.join("sub"), &["checkout", "--quiet", "two"]);
    };
    let notices = beside_git("updated since", updated, &ABORT, abort_pick, Moves).unwrap();
    assert!(notices.len() == 1 && notices[0].contains("'sub' was not moved"), "{notices:?}");
    let notices = beside_git("left where it was", stopped_at_the_second, &ABORT, abort_pick, Leaves).unwrap();
    assert_eq!(notices, Vec::<String>::new());
}

fn merge(git: &Git, here: &RepositoryLocation, branch: &str, source: &str) -> anyhow::Result<Vec<String>> {
    let head = run(here.command_directory(), &["rev-parse", "HEAD"]);
    git.merge_branch_noticing(here, branch, head.trim(), source, None, &Cancel::new())
}

fn pick(git: &Git, here: &RepositoryLocation) -> anyhow::Result<Vec<String>> {
    let commit = run(here.command_directory(), &["rev-parse", "moves-and-x"]).trim().to_string();
    git.cherry_pick(here, &[commit], &CherryPickOptions::default(), None, &Cancel::new()).map(|_| Vec::new())
}

fn merge_stops(repo: &Path) {
    at(repo, "side");
    assert!(!asked(repo, &["merge", "--quiet", "moves-and-x"]));
}

fn pick_stops(repo: &Path) {
    at(repo, "side");
    assert!(!asked(repo, &["cherry-pick", "moves-and-x"]));
}

/// `old`, with the submodule's new commit staged and `y` changed.
fn moved_and_staged(repo: &Path) {
    at(repo, "old");
    run(&repo.join("sub"), &["checkout", "--quiet", "two"]);
    run(repo, &["add", "sub"]);
    std::fs::write(repo.join("y"), "changed\n").unwrap();
}

fn abort_merge(git: &Git, here: &RepositoryLocation) -> anyhow::Result<Vec<String>> {
    git.abort_merge(here, &[], None, &Cancel::new()).map(|_| Vec::new())
}

fn skip(git: &Git, here: &RepositoryLocation) -> anyhow::Result<Vec<String>> {
    git.skip_cherry_pick(here, None, &Cancel::new()).map(|_| Vec::new())
}

#[test]
fn the_other_writes_leave_the_submodule_as_git_does_with_the_setting() {
    let rows: Vec<(&str, Step, &[&str], Ours)> = vec![
        (
            "merge, forward",
            |repo| at(repo, "old"),
            &["merge", "--quiet", "main"],
            |git, here| merge(git, here, "old", "main"),
        ),
        (
            "merge",
            |repo| at(repo, "side-y"),
            &["merge", "--quiet", "--no-edit", "main"],
            |git, here| merge(git, here, "side-y", "main"),
        ),
        (
            "merge that stops",
            |repo| at(repo, "side"),
            &["merge", "--quiet", "moves-and-x"],
            |git, here| merge(git, here, "side", "moves-and-x"),
        ),
        ("abort of a merge", merge_stops, &["merge", "--abort"], abort_merge),
        ("pick", |repo| at(repo, "side-y"), &["cherry-pick", "moves-and-x"], pick),
        ("pick that stops", |repo| at(repo, "side"), &["cherry-pick", "moves-and-x"], pick),
        ("abort of a pick", pick_stops, &["cherry-pick", "--abort"], abort_pick),
        ("skip of a pick", pick_stops, &["cherry-pick", "--skip"], skip),
        (
            "undo",
            |repo| at(repo, "main"),
            &["reset", "--quiet", "--mixed", "HEAD~1"],
            |git, here| {
                let head = run(here.command_directory(), &["rev-parse", "HEAD"]);
                git.undo_commit(here, "main", head.trim()).map(|_| Vec::new())
            },
        ),
        (
            "new branch",
            |repo| at(repo, "main"),
            &["switch", "--quiet", "--create", "new"],
            |git, here| git.create_branch(here, "new").map(|()| Vec::new()),
        ),
        ("stash", moved_and_staged, &["stash", "push", "--quiet"], |git, here| {
            git.stash(here, None, false, &Cancel::new()).map(|_| Vec::new())
        }),
        (
            "apply a stash",
            |repo| {
                moved_and_staged(repo);
                run(repo, &["stash", "push", "--quiet"]);
                run(repo, &["submodule", "--quiet", "update"]);
            },
            &["stash", "apply", "--quiet", "--index"],
            |git, here| git.apply_stash(here, &git.stashes(here)?[0], false, &Cancel::new()).map(|_| Vec::new()),
        ),
    ];
    for (what, before, args, ours) in rows {
        // (one that stops in a conflict may be an error of the engine's: how it is left is compared)
        let said = beside_git(what, before, args, ours, Leaves);
        assert!(what.contains("that stops") || said.is_ok(), "{what}: {said:?}");
        let text = format!("{said:?}");
        assert!(!text.contains("submodule.recurse"), "{what}: {text}");
    }
}

/// Git takes back no merge and no pick while a submodule that they moved holds changes; the engine does, and leaves the
/// submodule alone.
#[test]
fn a_changed_submodule_does_not_stop_the_way_back_and_keeps_its_changes() {
    let rows: [(&str, Step, &[&str], Ours); 3] = [
        ("abort of a merge", |repo| changed_in(repo, merge_stops), &["merge", "--abort"], abort_merge),
        ("abort of a pick", |repo| changed_in(repo, pick_stops), &["cherry-pick", "--abort"], abort_pick),
        ("skip of a pick", |repo| changed_in(repo, pick_stops), &["cherry-pick", "--skip"], skip),
    ];
    for (what, before, args, ours) in rows {
        let said = beside_git(what, before, args, ours, Refuses).unwrap();
        assert_eq!(said, Vec::<String>::new(), "{what}: it is where it belongs");
    }
}

fn changed_in(repo: &Path, before: Step) {
    before(repo);
    std::fs::write(repo.join("sub/f"), "mine\n").unwrap();
}
