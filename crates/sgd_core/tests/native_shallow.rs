//! Shallow repositories (`git clone --depth`), beside Git. `.git/shallow` lists the commits their history begins at; without it
//! the history looks damaged, because those commits name parents that are not there. No fetch, pull or push may lose it, and a
//! clone of a shallow repository takes it over.
//!
//! The folder and `file://` always run; http and SSH need `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{
    Scratch, copy_all, engine_variables, init, made_once, oracle_command, remove_all, run_git, side_by_side,
};
use sgd_core::{Cancel, Git, Progress, is_cancelled};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const FIRST: &str = "one\ntwo\nthree\n";
const PLAIN: &[&str] = &[];

fn commit(work: &Path, file: &str, text: &str) -> String {
    std::fs::write(work.join(file), text).unwrap();
    run_git(work, &["add", "-A"]);
    run_git(work, &["commit", "--quiet", "-m", text.trim()]);
    run_git(work, &["rev-parse", "HEAD"])
}

/// Two branches of three commits on one first commit, so that `--depth 1` of both has two entries in its list. The commits
/// `next` come after that: a file that has the content of the first commit again, and `more`.
struct Remote {
    /// what it is a copy of
    made: PathBuf,
    bare: PathBuf,
    address: String,
    older: String,
    next: String,
}

impl Remote {
    fn new(scratch: &Scratch, name: &str, route: &str, format: &[&str]) -> Remote {
        let made = made_once(&format!("remote{}", format.concat()), |folder| {
            let work = folder.join("source");
            std::fs::create_dir_all(&work).unwrap();
            run_git(&work, &[&["init", "--quiet", "--initial-branch=main"], format].concat());
            commit(&work, "a.txt", FIRST);
            run_git(&work, &["branch", "second"]);
            commit(&work, "a.txt", "other\n");
            commit(&work, "a.txt", "third\n");
            run_git(&work, &["switch", "--quiet", "second"]);
            commit(&work, "b.txt", "second\n");
            commit(&work, "b.txt", "second again\n");
            run_git(&work, &["switch", "--quiet", "main"]);
            let bare = folder.join("bare.git");
            run_git(&work, &["clone", "--quiet", "--bare", ".", bare.to_str().unwrap()]);
            run_git(&bare, &["remote", "remove", "origin"]);
            commit(&work, "a.txt", FIRST);
            commit(&work, "more.txt", "more\n");
            run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main:refs/later/next"]);
            run_git(&bare, &["update-ref", "-d", "refs/later/next"]);
        });
        let work = scratch.path(&format!("source-{name}"));
        copy_all(&made.join("source"), &work);
        let bare = served(name);
        copy_all(&made.join("bare.git"), &bare);
        let commits = run_git(&work, &["rev-parse", "main~3", "main"]);
        let (older, next) = commits.split_once('\n').unwrap();
        let address = address(&bare, route);
        Remote { made, bare, address, older: older.trim().into(), next: next.trim().into() }
    }

    fn file(&self) -> String {
        address(&self.bare, "file")
    }

    /// The remote moves on: `main`, a branch at a commit from before the list (it is not there, though a commit that is has it
    /// as an ancestor), a tag, and `second` is gone.
    fn moves_on(&self) {
        run_git(&self.bare, &["update-ref", "refs/heads/main", &self.next]);
        run_git(&self.bare, &["update-ref", "refs/heads/older", &self.older]);
        run_git(&self.bare, &["tag", "-a", "-m", "a tag", "v1", &format!("{}~1", self.next)]);
        run_git(&self.bare, &["update-ref", "-d", "refs/heads/second"]);
    }
}

/// Where the server of all tests has a repository `name`: each time another one, as rows run beside each other.
fn served(name: &str) -> PathBuf {
    static NUMBER: AtomicUsize = AtomicUsize::new(0);
    init().servers.http.root.join(format!("{name}-{}.git", NUMBER.fetch_add(1, Ordering::Relaxed)))
}

fn address(bare: &Path, route: &str) -> String {
    match route {
        "folder" => bare.display().to_string(),
        "file" => format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, bare.display()).replace('\\', "/"),
        _ => format!("http://127.0.0.1:{}/{}", init().servers.http.port, bare.file_name().unwrap().to_str().unwrap()),
    }
}

/// A folder's name of what a row is called.
fn rows_name(what: &str) -> String {
    let plain = what.replace("'+'", "forced");
    plain.chars().filter(|one| one.is_ascii_alphanumeric()).collect()
}

fn routes() -> &'static [&'static str] {
    if harness::enabled() { &["folder", "file", "http"] } else { &["folder", "file"] }
}

fn engine() -> Git {
    harness::git(engine_variables())
}

