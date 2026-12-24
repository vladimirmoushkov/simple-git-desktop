//! A fetch leaves a reference alone that already is what the remote has, as Git does: it
//! takes no lock for it, so somebody else's lock is not in the way, writes nothing and adds nothing to its reflog. Each
//! case is run by Git in one clone and by the engine in the other: the Fetch button beside `git fetch --atomic`, the fetch
//! inside a pull beside `git fetch`, each with and without a `reference-transaction` hook (another way through the engine).

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const MANY: usize = 20_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Way {
    /// The fetch inside a pull; otherwise the Fetch.
    pull: bool,
    hook: bool,
}

const WAYS: [Way; 4] = [
    Way { pull: false, hook: false },
    Way { pull: false, hook: true },
    Way { pull: true, hook: false },
    Way { pull: true, hook: true },
];

fn native() -> Git {
    common::git_executable();
    common::native(vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())])
}

fn git_fetches(clone: &Path, way: Way) -> Result<(), String> {
    let args: &[&str] = if way.pull { &["fetch", "--quiet"] } else { &["fetch", "--quiet", "--atomic"] };
    let output = common::command().current_dir(clone).args(args).env("LC_ALL", "C").output().expect("run Git");
    if output.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&output.stderr).into_owned()) }
}

fn engine_fetches(clone: &Path, way: Way) -> Result<(), String> {
    let git = native();
    let location = git.open(clone).expect("open the clone");
    match way.pull {
        true => git.pull_with_progress(&location, None, &Cancel::new(), None).map(|_| ()),
        false => git.fetch(&location, &Cancel::new(), None).map(|_| ()),
    }
    .map_err(|error| format!("{error:#}"))
}

struct Twins {
    server: PathBuf,
    git: PathBuf,
    ours: PathBuf,
    /// (kept until the case is dropped)
    _sandbox: Sandbox,
}

/// A server with `main`, `more` branches and tags (half each) and two clones that prune and that have everything.
fn twins(name: &str, way: Way, more: usize, prepare: impl Fn(&Path)) -> Twins {
    let sandbox = Sandbox::new(&format!("unchanged_{name}_{}{}", u8::from(way.pull), u8::from(way.hook)));
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    run(&server, &["branch", "topic/a"]);
    run(&server, &["branch", "topic/b"]);
    if more > 0 {
        let head = run(&server, &["rev-parse", "HEAD"]);
        let mut updates = common::command()
            .current_dir(&server)
            .args(["update-ref", "--stdin"])
            .stdin(Stdio::piped())
            .spawn()
            .expect("run Git");
        let text: String = (0..more)
            .map(|number| {
                let kind = if number % 2 == 0 { "heads" } else { "tags" };
                format!("create refs/{kind}/many/{number:05} {}\n", head.trim())
            })
            .collect();
        updates.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
        assert!(updates.wait().unwrap().success());
        run(&server, &["pack-refs", "--all"]);
    }
    let (git, ours) = (sandbox.path(&["git"]), sandbox.path(&["ours"]));
    for clone in [&git, &ours] {
        run(&sandbox.root, &["clone", "--quiet", "--no-hardlinks", server.to_str().unwrap(), clone.to_str().unwrap()]);
        for (key, value) in
            [("user.name", "Test"), ("user.email", "test@example.com"), ("fetch.prune", "true"), ("gc.auto", "0")]
        {
            run(clone, &["config", key, value]);
        }
        run(clone, &["pack-refs", "--all"]);
    }
    let twins = Twins { server, git, ours, _sandbox: sandbox };
    // these come after the clone: loose references with a reflog
    run(&twins.server, &["branch", "topic/loose"]);
    for clone in [&twins.git, &twins.ours] {
        run(clone, &["fetch", "--quiet"]);
        prepare(clone);
        if way.hook {
            common::write_hook(clone.join(".git/hooks/reference-transaction"), "#!/bin/sh\ncat >/dev/null\nexit 0\n")
                .unwrap();
        }
    }
    twins
}

