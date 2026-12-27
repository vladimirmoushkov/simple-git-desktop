//! Very deep folders from a server (`native_deep_folders` has the rest). A branch beside the one that is checked out may be
//! deeper than Git reads: a clone or a fetch of it, with half a megabyte of stack, is whole or refused by name, and so is
//! what is done with the branch afterwards.

#[path = "native_transport/harness.rs"]
mod harness;

use git2::{ObjectType, Oid, Repository};
use harness::{Scratch, engine_variables, init, run_git, try_git};
use sgd_core::Cancel;
use std::path::Path;

const DEEPEST: usize = 2_048;
const REFUSED: &str = "exceeded maximum allowed tree depth";

/// What `job` says on a thread with a small stack.
fn on_a_small_stack<T: Send>(job: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(512 * 1024);
        thread.spawn_scoped(scope, job).unwrap().join().expect("it ended well")
    })
}

/// A commit on `branch`, after `base`, with a file under `depth` folders.
fn deep_branch(bare: &Path, branch: &str, depth: usize, text: &str) {
    let repo = Repository::open(bare).unwrap();
    let odb = repo.odb().unwrap();
    let row = |mode: &str, name: &str, id: Oid| [format!("{mode} {name}\0").as_bytes(), id.as_bytes()].concat();
    let blob = odb.write(ObjectType::Blob, text.as_bytes()).unwrap();
    let mut tree = odb.write(ObjectType::Tree, &row("100644", "f", blob)).unwrap();
    for _ in 0..depth {
        tree = odb.write(ObjectType::Tree, &row("40000", "d", tree)).unwrap();
    }
    let parent = repo.refname_to_id("refs/heads/main").unwrap();
    let who = "T <t@example.com> 1700000000 +0000";
    let commit = format!("tree {tree}\nparent {parent}\nauthor {who}\ncommitter {who}\n\n{text}");
    let id = odb.write(ObjectType::Commit, commit.as_bytes()).unwrap();
    repo.reference(&format!("refs/heads/{branch}"), id, true, "").unwrap();
}

#[test]
fn a_branch_with_very_deep_folders_from_a_server_is_whole_or_refused() {
    if !harness::enabled() {
        return;
    }
    let scratch = Scratch::new("deep_net");
    let (engine, cancel) = (harness::git(engine_variables()), Cancel::new());
    let said = |result: anyhow::Result<()>| result.map_err(|error| format!("{error:#}"));
    for depth in [DEEPEST, DEEPEST + 1, 10_000] {
        let work = scratch.work(&format!("source{depth}"));
        let server = &init().servers.http;
        let name = format!("deep-{depth}.git");
        let bare = server.root.join(&name);
        run_git(&work, &["clone", "--quiet", "--bare", ".", bare.to_str().unwrap()]);
        // (so that this server sends what is deeper)
        run_git(&bare, &["config", "core.maxTreeDepth", "100000"]);
        let address = format!("http://127.0.0.1:{}/{name}", server.port);
        let clone = |to: &Path| {
            on_a_small_stack(|| {
                said(engine.clone_repository_with_progress(&address, to, None, &cancel, None).map(|_| ()))
            })
        };
        // a clone from before the branch, for the fetch
        let early = scratch.path(&format!("early{depth}"));
        clone(&early).unwrap();
        deep_branch(&bare, "deep", depth, "x\n");
        let ids = run_git(&bare, &["rev-parse", "deep"]);

        let late = scratch.path(&format!("late{depth}"));
        let cloned = clone(&late);
        let fetched = on_a_small_stack(|| {
            let place = engine.open(&early).unwrap();
            said(engine.fetch_with_progress(&place, None, &cancel, None).map(|_| ()))
        });
        let theirs = scratch.path(&format!("theirs{depth}"));
        let git = try_git(&scratch.dir, &["clone", "--quiet", &address, theirs.to_str().unwrap()]);
        println!("EVIDENCE|{depth}|clone {cloned:?}|fetch {fetched:?}|Git's clone {git:?}");
        for (what, result, to) in [("clone", &cloned, &late), ("fetch", &fetched, &early)] {
            match result {
                Ok(()) => {
                    assert_eq!(run_git(to, &["rev-parse", "origin/deep"]), ids, "{what} {depth}");
                    // whole: Git finds every object, when it may go so deep
                    run_git(to, &["-c", "core.maxTreeDepth=100000", "fsck", "--connectivity-only"]);
                    let head = run_git(to, &["rev-parse", "HEAD"]);
                    run_git(to, &["branch", "--no-track", "deep", "origin/deep"]);
                    // a merge of the branch is refused by name
                    let merged = on_a_small_stack(|| {
                        let place = engine.open(to).unwrap();
                        assert!(engine.status(&place).unwrap().changes.is_empty());
                        said(engine.merge_branch(&place, "main", &head, "deep", None, &cancel))
                    });
                    println!("EVIDENCE|{depth}|merge after the {what}|{merged:?}");
                    // (the system takes no path of this length, whatever the limit of the trees: that can be the reason, too)
                    let why = merged.unwrap_err();
                    assert!(
                        why.contains(REFUSED) || why.contains("can't merge these branches yet"),
                        "{what} {depth}: {why}"
                    );
                    let after = (run_git(to, &["rev-parse", "HEAD"]), run_git(to, &["status", "--porcelain"]));
                    assert_eq!(after, (head, String::new()), "{what} {depth}: nothing changed");
                }
                Err(why) => {
                    // (Git for Windows, which is the server here, ends while it packs 10,000 folders: its own clone gets nothing then)
                    let is_the_server =
                        cfg!(windows) && !git.0 && why.contains("could not read from remote repository");
                    assert!(depth > DEEPEST && (why.contains(REFUSED) || is_the_server), "{what} {depth}: {why}");
                    assert!(to == &early || !to.exists(), "a clone that is refused leaves nothing");
                }
            }
        }

        if !git.0 {
            println!("EVIDENCE|{depth}|the server sends nothing to Git either");
            continue;
        }

        // the deep branch is the one to check out: no folder of the disk is so deep, so it is refused in any case
        run_git(&bare, &["symbolic-ref", "HEAD", "refs/heads/deep"]);
        let to = scratch.path(&format!("head{depth}"));
        let cloned = clone(&to);
        println!("EVIDENCE|{depth}|clone, checked out|{cloned:?}");
        if depth > DEEPEST {
            // as with Git: all was received, and only the files are not there
            let theirs = scratch.path(&format!("their-head{depth}"));
            let (is_done, why) = try_git(&scratch.dir, &["clone", "--quiet", &address, theirs.to_str().unwrap()]);
            assert!(!is_done && why.contains(REFUSED), "{depth}: {why}");
            assert!(cloned.unwrap_err().contains(REFUSED));
            for clone in [&to, &theirs] {
                assert_eq!(run_git(clone, &["rev-parse", "HEAD"]), ids);
            }
        }
    }
}