fn list_of(repo: &Path) -> String {
    let common = run_git(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    std::fs::read_to_string(Path::new(&common).join("shallow")).unwrap_or_else(|error| format!("no list: {error}"))
}

/// The references, the list, the commits there are, and what `git fsck` says.
fn state(repo: &Path) -> [String; 4] {
    let said = |arguments: &[&str]| {
        let output = oracle_command(repo).args(arguments).output().unwrap();
        let text = [output.stdout, output.stderr].concat();
        format!("{} {}", output.status.success(), String::from_utf8_lossy(&text))
    };
    [
        run_git(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]),
        list_of(repo),
        said(&["log", "--all", "--topo-order", "--format=%H"]),
        said(&["fsck", "--no-dangling", "--no-progress"]),
    ]
}

/// `[Git's, the engine's]` copies of the same shallow clone of both branches, with `address` as their remote.
fn twins(scratch: &Scratch, remote: &Remote, options: &[&str]) -> [PathBuf; 2] {
    let name = format!("{}{}-clone", remote.made.file_name().unwrap().to_str().unwrap(), options.concat());
    let made = made_once(&name, |folder| {
        let clone = [&["clone", "--quiet", "--depth=1", "--no-single-branch"], options].concat();
        let (from, to) = (address(&remote.made.join("bare.git"), "file"), folder.join("clone"));
        run_git(folder, &[clone, vec![&from, to.to_str().unwrap()]].concat());
        run_git(&to, &["remote", "set-url", "origin", "to-be-set"]);
        assert_eq!(list_of(&to).lines().count(), 2);
    });
    ["theirs", "ours"].map(|name| {
        let to = scratch.path(name);
        copy_all(&made.join("clone"), &to);
        let config = std::fs::read_to_string(to.join(".git/config")).unwrap();
        assert_eq!(config.matches("url = to-be-set").count(), 1, "{config}");
        let url = format!("url = \"{}\"", remote.address.replace('\\', "\\\\"));
        std::fs::write(to.join(".git/config"), config.replace("url = to-be-set", &url)).unwrap();
        to
    })
}

/// Compares the twins; Git's own must be sound, and keep its list.
fn judge(what: &str, twins: &[PathBuf; 2], before: &str, wrong: &mut Vec<String>) {
    let [theirs, ours] = [&twins[0], &twins[1]].map(|repo| state(repo));
    assert!(theirs[2].starts_with("true") && theirs[3].starts_with("true"), "{what}: Git's own: {theirs:?}");
    if theirs != ours || ours[1] != before {
        wrong.push(format!("{what}:\n  before {before:?}\n  Git    {theirs:?}\n  engine {ours:?}"));
    }
}