impl Twins {
    fn moves(&self, branch: &str) {
        let reference = format!("refs/heads/{branch}");
        let head = run(&self.server, &["rev-parse", &reference]);
        let next =
            run(&self.server, &["commit-tree", "-p", head.trim(), "-m", "next", &format!("{}^{{tree}}", head.trim())]);
        run(&self.server, &["update-ref", &reference, next.trim()]);
    }

    fn same_fetch_head(&self, what: &str, way: Way) {
        let head = |clone: &Path| std::fs::read_to_string(clone.join(".git/FETCH_HEAD")).unwrap();
        let (git, ours) = (head(&self.git), head(&self.ours));
        let only: Vec<(&str, &str)> = git.lines().zip(ours.lines()).filter(|(git, ours)| git != ours).take(5).collect();
        assert!(git == ours, "{what}, {way:?}: FETCH_HEAD, {} and {} bytes: {only:#?}", git.len(), ours.len());
    }

    /// Both fetch: whether they worked, which must be the same, and then the two must look the same.
    fn fetch(&self, what: &str, way: Way) -> Result<(), (String, String)> {
        let before = state(&self.ours);
        let (git, ours) = (git_fetches(&self.git, way), engine_fetches(&self.ours, way));
        assert_eq!(git.is_ok(), ours.is_ok(), "{what}, {way:?}: Git {git:?}, the engine {ours:?}");
        let after = state(&self.ours);
        assert_eq!(differences(&state(&self.git), &after), Vec::<String>::new(), "{what}, {way:?}");
        match (git, ours) {
            (Err(git), Err(ours)) => {
                if !way.pull {
                    assert_eq!(
                        differences(&before, &after),
                        Vec::<String>::new(),
                        "{what}, {way:?}: nothing is written"
                    );
                }
                self.same_fetch_head(what, way);
                Err((git, ours))
            }
            _ => {
                self.same_fetch_head(what, way);
                Ok(())
            }
        }
    }
}

/// The loose references of the remote and of the tags, their reflogs (without the times), `packed-refs`, and what Git lists.
fn state(clone: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, at: &Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
                continue;
            }
            let shown = |line: &str| match line.split_once('\t') {
                // (the command before the colon is `fetch --atomic` in one and `fetch origin` in the other)
                Some((ids, message)) => format!("{} {}", &ids[..81], message.rsplit(": ").next().unwrap()),
                // (a line without a message: up to the ids)
                None if line.len() > 81 => line[..81].to_string(),
                None => line.to_string(),
            };
            let text: Vec<String> = std::fs::read_to_string(&path).unwrap().lines().map(shown).collect();
            out.insert(path.strip_prefix(base).unwrap().display().to_string().replace('\\', "/"), text.join("\n"));
        }
    }
    let folder = clone.join(".git");
    let mut out = BTreeMap::new();
    for part in ["refs/remotes", "refs/tags", "logs/refs/remotes", "logs/refs/tags"] {
        walk(&folder, &folder.join(part), &mut out);
    }
    for (place, text) in [
        ("packed-refs", std::fs::read_to_string(folder.join("packed-refs")).unwrap_or_default()),
        ("listed", run(clone, &["for-each-ref", "refs/remotes", "refs/tags"])),
    ] {
        for (number, line) in text.lines().enumerate() {
            out.insert(format!("{place} {number}"), line.to_string());
        }
    }
    out
}

fn differences(one: &BTreeMap<String, String>, other: &BTreeMap<String, String>) -> Vec<String> {
    let names: std::collections::BTreeSet<&String> = one.keys().chain(other.keys()).collect();
    names
        .into_iter()
        .filter(|name| one.get(*name) != other.get(*name))
        .map(|name| format!("{name}: {:?}, {:?}", one.get(name), other.get(name)))
        .take(20)
        .collect()
}

#[test]
fn among_many_references_only_the_changed_and_the_deleted_one_are_touched() {
    for way in WAYS {
        let twins = twins("many", way, MANY, |_| {});
        let before = state(&twins.ours);
        assert!(before.len() > 2 * MANY, "{}", before.len());
        twins.fetch("nothing new", way).unwrap();
        assert_eq!(differences(&before, &state(&twins.ours)), Vec::<String>::new());
        twins.moves("many/00500");
        twins.fetch("one changed", way).unwrap();
        run(&twins.server, &["branch", "-D", "many/00700"]);
        twins.fetch("one deleted", way).unwrap();
        assert!(!twins.ours.join(".git/refs/remotes/origin/many/00600").exists(), "still packed only");
    }
}

