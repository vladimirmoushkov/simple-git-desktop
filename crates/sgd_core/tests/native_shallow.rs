//! Shallow repositories (`git clone --depth`), beside Git. `.git/shallow` lists the commits their history begins at; without it
//! the history looks damaged, because those commits name parents that are not there. No fetch, pull or push may lose it, and a
//! clone of a shallow repository takes it over.
//!
//! The folder and `file://` always run; http and SSH need `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.

#[path = "native_transport/harness.rs"]
mod harness;

use harness::{Scratch, engine_variables, init, oracle_command, remove_all, run_git};
use sgd_core::{Cancel, Git, Progress, is_cancelled};
use std::path::{Path, PathBuf};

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
    bare: PathBuf,
    address: String,
    older: String,
    next: String,
}

impl Remote {
    fn new(scratch: &Scratch, name: &str, route: &str, format: &[&str]) -> Remote {
        let work = scratch.path(&format!("source-{name}"));
        std::fs::create_dir_all(&work).unwrap();
        run_git(&work, &[&["init", "--quiet", "--initial-branch=main"], format].concat());
        commit(&work, "a.txt", FIRST);
        run_git(&work, &["branch", "second"]);
        let older = commit(&work, "a.txt", "other\n");
        commit(&work, "a.txt", "third\n");
        run_git(&work, &["switch", "--quiet", "second"]);
        commit(&work, "b.txt", "second\n");
        commit(&work, "b.txt", "second again\n");
        run_git(&work, &["switch", "--quiet", "main"]);
        let server = &init().servers.http;
        let bare = server.bare(name);
        remove_all(&bare);
        run_git(&work, &["clone", "--quiet", "--bare", ".", bare.to_str().unwrap()]);
        run_git(&bare, &["remote", "remove", "origin"]);
        commit(&work, "a.txt", FIRST);
        let next = commit(&work, "more.txt", "more\n");
        run_git(&work, &["push", "--quiet", bare.to_str().unwrap(), "main:refs/later/next"]);
        run_git(&bare, &["update-ref", "-d", "refs/later/next"]);
        let address = address(&bare, route);
        Remote { bare, address, older, next }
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

fn address(bare: &Path, route: &str) -> String {
    match route {
        "folder" => bare.display().to_string(),
        "file" => format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, bare.display()).replace('\\', "/"),
        _ => format!("http://127.0.0.1:{}/{}", init().servers.http.port, bare.file_name().unwrap().to_str().unwrap()),
    }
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
    ["theirs", "ours"].map(|name| {
        let to = scratch.path(name);
        let clone = [&["clone", "--quiet", "--depth=1", "--no-single-branch"], options].concat();
        run_git(&scratch.dir, &[clone, vec![&remote.file(), to.to_str().unwrap()]].concat());
        run_git(&to, &["remote", "set-url", "origin", &remote.address]);
        assert_eq!(list_of(&to).lines().count(), 2);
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
    let mut wrong = Vec::new();
    let formats: [(&str, &[&str], &[&str]); 3] = [
        ("SHA-1", PLAIN, PLAIN),
        ("SHA-256", &["--object-format=sha256"], PLAIN),
        ("reftable", PLAIN, &["--ref-format=reftable"]),
    ];
    for (route, (format, remote_format, options)) in
        routes().iter().flat_map(|route| formats.iter().map(move |format| (*route, *format)))
    {
        for way in ["fetch", "prune", "worktree", "pull"] {
            if way != "fetch" && format == "reftable" {
                continue;
            }
            let what = format!("{way}, {route}, {format}");
            let scratch = Scratch::new("shallow_fetch");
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
                continue;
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
                wrong.push(format!("{what}: {error:#}"));
                continue;
            }
            judge(&what, &twins, &before, &mut wrong);
            // (again, with nothing new)
            git.fetch(&location, &Cancel::new(), None).unwrap();
            run_git(&places[0], &["fetch", "--quiet"]);
            judge(&format!("{what}, twice"), &twins, &before, &mut wrong);
        }
    }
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
    let (mut wrong, mut taken, mut rejected) = (Vec::new(), 0, 0);
    let ways = [("fetch", false), ("fetch", true), ("pull", false), ("pull", true), ("push", false)];
    // (with SHA-256 names one route is enough: the question is the same)
    for route in &routes()[..if harness::id_digits() == 64 { 1 } else { routes().len() }] {
        for (way, hook) in ways {
            for (force, how) in ["+", ""].iter().flat_map(|force| MOVES.map(|how| (*force, how))) {
                // (a folder and its `file://` address take the same way through the engine)
                if (way == "push" && force == "+") || (hook && route == &"file") {
                    continue;
                }
                let what = format!("{way}, {route}, hook {hook}, '{force}', {how}");
                let scratch = Scratch::new("shallow_moves");
                let remote = Remote::new(&scratch, "shallow-moves", route, PLAIN);
                let twins = twins(&scratch, &remote, PLAIN);
                remote.moved(how, &twins);
                let before = list_of(&twins[1]);
                for twin in &twins {
                    let spec = format!("{force}refs/heads/*:refs/remotes/origin/*");
                    run_git(twin, &["config", "remote.origin.fetch", &spec]);
                    if hook {
                        std::fs::create_dir_all(twin.join(".git/hooks")).unwrap();
                        harness::write_hook(
                            &twin.join(".git"),
                            "reference-transaction",
                            "#!/bin/sh\ncat > /dev/null\n",
                        );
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
                if by_git {
                    taken += 1
                } else {
                    rejected += 1
                }
                if ended.is_ok() != by_git || main() != there {
                    wrong.push(format!("{what}:\n  Git {by_git} {said}\n  engine {ended:?}"));
                }
                judge(&what, &twins, &before, &mut wrong);
            }
        }
    }
    assert!(taken > 0 && rejected > 0, "{taken} taken, {rejected} rejected");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Cancelled at each of its reports in turn, and ended by a reference that is locked: the list and the history stay sound.
#[test]
fn a_fetch_that_ends_early_keeps_the_list() {
    let _serial = harness::serial();
    for route in routes() {
        let scratch = Scratch::new("shallow_cancel");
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
    }
}

#[test]
fn a_push_from_a_shallow_repository_arrives_whole() {
    let _serial = harness::serial();
    for route in routes() {
        for who in ["Git", "engine"] {
            let scratch = Scratch::new("shallow_push");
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
        }
    }
}

/// What the remote has goes out again only where Git sends it again, too (libgit2 patch 85). It has the tips of its branches,
/// and the parents of the pushed commits that can be reached from those: a branch that started from an older commit brings
/// nothing of that commit. The content of a still older commit goes, as with Git. "no tree": the tree of such a parent is not
/// there on this side, so nobody can say what the remote has from it, and that goes as well.
#[test]
fn a_push_sends_what_gits_push_sends() {
    let _serial = harness::serial();
    let cases = [("older content", 1), ("merged branch", 0), ("both", 1), ("many branches", 0), ("no tree", 3)];
    for route in routes() {
        for (name, again) in cases {
            let scratch = Scratch::new("push_sends");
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
                let bare = init().servers.http.bare("push-sends");
                remove_all(&bare);
                run_git(
                    &scratch.dir,
                    &["clone", "--quiet", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()],
                );
                run_git(&bare, &["remote", "remove", "origin"]);
                if who == "Git" || *route == "http" {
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
        }
    }
}

#[test]
fn a_clone_of_a_shallow_repository_is_shallow() {
    let _serial = harness::serial();
    for route in routes() {
        for (format, options) in [("SHA-1", PLAIN), ("SHA-256", &["--object-format=sha256"])] {
            let scratch = Scratch::new("shallow_clone");
            let full = Remote::new(&scratch, "shallow-full", "folder", options);
            let bare = init().servers.http.bare("shallow-source");
            remove_all(&bare);
            let clone = ["clone", "--quiet", "--bare", "--depth=2", "--no-single-branch"];
            run_git(&scratch.dir, &[&clone[..], &[&full.file(), bare.to_str().unwrap()]].concat());
            let source = address(&bare, route);
            let (theirs, ours) = (scratch.path("theirs"), scratch.path("ours"));
            run_git(&scratch.dir, &["clone", "--quiet", &source, theirs.to_str().unwrap()]);
            let cloned = engine().clone_repository(&source, &ours, &Cancel::new(), None);
            if *route == "http" {
                // libgit2's smart transports do not read the list a shallow server sends: refused, and nothing is left
                assert!(cloned.is_err() && !ours.exists(), "{cloned:?}");
                continue;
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
        }
    }
}

/// Git rejects references whose history begins after what is here; the engine refuses the fetch, and changes nothing either.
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
        let error = git.fetch(&git.open(&ours).unwrap(), &Cancel::new(), None).unwrap_err();
        assert!(format!("{error:#}").contains("shallow update not allowed"), "{when}: {error:#}");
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