#[test]
fn a_fetch_keeps_where_a_shallow_history_begins() {
    let _serial = harness::serial();
    let all = Mutex::new(Vec::new());
    let formats: [(&str, &[&str], &[&str]); 3] = [
        ("SHA-1", PLAIN, PLAIN),
        ("SHA-256", &["--object-format=sha256"], PLAIN),
        ("reftable", PLAIN, &["--ref-format=reftable"]),
    ];
    let mut rows = Vec::new();
    for route in routes() {
        for format in formats {
            for way in ["fetch", "prune", "worktree", "pull"] {
                if way == "fetch" || format.0 != "reftable" {
                    rows.push((*route, format, way));
                }
            }
        }
    }
    side_by_side(&rows, |&(route, (format, remote_format, options), way)| {
        let mut wrong = Vec::new();
        let what = format!("{way}, {route}, {format}");
        let scratch = Scratch::new(&format!("shallow_fetch_{route}_{format}_{way}"));
        let remote = Remote::new(&scratch, "shallow-fetch", route, remote_format);
        let twins = twins(&scratch, &remote, options);
        let before = list_of(&twins[1]);
        remote.moves_on();
        if format == "reftable" {
            // the engine does not write one yet: refused by name, and nothing is changed
            let git = engine();
            let unchanged = state(&twins[1]);
            let refused = git.fetch(&git.open(&twins[1]).unwrap(), &Cancel::new(), None).unwrap_err();
            assert!(format!("{refused:#}").contains(format), "{what}: {refused:#}");
            assert_eq!(state(&twins[1]), unchanged, "{what}");
            assert!(unchanged[3].starts_with("true"), "{what}: {unchanged:?}");
            return;
        }
        let places = twins.clone().map(|twin| {
            if way == "prune" {
                run_git(&twin, &["config", "fetch.prune", "true"]);
            }
            if way != "worktree" {
                return twin;
            }
            let linked = twin.with_extension("linked");
            run_git(&twin, &["worktree", "add", "--quiet", "--detach", linked.to_str().unwrap()]);
            linked
        });
        let git = engine();
        let location = git.open(&places[1]).unwrap();
        let done = if way == "pull" {
            run_git(&places[0], &["pull", "--quiet", "--ff-only"]);
            git.pull(&location, None)
        } else {
            run_git(&places[0], &["fetch", "--quiet"]);
            git.fetch(&location, &Cancel::new(), None)
        };
        if let Err(error) = done {
            all.lock().unwrap().push(format!("{what}: {error:#}"));
            return;
        }
        judge(&what, &twins, &before, &mut wrong);
        // (again, with nothing new)
        git.fetch(&location, &Cancel::new(), None).unwrap();
        run_git(&places[0], &["fetch", "--quiet"]);
        judge(&format!("{what}, twice"), &twins, &before, &mut wrong);
        all.lock().unwrap().extend(wrong);
    });
    let wrong = all.into_inner().unwrap();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Which way the remote's `main` goes, seen from a clone that has only its third commit. `known` references of the clone are what
/// Git made of an earlier value of `main`.
const MOVES: [&str; 5] = ["longer", "rewritten", "back", "back, known", "longer from a commit before the list"];

impl Remote {
    fn go(&self, to: &str) {
        run_git(&self.bare, &["update-ref", "refs/heads/main", to]);
    }

    /// Moves `main`; what is `known` is fetched by Git into both twins first.
    fn moved(&self, how: &str, twins: &[PathBuf; 2]) {
        let known = |to: &str| {
            self.go(to);
            for twin in twins {
                run_git(twin, &["fetch", "--quiet", "origin", "+refs/heads/main:refs/remotes/origin/main"]);
            }
        };
        match how {
            "longer" => self.go(&self.next),
            "rewritten" => {
                let (tree, parent) = (format!("{}^{{tree}}", self.next), format!("{}~1", self.older));
                self.go(&run_git(&self.bare, &["commit-tree", &tree, "-p", &parent, "-m", "rewritten"]));
            }
            "back" => self.go(&self.older),
            "back, known" => known(&self.older),
            _ => {
                known(&self.older);
                self.go(&self.next);
            }
        }
    }
}

/// Is it a fast-forward? In a shallow repository that follows from the commits its list leaves. A fetch has them all by then: no
/// commit is called missing, and each move is taken or rejected as Git does, forced or not, with a hook and without one.
#[test]
fn a_branch_of_a_shallow_repository_moves_as_gits_does() {
    let _serial = harness::serial();
    let (all, taken, rejected) = (Mutex::new(Vec::new()), AtomicUsize::new(0), AtomicUsize::new(0));
    let ways = [("fetch", false), ("fetch", true), ("pull", false), ("pull", true), ("push", false)];
    let mut rows = Vec::new();
    // (with SHA-256 names one route is enough: the question is the same)
    for route in &routes()[..if harness::id_digits() == 64 { 1 } else { routes().len() }] {
        for (way, hook) in ways {
            for (force, how) in ["+", ""].iter().flat_map(|force| MOVES.map(|how| (*force, how))) {
                // (a folder and its `file://` address take the same way through the engine)
                if (way == "push" && force == "+") || (hook && route == &"file") {
                    continue;
                }
                rows.push((*route, way, hook, force, how));
            }
        }
    }
    side_by_side(&rows, |&(route, way, hook, force, how)| {
        let mut wrong = Vec::new();
        let what = format!("{way}, {route}, hook {hook}, '{force}', {how}");
        let scratch = Scratch::new(&format!("shallow_moves_{}", rows_name(&what)));
        let remote = Remote::new(&scratch, "shallow-moves", route, PLAIN);
        let twins = twins(&scratch, &remote, PLAIN);
        remote.moved(how, &twins);
        let before = list_of(&twins[1]);
        for twin in &twins {
            let spec = format!("{force}refs/heads/*:refs/remotes/origin/*");
            run_git(twin, &["config", "remote.origin.fetch", &spec]);
            if hook {
                std::fs::create_dir_all(twin.join(".git/hooks")).unwrap();
                harness::write_hook(&twin.join(".git"), "reference-transaction", "#!/bin/sh\ncat > /dev/null\n");
            }
            if way == "push" {
                std::fs::write(twin.join("c.txt"), FIRST).unwrap();
                run_git(twin, &["add", "c.txt"]);
                let date = "1700000000 +0000";
                let mut commit = oracle_command(twin);
                commit.args(["commit", "--quiet", "-m", "c"]).env("GIT_AUTHOR_DATE", date);
                assert!(commit.env("GIT_COMMITTER_DATE", date).status().unwrap().success());
            }
        }
        let main = || run_git(&remote.bare, &["rev-parse", "main"]);
        let start = main();
        let arguments: &[&str] = match way {
            "fetch" => &["fetch", "--quiet", "--atomic"],
            "pull" => &["pull", "--quiet", "--ff-only"],
            _ => &["push", "--quiet", "origin", "main"],
        };
        let (by_git, said) = harness::try_git(&twins[0], arguments);
        let there = main();
        remote.go(&start);
        // (the engine of the other tests finds no `sh` on Windows)
        let git = if hook { harness::git(Vec::new()) } else { engine() };
        let location = git.open(&twins[1]).unwrap();
        let ended = match way {
            "fetch" => git.fetch(&location, &Cancel::new(), None),
            "pull" => git.pull(&location, None),
            _ => git.push(&location, "main", None, None),
        };
        (if by_git { &taken } else { &rejected }).fetch_add(1, Ordering::Relaxed);
        if ended.is_ok() != by_git || main() != there {
            wrong.push(format!("{what}:\n  Git {by_git} {said}\n  engine {ended:?}"));
        }
        judge(&what, &twins, &before, &mut wrong);
        all.lock().unwrap().extend(wrong);
    });
    let (wrong, taken, rejected) = (all.into_inner().unwrap(), taken.into_inner(), rejected.into_inner());
    assert!(taken > 0 && rejected > 0, "{taken} taken, {rejected} rejected");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Cancelled at each of its reports in turn, and ended by a reference that is locked: the list and the history stay sound.
#[test]
fn a_fetch_that_ends_early_keeps_the_list() {
    let _serial = harness::serial();
    side_by_side(routes(), |&route| {
        let scratch = Scratch::new(&format!("shallow_cancel_{route}"));
        let remote = Remote::new(&scratch, "shallow-cancel", route, PLAIN);
        let [_, ours] = twins(&scratch, &remote, PLAIN);
        let before = list_of(&ours);
        remote.moves_on();
        let git = engine();
        let location = git.open(&ours).unwrap();
        let sound = |what: &str| {
            let now = state(&ours);
            assert_eq!(now[1], before, "{route}, {what}");
            assert!(now[2].starts_with("true") && now[3].starts_with("true"), "{route}, {what}: {now:?}");
        };
        let mut cancelled = 0;
        for at in 0..200 {
            let (cancel, seen) = (Cancel::new(), std::cell::Cell::new(0));
            let progress = |_: Progress| {
                if seen.replace(seen.get() + 1) == at {
                    cancel.cancel();
                }
            };
            let ended = git.fetch_with_progress(&location, Some(&progress), &cancel, None);
            sound(&format!("cancelled at report {at}"));
            match ended {
                Err(error) if is_cancelled(&error) => cancelled += 1,
                Err(error) => panic!("{route}, {at}: {error:#}"),
                Ok(()) => break,
            }
        }
        assert!(cancelled > 0, "{route}: it was never cancelled");
        run_git(&ours, &["update-ref", "refs/remotes/origin/main", "main"]);
        let lock = ours.join(".git/refs/remotes/origin/main.lock");
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, "").unwrap();
        assert!(git.fetch(&location, &Cancel::new(), None).is_err(), "{route}: the reference is locked");
        std::fs::remove_file(&lock).unwrap();
        sound("a locked reference");
    });
}

#[test]
fn a_push_from_a_shallow_repository_arrives_whole() {
    let _serial = harness::serial();
    let rows: Vec<_> = routes().iter().flat_map(|route| ["Git", "engine"].map(|who| (*route, who))).collect();
    side_by_side(&rows, |&(route, who)| {
        let scratch = Scratch::new(&format!("shallow_push_{route}_{who}"));
        let remote = Remote::new(&scratch, "shallow-push", route, PLAIN);
        let [_, ours] = twins(&scratch, &remote, PLAIN);
        let before = list_of(&ours);
        let pushed = commit(&ours, "c.txt", FIRST);
        if who == "Git" {
            run_git(&ours, &["push", "--quiet", "origin", "main"]);
        } else {
            let git = engine();
            git.push(&git.open(&ours).unwrap(), "main", None, None).unwrap();
        }
        assert_eq!(run_git(&remote.bare, &["rev-parse", "main"]), pushed, "{route}, {who}");
        for repo in [&remote.bare, &ours] {
            let now = state(repo);
            assert!(now[2].starts_with("true") && now[3].starts_with("true"), "{route}, {who}: {now:?}");
        }
        assert_eq!(list_of(&ours), before, "{route}, {who}");
        assert!(list_of(&remote.bare).starts_with("no list"), "{route}, {who}");
    });
}

/// What the remote has goes out again only where Git sends it again, too (libgit2 patch 85). It has the tips of its branches,
/// and the parents of the pushed commits that can be reached from those: a branch that started from an older commit brings
/// nothing of that commit. The content of a still older commit goes, as with Git. "no tree": the tree of such a parent is not
/// there on this side, so nobody can say what the remote has from it, and that goes as well.
#[test]
fn a_push_sends_what_gits_push_sends() {
    let _serial = harness::serial();
    let cases = [("older content", 1), ("merged branch", 0), ("both", 1), ("many branches", 0), ("no tree", 3)];
    let rows: Vec<_> = routes().iter().flat_map(|route| cases.map(|case| (*route, case))).collect();
    side_by_side(&rows, |&(route, (name, again))| {
        let scratch = Scratch::new(&format!("push_sends_{route}_{}", rows_name(name)));
        let work = scratch.path("work");
        std::fs::create_dir_all(&work).unwrap();
        run_git(&work, &["init", "--quiet", "--initial-branch=main"]);
        let clock = std::cell::Cell::new(1_700_000_000);
        let dated = |arguments: &[&str]| {
            clock.set(clock.get() + 10);
            let date = format!("{} +0000", clock.get());
            let mut command = oracle_command(&work);
            command.args(arguments).env("GIT_AUTHOR_DATE", &date).env("GIT_COMMITTER_DATE", &date);
            let output = command.output().unwrap();
            assert!(output.status.success(), "{arguments:?}: {output:?}");
        };
        let commit = |files: &[(&str, &str)]| {
            for (file, text) in files {
                let file = work.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, format!("{text}\n").repeat(30)).unwrap();
            }
            run_git(&work, &["add", "-A"]);
            dated(&["commit", "--quiet", "-m", "a commit"]);
        };
        for version in 0..6 {
            commit(&[("a", &format!("a {version}")), ("folder/b", &format!("b {version}"))]);
        }
        run_git(&work, &["branch", "start"]);
        let source = scratch.path("source.git");
        run_git(&work, &["clone", "--quiet", "--bare", "--no-local", ".", source.to_str().unwrap()]);
        let there = run_git(&source, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);

        let merged = |from: &str, files: &[(&str, &str)], ours: bool| {
            let side = format!("side-{}", from.replace('~', "-"));
            run_git(&work, &["switch", "--quiet", "-c", &side, from]);
            commit(files);
            run_git(&work, &["switch", "--quiet", "main"]);
            let strategy = if ours { "ours" } else { "ort" };
            dated(&["merge", "--quiet", "--no-ff", "-s", strategy, "-m", "merge", &side]);
        };
        match name {
            "older content" => commit(&[("a", "a 1")]),
            "both" => {
                commit(&[("more", "more")]);
                merged("start~3", &[("a", "a 0")], true);
            }
            "many branches" => (1..5).for_each(|back| {
                let file = format!("side {back}");
                merged(&format!("start~{back}"), &[(&file, &file)], false);
            }),
            _ => merged("start~3", &[("side", "side")], false),
        }
        if name == "no tree" {
            let tree = run_git(&work, &["rev-parse", "start~3^{tree}"]);
            std::fs::remove_file(work.join(".git/objects").join(&tree[..2]).join(&tree[2..])).unwrap();
        }

        let sent = ["Git", "engine"].map(|who| {
            let bare = served("push-sends");
            run_git(&scratch.dir, &["clone", "--quiet", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
            run_git(&bare, &["remote", "remove", "origin"]);
            if who == "Git" || route == "http" {
                // (the pack is kept as it comes; the engine takes a pack into a folder itself, and so)
                run_git(&bare, &["config", "receive.unpackLimit", "1"]);
            }
            let packs = || -> Vec<PathBuf> {
                let files = std::fs::read_dir(bare.join("objects/pack")).unwrap().map(|file| file.unwrap().path());
                files.filter(|file| file.extension().is_some_and(|end| end == "idx")).collect()
            };
            let before = packs();
            let _ = harness::try_git(&work, &["remote", "remove", "origin"]);
            run_git(&work, &["remote", "add", "origin", &address(&bare, route)]);
            if who == "Git" {
                run_git(&work, &["push", "--quiet", "--no-thin", "origin", "main"]);
            } else {
                let git = engine();
                git.push(&git.open(&work).unwrap(), "main", Some("origin"), None).unwrap();
                run_git(&work, &["branch", "--unset-upstream"]);
            }
            let what = format!("{route}, {name}, {who}");
            assert_eq!(run_git(&bare, &["rev-parse", "main"]), run_git(&work, &["rev-parse", "main"]), "{what}");
            assert_eq!(run_git(&bare, &["fsck", "--full", "--strict"]), "", "{what}");
            let new: Vec<_> = packs().into_iter().filter(|pack| !before.contains(pack)).collect();
            assert_eq!(new.len(), 1, "{what}");
            let listed = run_git(&bare, &["verify-pack", "-v", new[0].to_str().unwrap()]);
            // (an id, its kind, its size and more: not the lines about the lengths of chains)
            let ids = listed.lines().filter_map(|line| line.split_once(' ')).map(|(id, _)| id);
            let mut ids: Vec<String> =
                ids.filter(|id| there.lines().next().unwrap().len() == id.len()).map(String::from).collect();
            ids.sort();
            ids
        });
        assert_eq!(sent[1], sent[0], "{route}, {name}: ours, and Git's");
        let twice = sent[1].iter().filter(|id| there.lines().any(|known| known == *id)).count();
        assert_eq!(twice, again, "{route}, {name}");
    });
}

#[test]
fn a_clone_of_a_shallow_repository_is_shallow() {
    let _serial = harness::serial();
    let formats = [("SHA-1", PLAIN), ("SHA-256", &["--object-format=sha256"])];
    let rows: Vec<_> = routes().iter().flat_map(|route| formats.map(|format| (*route, format))).collect();
    side_by_side(&rows, |&(route, (format, options))| {
        let scratch = Scratch::new(&format!("shallow_clone_{route}_{format}"));
        let full = Remote::new(&scratch, "shallow-full", "folder", options);
        let bare = served("shallow-source");
        let clone = ["clone", "--quiet", "--bare", "--depth=2", "--no-single-branch"];
        run_git(&scratch.dir, &[&clone[..], &[&full.file(), bare.to_str().unwrap()]].concat());
        let source = address(&bare, route);
        let (theirs, ours) = (scratch.path("theirs"), scratch.path("ours"));
        run_git(&scratch.dir, &["clone", "--quiet", &source, theirs.to_str().unwrap()]);
        let cloned = engine().clone_repository(&source, &ours, &Cancel::new(), None);
        if route == "http" {
            // libgit2's smart transports do not read the list a shallow server sends: refused, and nothing is left
            assert!(cloned.is_err() && !ours.exists(), "{cloned:?}");
            return;
        }
        cloned.unwrap_or_else(|error| panic!("{route}, {format}: {error:#}"));
        let same = |when: &str| {
            let [mut theirs, mut ours] = [&theirs, &ours].map(|repo| state(repo));
            for state in [&mut theirs, &mut ours] {
                // (Git writes the list in the order of the names)
                let mut lines: Vec<&str> = state[1].lines().collect();
                lines.sort_unstable();
                state[1] = lines.join("\n");
            }
            assert!(theirs[3].starts_with("true") && theirs[1].contains('\n'), "{route}, {format}: {theirs:?}");
            assert_eq!(ours, theirs, "{route}, {format}, {when}");
        };
        same("cloned");
        // the source moves on, and the clone follows it
        let work = scratch.path("source-shallow-full");
        run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), &format!("{}:refs/heads/main", full.next)]);
        run_git(&theirs, &["fetch", "--quiet"]);
        let git = engine();
        git.fetch(&git.open(&ours).unwrap(), &Cancel::new(), None).unwrap();
        assert_eq!(run_git(&ours, &["rev-parse", "origin/main"]), full.next, "{route}, {format}");
        same("fetched");
    });
}