/// A lock Git left behind, or one somebody holds right now.
#[test]
fn a_foreign_lock_stops_the_fetch_only_where_the_reference_changes() {
    for way in WAYS {
        let lock = |clone: &Path, name: &str| {
            let path = clone.join(format!(".git/refs/remotes/origin/{name}.lock"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        };
        // (one that is packed only, and one that has a file)
        let twins = twins("lock", way, 0, |clone| {
            lock(clone, "topic/a");
            lock(clone, "topic/loose");
        });
        twins.fetch("nothing new", way).unwrap();
        twins.moves("topic/b");
        twins.fetch("another one changed", way).unwrap();
        twins.moves("topic/a");
        let (git, ours) = twins.fetch("the locked one changed", way).unwrap_err();
        assert!(git.contains("topic/a") && ours.contains("topic/a"), "{git}\n{ours}");
        // the fetch of a pull writes the others and then fails; an atomic one writes nothing
        twins.moves("topic/b");
        twins.moves("main");
        run(&twins.server, &["tag", "new"]);
        for clone in [&twins.git, &twins.ours] {
            // (the remote's HEAD is followed all the same)
            run(clone, &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"]);
        }
        let (_, ours) = twins.fetch("the locked one and others changed", way).unwrap_err();
        assert!(ours.contains("topic/a") && !ours.contains("topic/b"), "{ours}");
        let id = |at: &Path, name: &str| run(at, &["rev-parse", name]);
        assert_eq!(id(&twins.ours, "origin/topic/b") == id(&twins.server, "topic/b"), way.pull, "{way:?}");
    }
}

/// A branch `old` that is gone on the server, and a new one `old/new`, or the other way round: without a prune the old
/// one is in the way. Here it is only in `packed-refs`, where no file stops the new one.
#[test]
fn a_new_branch_does_not_go_beside_an_old_one_that_is_in_its_way() {
    for way in WAYS {
        for (old, new) in [("old", "old/new"), ("old/new", "old")] {
            let twins = twins("way", way, 0, |_| {});
            run(&twins.server, &["branch", old]);
            for clone in [&twins.git, &twins.ours] {
                run(clone, &["fetch", "--quiet"]);
                run(clone, &["pack-refs", "--all"]);
                run(clone, &["config", "fetch.prune", "false"]);
            }
            run(&twins.server, &["branch", "-D", old]);
            run(&twins.server, &["branch", new]);
            twins.moves("topic/b");
            let (git, ours) = twins.fetch(&format!("{new} after {old}"), way).unwrap_err();
            assert!(ours.contains(&format!("refs/remotes/origin/{new}")), "{git}\n{ours}");
            for clone in [&twins.git, &twins.ours] {
                run(clone, &["config", "fetch.prune", "true"]);
            }
            // (`--atomic` prunes in the same transaction, where Git still finds the old one in the way)
            let pruned = twins.fetch(&format!("{new} after {old}, with a prune"), way);
            assert_eq!(pruned.is_ok(), way.pull, "{way:?}: {pruned:?}");
        }
    }
}

/// `topic` beside `topic/a`: Git never makes such a pair, an interrupted program or a copied folder does.
#[test]
fn names_in_each_others_way_do_not_matter_while_they_do_not_change() {
    for way in WAYS {
        let twins = twins("clash", way, 0, |clone| {
            let remote = clone.join(".git/refs/remotes/origin");
            let id = std::fs::read_to_string(remote.join("topic/loose")).unwrap();
            run(clone, &["pack-refs", "--all"]);
            run(clone, &["config", "fetch.prune", "false"]);
            let _ = std::fs::remove_dir_all(remote.join("topic"));
            std::fs::write(remote.join("topic"), id).unwrap();
        });
        twins.fetch("nothing new", way).unwrap();
        twins.moves("main");
        twins.fetch("another one changed", way).unwrap();
        twins.moves("topic/a");
        twins.moves("topic/b");
        twins.moves("main");
        twins.fetch("those in the way and another one changed", way).unwrap_err();
    }
}

/// A `*` in the fetch refspec leaves out what is a symbolic reference here as Git leaves it out, also when
/// the remote's value is another one: a remote with a branch `HEAD` does not overwrite `refs/remotes/origin/HEAD`.
#[test]
fn a_symbolic_reference_is_left_out_of_a_fetch_by_pattern() {
    for way in WAYS {
        let twins = twins("symbolic", way, 0, |clone| {
            run(clone, &["symbolic-ref", "refs/remotes/origin/topic/a", "refs/remotes/origin/topic/b"]);
            run(clone, &["symbolic-ref", "refs/remotes/origin/topic/loose", "refs/remotes/origin/nowhere"]);
        });
        twins.fetch("nothing new", way).unwrap();
        run(&twins.server, &["update-ref", "refs/heads/HEAD", "HEAD"]);
        for branch in ["topic/a", "topic/loose", "HEAD", "topic/b"] {
            twins.moves(branch);
        }
        twins.fetch("all changed", way).unwrap();
        for (name, target) in [("topic/a", "topic/b"), ("topic/loose", "nowhere"), ("HEAD", "main")] {
            let kept = std::fs::read_to_string(twins.ours.join(".git/refs/remotes/origin").join(name)).unwrap();
            assert_eq!(kept.trim(), format!("ref: refs/remotes/origin/{target}"), "{way:?}");
        }
    }
}

/// A loose file that is no reference hides the good value in `packed-refs`: the reference is not "unchanged", and Git stops.
#[test]
fn a_damaged_file_over_the_right_packed_value_is_not_taken_for_unchanged() {
    for way in WAYS {
        let twins = twins("damaged", way, 0, |clone| {
            let file = clone.join(".git/refs/remotes/origin/topic/a");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        });
        let git = git_fetches(&twins.git, way);
        let ours = engine_fetches(&twins.ours, way);
        assert!(git.is_err() && ours.is_err(), "{way:?}: Git {git:?}, the engine {ours:?}");
        assert!(ours.unwrap_err().contains("refs/remotes/origin/topic/a"));
        for clone in [&twins.git, &twins.ours] {
            assert_eq!(
                std::fs::read(clone.join(".git/refs/remotes/origin/topic/a")).unwrap(),
                b"",
                "{way:?}: as it was"
            );
        }
    }
}

/// The hook runs after the fetch has read the references and before they are locked: what it moves is not overwritten.
#[test]
fn a_reference_that_moves_between_the_plan_and_the_lock_is_noticed() {
    for pull in [false, true] {
        let way = Way { pull, hook: true };
        let twins = twins("moved", way, 0, |_| {});
        twins.moves("topic/a");
        twins.moves("topic/b");
        for clone in [&twins.git, &twins.ours] {
            let other = run(clone, &["commit-tree", "-m", "other", "HEAD^{tree}"]);
            let hook = format!(
                "#!/bin/sh\nd=\"$(dirname \"$0\")/..\"\ncat >/dev/null\n\
                 if [ \"$1\" = preparing ] && [ ! -f \"$d/moved\" ]; then\n: > \"$d/moved\"\n\
                 echo {} > \"$d/refs/remotes/origin/topic/a\"\nfi\nexit 0\n",
                other.trim()
            );
            common::write_hook(clone.join(".git/hooks/reference-transaction"), &hook).unwrap();
            std::fs::create_dir_all(clone.join(".git/refs/remotes/origin/topic")).unwrap();
        }
        let git = git_fetches(&twins.git, way).unwrap_err();
        let ours = engine_fetches(&twins.ours, way).unwrap_err();
        for (clone, said) in [(&twins.git, &git), (&twins.ours, &ours)] {
            assert!(clone.join(".git/moved").exists(), "the hook ran: {said}");
            assert!(said.contains("but expected"), "{said}");
            assert_eq!(run(clone, &["log", "-1", "--format=%s", "origin/topic/a"]).trim(), "other");
            let others = run(clone, &["log", "-1", "--format=%s", "origin/topic/b"]);
            assert_eq!(
                others.trim(),
                if pull { "next" } else { "one" },
                "only an atomic fetch leaves the others alone"
            );
        }
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
