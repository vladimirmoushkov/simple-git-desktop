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
fn beside_git(
    what: &str,
    before: impl Fn(&Path),
    args: &[&str],
    ours: Ours,
    wanted: Gits,
) -> anyhow::Result<Vec<String>> {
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
        ("gone there, and in use here again", |repo| back_from_without(repo), "main", Moves),
        ("gone there, and not in use", |repo| (back_from_without(repo), only(repo, "", "")).1, "main", Leaves),
        ("not checked out, and in the patterns", |repo| not_there_in_patterns(repo), "old", Moves),
    ];
    for (what, before, to, wanted) in rows {
        let ours: Ours = match to {
            "far" => |git, here| switch(git, here, "far"),
            "side" => |git, here| switch(git, here, "side"),
            "main" => |git, here| switch(git, here, "main"),
            _ => |git, here| switch(git, here, "old"),
        };
        let notices = beside_git(what, before, &["switch", "--quiet", to], ours, wanted).unwrap();
        assert_eq!(notices.len(), usize::from(wanted != Leaves), "{what}: {notices:?}");
        let words = match what {
            "a word that says neither" => "bad boolean config value 'perhaps' for 'submodule.sub.active'",
            "gone there, and in use here again" | "not checked out, and in the patterns" => {
                "the submodule 'sub' is not checked out; \"Initialize\" checks it out"
            }
            "update = none" => "\"Check out recorded\" does not move 'sub' while its update setting is none",
            _ => "\"Check out recorded\" moves it",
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

/// On `without`, the submodule's folder gone and its repository kept: what a switch with the setting on leaves.
fn back_from_without(repo: &Path) {
    gone_on_another(repo);
    run_all(repo, "-c submodule.recurse=true switch --quiet without");
    assert!(!repo.join("sub").exists());
}

fn not_there_in_patterns(repo: &Path) {
    run_all(repo, "submodule --quiet deinit --force sub");
    run_all(repo, "config submodule.active .");
}

/// `main`, beside a branch `without` that has no submodule.
fn gone_on_another(repo: &Path) {
    run(repo, &["switch", "--quiet", "--create", "without", "main"]);
    run_all(repo, "rm --quiet sub");
    run_all(repo, "commit --quiet --all -m gone");
    run_all(repo, "switch --quiet main");
    run_all(repo, "submodule --quiet update --init");
}

/// Git takes the folder away with the setting, or refuses where it holds work. Without it, and in the engine, it stays and
/// shows as new, which is said.
#[test]
fn a_submodule_that_the_other_branch_does_not_have_stays_and_is_named() {
    const STAYS: [&str; 1] = ["sub was left in place: it is a submodule, and it holds files"];
    let ours: Ours = |git, here| switch(git, here, "without");
    let notices = beside_git("gone", gone_on_another, &["switch", "--quiet", "without"], ours, Moves).unwrap();
    assert_eq!(notices, STAYS);
    let rows: [(&str, Step, Gits); 3] = [
        ("gone, a changed file", |repo| std::fs::write(repo.join("sub/f"), "mine\n").unwrap(), Refuses),
        ("gone, a commit of its own", |repo| own_commit(repo, "mine\n"), Refuses),
        ("gone, not in use", |repo| run_all(repo, "config submodule.sub.active false"), Leaves),
    ];
    for (what, then, wanted) in rows {
        let before = |repo: &Path| (gone_on_another(repo), then(repo)).1;
        let notices = beside_git(what, before, &["switch", "--quiet", "without"], ours, wanted).unwrap();
        assert_eq!(notices, STAYS, "{what}");
    }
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

// ---- pull -----------------------------------------------------------------------------------------------------------

/// A server whose submodule `sub` is at "one", and three clones of it: for Git with the setting, for Git without it, and for
/// the engine with it.
struct Pulled {
    sandbox: Sandbox,
    server: PathBuf,
    clones: [PathBuf; 3],
}

impl Pulled {
    fn new(recursed: bool) -> Pulled {
        allow_folders();
        let sandbox = Sandbox::new("recurse_pull");
        let library = sandbox.init("library");
        sandbox.write(&library, "f", "one\n");
        sandbox.commit(&library, "one");
        let server = sandbox.init("server");
        sandbox.write(&server, "x", "x\n");
        let slashed = |path: &Path| path.to_string_lossy().replace('\\', "/");
        run(&server, &["submodule", "--quiet", "add", &slashed(&library), "sub"]);
        sandbox.commit(&server, "a submodule");
        let clones = ["on", "off", "engine"].map(|name| {
            let clone = sandbox.path(&[name]);
            let mut args = vec!["clone", "--quiet"];
            args.extend(recursed.then_some("--recurse-submodules"));
            let (from, to) = (slashed(&server), slashed(&clone));
            args.extend([from.as_str(), to.as_str()]);
            run(&sandbox.root, &args);
            run_all(&clone, "submodule --quiet update --init");
            clone
        });
        turned_on(&clones[0]);
        turned_on(&clones[2]);
        Pulled { sandbox, server, clones }
    }

    /// The submodule's next commit, which only its own remote has; the server records it.
    fn moves(&self) {
        let library = self.sandbox.path(&["library"]);
        self.sandbox.write(&library, "f", "two\n");
        let two = self.sandbox.commit(&library, "two");
        run_all(&self.server.join("sub"), "fetch --quiet");
        run(&self.server.join("sub"), &["checkout", "--quiet", two.trim()]);
        self.sandbox.commit(&self.server, "moves sub");
    }
}

const PULL: [&str; 4] = ["pull", "--quiet", "--ff-only", "--no-rebase"];

fn pull(git: &Git, repo: &Path) -> Vec<String> {
    git.pull_noticing(&git.open(repo).unwrap(), None, &Cancel::new(), None).unwrap()
}

/// The pull goes on, ends as Git's without the setting, and says what Git would have done to the submodules. (Where the
/// submodule holds changes Git's pull is done, too, and ends with an error about the submodule.)
#[test]
fn a_pull_names_the_submodules_that_git_would_have_moved() {
    type Before = fn(&Pulled, &Path);
    const MOVES: &str = "the submodule 'sub' was not moved to the commit recorded here";
    let rows: [(&str, bool, Before, bool, Option<&str>); 8] = [
        ("moved", false, |_, _| (), true, Some(MOVES)),
        (
            "a changed file in it",
            false,
            |_, repo| std::fs::write(repo.join("sub/f"), "mine\n").unwrap(),
            false,
            Some(MOVES),
        ),
        (
            "on a branch of its own",
            false,
            |_, repo| run_all(&repo.join("sub"), "switch --quiet --create work"),
            true,
            Some(MOVES),
        ),
        ("not in use", false, |_, repo| run_all(repo, "config submodule.sub.active false"), false, None),
        ("not checked out", false, |_, repo| run_all(repo, "submodule --quiet deinit --force sub"), false, None),
        (
            "not checked out, and in the patterns",
            true,
            |_, repo| run_all(repo, "submodule --quiet deinit --force sub"),
            true,
            Some("the submodule 'sub' is not checked out"),
        ),
        ("in a clone made with it", true, |_, _| (), true, Some(MOVES)),
        ("update = none", false, |_, repo| run_all(repo, "config submodule.sub.update none"), true, Some(MOVES)),
    ];
    for (what, recursed, before, moves, words) in rows {
        let scene = Pulled::new(recursed);
        scene.clones.iter().for_each(|repo| before(&scene, repo));
        scene.moves();
        let [on, off, engine] = &scene.clones;
        asked(on, &PULL);
        assert!(asked(off, &PULL), "{what}");
        assert_eq!(looks(on)[0] != looks(off)[0], moves, "{what}: with the setting {:?}", looks(on));
        let notices = pull(&common::native([]), engine);
        assert_eq!(looks(engine), looks(off), "{what}: {notices:?}");
        assert_eq!(notices.len(), usize::from(words.is_some()), "{what}: {notices:?}");
        assert!(words.is_none_or(|words| notices[0].contains(words)), "{what}: {notices:?}");
    }
}

/// Without a value the setting is on, as every boolean of Git. A word that says neither stops Git's switch and its pull; the
/// engine's switch goes on and says it, and its pull stops, too, before it has fetched.
#[test]
fn the_setting_without_a_value_is_on_and_one_that_can_not_be_read_is_named() {
    let git = common::native([]);
    for (text, is_on) in [("[submodule]\n\trecurse\n", true), ("[submodule]\n\trecurse = perhaps\n", false)] {
        let scene = Pulled::new(false);
        let [on, off, engine] = &scene.clones;
        run_all(engine, "branch old");
        for repo in [on, engine] {
            run_all(repo, "config --unset submodule.recurse");
            let config = repo.join(".git/config");
            std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + text).unwrap();
        }
        scene.moves();
        let before = looks(engine);
        assert_eq!(asked(on, &PULL), is_on, "{text}");
        assert!(asked(off, &PULL));
        let here = git.open(engine).unwrap();
        let pulled = git.pull_noticing(&here, None, &Cancel::new(), None);
        if is_on {
            assert!(pulled.unwrap()[0].contains("\"Check out recorded\" moves it"));
            assert_eq!(looks(engine), looks(off));
            continue;
        }
        let error = format!("{:#}", pulled.unwrap_err());
        assert!(error.contains("bad boolean config value 'perhaps' for 'submodule.recurse'"), "{error}");
        assert_eq!(looks(engine), before);
        let config = engine.join(".git/config");
        let unreadable = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, unreadable.replace(text, "")).unwrap();
        assert!(asked(engine, &PULL));
        std::fs::write(&config, unreadable).unwrap();
        assert_eq!(
            switch(&git, &here, "old").unwrap(),
            [
                "the submodules were left where they are. fatal: bad boolean config value 'perhaps' for 'submodule.recurse'"
            ]
        );
    }
}

/// Where the notice points to: the recorded commit is only with the submodule's remote, and is fetched then. When that is not
/// to be had, it says so, and the submodule stays as it is. (Git's pull has fetched it by itself, with the setting or without.)
#[test]
fn after_a_pull_the_recorded_commit_is_fetched_and_checked_out() {
    let git = common::native([]);
    let scene = Pulled::new(false);
    scene.moves();
    let [on, off, engine] = &scene.clones;
    assert!(asked(on, &PULL) && asked(off, &PULL));
    let here = git.open(engine).unwrap();
    assert_eq!(pull(&git, engine).len(), 1);
    let recorded = run(engine, &["rev-parse", ":sub"]);
    let has = |repo: &Path| asked(&repo.join("sub"), &["cat-file", "-e", recorded.trim()]);
    assert_eq!((has(on), has(off)), (true, true));
    let has_it = || has(engine);
    assert!(!has_it(), "only its remote has the commit");

    let [library, away] = ["library", "away"].map(|name| scene.sandbox.path(&[name]));
    std::fs::rename(&library, &away).unwrap();
    let before = looks(engine);
    let error = git.check_out_recorded_submodules(&here, &["sub".to_string()], None, &Cancel::new()).unwrap_err();
    let said = format!("{error:#}");
    assert!(said.contains("library") && said.ends_with("\nUnable to fetch in submodule path 'sub'"), "{said}");
    assert_eq!(looks(engine), before);

    std::fs::rename(&away, &library).unwrap();
    // a cancel is still told apart from a failure, and what is said of a lock of another program is all there
    let sub = ["sub".to_string()];
    let cancel = Cancel::new();
    let ends_it = |_: sgd_core::Progress| cancel.cancel();
    let error = git.check_out_recorded_submodules(&here, &sub, Some(&ends_it), &cancel).unwrap_err();
    assert!(sgd_core::is_cancelled(&error), "{error:#}");
    assert_eq!(looks(engine), before);
    let branch = run(&engine.join("sub"), &["rev-parse", "--symbolic-full-name", "origin/HEAD"]);
    let lock = engine.join(".git/modules/sub").join(format!("{}.lock", branch.trim()));
    std::fs::write(&lock, "").unwrap();
    let error = git.check_out_recorded_submodules(&here, &sub, None, &Cancel::new()).unwrap_err();
    let said = format!("{error:#}");
    let parts = [".lock' for writing: the file exists.\n", "\nUnable to fetch in submodule path 'sub'"];
    assert!(said.starts_with("error: cannot lock ref ") && parts.iter().all(|part| said.contains(part)), "{said}");
    assert_eq!(looks(engine), before);
    std::fs::remove_file(&lock).unwrap();
    git.check_out_recorded_submodules(&here, &["sub".to_string()], None, &Cancel::new()).unwrap();
    assert!(has_it());
    assert_eq!(looks(engine)[..2], ["two\n".to_string(), "two\n".to_string()]);
    assert_eq!(run(engine, &["status", "--porcelain"]), "", "the submodule is where it is recorded");
}

/// A submodule that the pull brings is checked out by Git in a clone made with `--recurse-submodules`; one that it takes away
/// stays with the setting, too.
#[test]
fn a_pull_that_brings_a_submodule_or_takes_one_away_says_so() {
    let git = common::native([]);
    let scene = Pulled::new(true);
    let library = scene.sandbox.path(&["library"]).to_string_lossy().replace('\\', "/");
    run(&scene.server, &["submodule", "--quiet", "add", &library, "new"]);
    scene.sandbox.commit(&scene.server, "a new one");
    let [on, off, engine] = &scene.clones;
    assert!(asked(on, &PULL) && asked(off, &PULL));
    let there = |repo: &Path| repo.join("new/f").exists();
    assert_eq!((there(on), there(off)), (true, false));
    let notices = pull(&git, engine);
    assert_eq!(
        notices,
        ["submodule.recurse is on, but the submodule 'new' is not checked out; \"Initialize\" checks it out"]
    );
    assert_eq!(looks(engine), looks(off));
    git.initialize_submodules(&git.open(engine).unwrap(), &["new".to_string()], None, &Cancel::new()).unwrap();
    assert_eq!(run(engine, &["submodule", "status"]), run(on, &["submodule", "status"]));

    run(&scene.server, &["rm", "--quiet", "sub"]);
    scene.sandbox.commit(&scene.server, "gone");
    assert!(asked(on, &PULL) && asked(off, &PULL));
    assert_eq!(pull(&git, engine), ["sub was left in place: it is a submodule, and it holds files"]);
    assert_eq!([on, off, engine].map(|repo| repo.join("sub/f").exists()), [true; 3]);
}