/// References whose history begins after what is here are left out, as with Git, and the person is told which.
#[test]
fn a_fetch_from_a_shallow_folder_does_not_cut_a_full_history_off() {
    let _serial = harness::serial();
    let scratch = Scratch::new("shallow_source");
    let remote = Remote::new(&scratch, "shallow-update", "folder", PLAIN);
    let ours = scratch.path("ours");
    // (by its `file://` address: a clone of a folder takes also the objects that no reference names)
    run_git(&scratch.dir, &["clone", "--quiet", &remote.file(), ours.to_str().unwrap()]);
    run_git(&remote.bare, &["update-ref", "refs/heads/main", &remote.next]);
    let source = scratch.path("source.git");
    let clone = ["clone", "--quiet", "--bare", "--depth=1", &remote.file(), source.to_str().unwrap()];
    run_git(&scratch.dir, &clone);
    run_git(&ours, &["remote", "set-url", "origin", source.to_str().unwrap()]);
    let before = state(&ours);
    let refused = |when: &str| {
        let git = engine();
        let said = git.fetch_noticing(&git.open(&ours).unwrap(), None, &Cancel::new(), None).unwrap();
        assert!(
            said.len() == 1 && said[0].contains("only recent history") && said[0].contains(": refs/heads/main"),
            "{said:?}"
        );
        assert_eq!(state(&ours), before, "{when}");
    };
    refused("first");
    // Git's own leaves the objects of the rejected commit here, without its parents: that it is here is not enough
    let by_git = oracle_command(&ours).arg("fetch").output().unwrap();
    assert!(String::from_utf8_lossy(&by_git.stderr).contains("shallow"), "{by_git:?}");
    assert_eq!(state(&ours), before, "Git");
    assert!(harness::try_git(&ours, &["cat-file", "-e", &remote.next]).0, "the commit is not here");
    refused("after Git's");
}

/// The source's `main` and the tag `vcut` lead to a commit at which its history is cut off, and that is after what is here;
/// `fine` and `vfine` go on from what is here. With every kind of rule the first two are left out and stay as they were, a prune
/// included, and the others come.
#[test]
fn a_fetch_from_a_cut_off_folder_brings_the_rest() {
    let _serial = harness::serial();
    let scratch = Scratch::new("shallow_rest");
    let remote = Remote::new(&scratch, "shallow-rest", "folder", PLAIN);
    let base = scratch.path("base");
    run_git(&scratch.dir, &["clone", "--quiet", &remote.file(), base.to_str().unwrap()]);
    run_git(&base, &["update-ref", "refs/remotes/origin/gone", "HEAD"]);
    let start = run_git(&base, &["rev-parse", "main"]);
    let work = scratch.path("work");
    run_git(&scratch.dir, &["clone", "--quiet", &remote.file(), work.to_str().unwrap()]);
    let commits = |names: &[&str]| -> Vec<String> { names.iter().map(|name| commit(&work, name, FIRST)).collect() };
    let cut = commits(&["m1", "m2", "m3"])[1].clone();
    run_git(&work, &["tag", "-a", "-m", "x", "vcut", "main"]);
    run_git(&work, &["switch", "--quiet", "-c", "fine", start.trim()]);
    commits(&["f1"]);
    run_git(&work, &["tag", "vfine"]);
    let source = scratch.path("source.git");
    run_git(&scratch.dir, &["clone", "--quiet", "--bare", work.to_str().unwrap(), source.to_str().unwrap()]);
    run_git(&source, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    std::fs::write(source.join("shallow"), format!("{}\n", cut.trim())).unwrap();

    // (with every object of this repository, and none of the source's)
    let made = scratch.path("made");
    std::fs::create_dir_all(&made).unwrap();
    run_git(&made, &["clone", "--quiet", "--mirror", base.to_str().unwrap(), ".git"]);
    run_git(&made.join(".git"), &["config", "core.bare", "false"]);
    run_git(&made, &["reset", "--quiet", "--hard"]);
    run_git(&made, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
    for key in ["remote.origin", "branch.main"] {
        let _ = harness::try_git(&made, &["config", "--remove-section", key]);
    }
    let copy = |name: &str, url: &str, settings: &str| {
        let tree = scratch.path(name);
        remove_all(&tree);
        copy_all(&made, &tree);
        let config = std::fs::read_to_string(tree.join(".git/config")).unwrap();
        let settings = format!("{config}[remote \"origin\"]\n\turl = {url}\n{settings}");
        std::fs::write(tree.join(".git/config"), settings).unwrap();
        tree
    };
    let look = |folder: &Path| {
        let head = std::fs::read_to_string(folder.join(".git/FETCH_HEAD")).unwrap_or_default();
        [
            run_git(folder, &["for-each-ref", "--format=%(refname) %(symref) %(objectname)"]),
            head,
            folder.join(".git/shallow").exists().to_string(),
            run_git(folder, &["fsck", "--no-dangling", "--no-progress"]),
        ]
    };
    let (all, main) = ("+refs/heads/*:refs/remotes/origin/*", "+refs/heads/main:refs/remotes/origin/main");
    let fine = "+refs/heads/fine:refs/remotes/origin/fine";
    let followed = "[branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n";
    let folder = source.to_str().unwrap().replace('\\', "/");
    let (all_wrong, brought) = (Mutex::new(Vec::new()), AtomicUsize::new(0));
    let mut rows = Vec::new();
    for url in [folder.clone(), address(&source, "file")] {
        for rules in [
            &[all][..],
            &[main],
            &[main, fine],
            &[fine],
            &["refs/heads/main"],
            &["refs/heads/main", fine],
            &[],
            &[all, "^refs/heads/main"],
            &[all, "^refs/heads/fine"],
        ] {
            for tags in ["", "\ttagOpt = --no-tags\n", "\ttagOpt = --tags\n"] {
                for (prune, follows) in [("", followed), ("\tprune = true\n", followed), ("\tprune = true\n", "")] {
                    rows.push((url.clone(), rules.to_vec(), tags, prune, follows));
                }
            }
        }
    }
    let numbered: Vec<_> = rows.iter().enumerate().collect();
    side_by_side(&numbered, |(number, (url, rules, tags, prune, follows))| {
        let mut wrong = Vec::new();
        let case = format!("{url} {rules:?} {tags:?} {prune:?} follows {}", !follows.is_empty());
        let rules: String = rules.iter().map(|rule| format!("\tfetch = {rule}\n")).collect();
        let settings = format!("{rules}{tags}{prune}{follows}");
        let [theirs, ours] = ["theirs", "ours"].map(|name| copy(&format!("{name}-{number}"), url, &settings));
        let before = look(&theirs);
        let (went, said) = harness::try_git(&theirs, &["fetch", "--quiet", "--atomic"]);
        assert!(went, "{case}: {said}");
        let git = engine();
        let done = git.fetch_noticing(&git.open(&ours).unwrap(), None, &Cancel::new(), None);
        let (theirs, ours) = (look(&theirs), look(&ours));
        brought.fetch_add(usize::from(theirs[0].contains("fine")), Ordering::Relaxed);
        let main_of = |state: &[String; 4]| {
            state[0].lines().find(|line| line.starts_with("refs/remotes/origin/main ")).map(String::from)
        };
        assert_eq!(main_of(&theirs), main_of(&before), "{case}: Git");
        if done.is_err() || ours != theirs {
            wrong.push(format!("{case}: {done:?}\n{ours:#?}\nin Git {theirs:#?}"));
        }
        // (what Git warns of, each once and by its name on the remote)
        let notice = done.unwrap_or_default().join("\n");
        for (name, shown) in [("main", "refs/heads/main"), ("vcut", "refs/tags/vcut")] {
            let warned = said.lines().any(|line| line.starts_with("warning: rejected") && line.contains(name));
            if notice.contains(shown) != warned {
                wrong.push(format!("{case}: {notice:?}, in Git {said}"));
            }
        }
        for name in ["theirs", "ours"] {
            remove_all(&scratch.path(&format!("{name}-{number}")));
        }
        all_wrong.lock().unwrap().extend(wrong);
    });
    let (wrong, brought) = (all_wrong.into_inner().unwrap(), brought.into_inner());
    println!("EVIDENCE|{brought} of 162 brought what goes on from here");
    assert!(brought > 60, "{brought}");
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n\n"));

    // a pull that needs what is left out
    let [theirs, ours] = ["theirs", "ours"].map(|name| copy(name, &folder, &format!("\tfetch = {all}\n{followed}")));
    let (went, said) = harness::try_git(&theirs, &["pull", "--quiet", "--ff-only"]);
    assert!(!went && said.contains("no such ref was fetched"), "{said}");
    let git = engine();
    let error = format!("{:#}", git.pull(&git.open(&ours).unwrap(), None).unwrap_err());
    assert!(error.contains("'refs/heads/main' was not fetched") && error.contains("only recent history"), "{error}");
    assert_eq!(look(&ours), look(&theirs));
    // a known difference: a reference two rules store stops Git's fetch, with no reference changed. Here it is left out.
    let twice = format!("\tfetch = {all}\n\tfetch = +refs/heads/main:refs/remotes/origin/twice\n");
    let [theirs, ours] = ["theirs", "ours"].map(|name| copy(name, &folder, &twice));
    let before = look(&theirs)[0].clone();
    assert!(!harness::try_git(&theirs, &["fetch", "--quiet"]).0 && look(&theirs)[0] == before);
    git.fetch(&git.open(&ours).unwrap(), &Cancel::new(), None).unwrap();
    let now = look(&ours);
    assert!(now[0].contains("refs/remotes/origin/fine") && !now[0].contains("twice") && now[2] == "false", "{now:?}");
}

/// A submodule that is shallow and whose address is a folder: its update fetches the recorded commit.
#[test]
fn a_shallow_submodule_keeps_its_list() {
    let _serial = harness::serial();
    let scratch = Scratch::new("shallow_submodule");
    let remote = Remote::new(&scratch, "shallow-submodule", "folder", PLAIN);
    let ours = scratch.work("ours");
    let clone = ["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", "--depth=1", &remote.file(), "sub"];
    run_git(&ours, &clone);
    run_git(&ours, &["config", "-f", ".gitmodules", "submodule.sub.url", &remote.address]);
    run_git(&ours, &["config", "submodule.sub.url", &remote.address]);
    let sub = ours.join("sub");
    run_git(&sub, &["remote", "set-url", "origin", &remote.address]);
    // (an update fetches from a folder only then, as with Git: tests/native_submodule_transport.rs)
    run_git(&sub, &["config", "protocol.file.allow", "always"]);
    let before = list_of(&sub);
    assert_eq!(before.lines().count(), 1, "{before}");
    run_git(&ours, &["add", "-A"]);
    run_git(&ours, &["update-index", "--cacheinfo", &format!("160000,{},sub", remote.next)]);
    run_git(&ours, &["commit", "--quiet", "-m", "sub"]);
    remote.moves_on();
    let git = engine();
    let location = git.open(&ours).unwrap();
    git.check_out_recorded_submodules(&location, &["sub".to_string()], None, &Cancel::new()).unwrap();
    assert_eq!(run_git(&sub, &["rev-parse", "HEAD"]), remote.next);
    let now = state(&sub);
    assert_eq!(now[1], before);
    assert!(now[2].starts_with("true") && now[3].starts_with("true"), "{now:?}");
}

/// The same with SHA-256 names, where a test does not name the format itself.
#[test]
fn with_sha256_names() {
    let _serial = harness::serial();
    // (submodules are still refused there)
    harness::again_with_sha256_names(&["a_shallow_submodule_keeps_its_list"]);
}

/// A server with a shortened history sends its list before the references, which libgit2 does not read. Git rejects such an
/// update of a whole repository; the engine must not make its history look damaged.
#[test]
fn a_fetch_from_a_shallow_server_does_not_cut_a_full_history_off() {
    if !harness::enabled() {
        println!("not run: {} is not set", harness::GATE);
        return;
    }
    let _serial = harness::serial();
    let scratch = Scratch::new("shallow_server");
    let remote = Remote::new(&scratch, "shallow-behind", "folder", PLAIN);
    let ours = scratch.path("ours");
    run_git(&scratch.dir, &["clone", "--quiet", &remote.file(), ours.to_str().unwrap()]);
    run_git(&remote.bare, &["update-ref", "refs/heads/main", &remote.next]);
    let source = init().servers.http.bare("shallow-server");
    remove_all(&source);
    let clone = ["clone", "--quiet", "--bare", "--depth=1", &remote.file(), source.to_str().unwrap()];
    run_git(&scratch.dir, &clone);
    run_git(&ours, &["remote", "set-url", "origin", &address(&source, "http")]);
    let before = state(&ours);
    for time in ["first", "again"] {
        let git = engine();
        let ended = git.fetch(&git.open(&ours).unwrap(), &Cancel::new(), None);
        assert_eq!(state(&ours), before, "{time}: {ended:?}");
        assert!(ended.is_err(), "{time}");
    }
}
