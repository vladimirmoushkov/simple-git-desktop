//! Transport and authentication prototype (lane D): can libgit2, driven through the `git2` crate, replace the Git
//! command line for clone, fetch, push and their authentication? Nothing here changes production code.
//!
//! The build has no TLS and no SSH library: `git2` keeps `main`'s features (`vendored-libgit2` only), so libgit2 itself
//! speaks `file://` and plain paths, and nothing else. `http` and `https` go through the spike in
//! `native_transport/spike.rs` (a custom subtransport over `ureq` and `rustls` with the platform verifier). SSH goes
//! through a custom transport that starts the OpenSSH client (the one test here that starts a process on purpose).
//! What was measured with libgit2's own WinHTTP and libssh2 backends (the `https` and `ssh` features of `git2`, commit
//! 1a57887) is in the lane report, not asserted here any more.
//!
//! The side under test is libgit2 in this process. The harness side (fixtures, the oracle Git, the localhost servers in
//! `native_transport/*.py`) may start processes; `count_launches` shows that the side under test starts none (Windows
//! job-object accounting, see `harness.rs`). Servers listen on 127.0.0.1 only, run in processes of their own and end with
//! this test binary. Nothing here touches the owner's Git configuration, credential stores, SSH keys, agent or
//! known_hosts: HOME and libgit2's search paths point into a private temporary folder, `SSH_AUTH_SOCK` is removed, and
//! every OpenSSH start gets `-F <empty file>`, `IdentityAgent=none` and temporary known-hosts files.
//!
//! Opt-in: set `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1` (the tests need Python 3, OpenSSH, openssl and Git); without it
//! every test prints a skip and returns. Run it on its own: `cargo test -p sgd_core --test native_transport`.
//!
//! Findings that are not assertions of correct behaviour (where libgit2 differs from Git) are printed with
//! `FINDING:` and asserted as they were observed, so a change in libgit2 shows up as a failing test.
//!
//! Windows only for now: the launch counter is a Windows job object (a `/proc` or `ptrace` based counter for Linux and
//! macOS is a follow-up).
#![cfg(windows)]

#[path = "native_transport/harness.rs"]
mod harness;
#[path = "native_transport/spike.rs"]
mod spike;

use git2::build::RepoBuilder;
use git2::{AutotagOption, BranchType, Error, FetchOptions, FetchPrune, PushOptions, RemoteCallbacks, Repository};
use harness::{PASSWORD, Scratch, commit, commit_bulk, count_launches, init, run_git, serial, try_git};
use spike::{Stats, Trust};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// First line of every test: without the opt-in variable the test is skipped, loudly.
macro_rules! gated {
    () => {
        if !harness::enabled() {
            println!("SKIPPED: set {} = 1 to run the transport tests", harness::GATE);
            return;
        }
    };
}

fn url_of(path: &Path) -> String {
    path.to_str().unwrap().to_string()
}

fn file_url(path: &Path) -> String {
    let text = path.to_str().unwrap().replace('\\', "/");
    if text.starts_with('/') { format!("file://{text}") } else { format!("file:///{text}") }
}

fn rev(dir: &Path, name: &str) -> String {
    run_git(dir, &["rev-parse", name])
}

fn refs(dir: &Path) -> String {
    run_git(dir, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

fn sorted_remote_config(dir: &Path) -> Vec<String> {
    let (_, text) = try_git(dir, &["config", "--local", "--list"]);
    let mut lines: Vec<String> =
        text.lines().filter(|l| l.starts_with("remote.") || l.starts_with("branch.")).map(str::to_string).collect();
    lines.sort();
    lines
}

/// The files in `objects/pack` of a repository (libgit2 names its temporary pack `pack_git2_<hex>`, Git `tmp_pack_*`).
fn pack_files(dir: &Path) -> Vec<String> {
    let pack = if dir.join(".git").exists() {
        dir.join(".git").join("objects").join("pack")
    } else {
        dir.join("objects").join("pack")
    };
    let mut names: Vec<String> = std::fs::read_dir(pack)
        .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// Anything in `objects` that is a quarantine of a receive in progress (`incoming-*`).
fn quarantines(bare: &Path) -> Vec<String> {
    std::fs::read_dir(bare.join("objects"))
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.starts_with("incoming"))
                .collect()
        })
        .unwrap_or_default()
}

fn fetch_options<'a>(callbacks: RemoteCallbacks<'a>) -> FetchOptions<'a> {
    let mut options = FetchOptions::new();
    options.remote_callbacks(callbacks);
    options
}

/// The error of a clone or fetch that must have failed (`Repository` has no `Debug`, so `expect_err` cannot be used).
fn failure<T>(result: Result<T, Error>) -> Error {
    match result {
        Ok(_) => panic!("the operation should have failed"),
        Err(error) => error,
    }
}

/// A push result with the statuses the server reported per reference.
type PushOutcome = (Result<(), String>, Vec<(String, Option<String>)>);

// ---- the spike's per-operation state ------------------------------------------------------------------------------

/// Runs `body` with the spike's operation state: `password` answers a 401 (None: nobody to ask), `trust` is the TLS
/// trust. The spike's counters are in `stats`.
fn scoped_with<T>(stats: &Arc<Stats>, trust: Trust, password: Option<&str>, body: impl FnOnce() -> T) -> T {
    spike::register_once();
    let mut operation = spike::Operation::new(trust, stats.clone());
    if let Some(password) = password {
        let password = password.to_string();
        operation = operation.with_credentials(move |_url| Some((harness::USER.to_string(), password.clone())));
    }
    spike::scope(operation, body)
}

/// `scoped_with` for plain HTTP (the trust is not used).
fn scoped<T>(password: Option<&str>, body: impl FnOnce() -> T) -> (T, Arc<Stats>) {
    let stats = Stats::new();
    let value = scoped_with(&stats, Trust::Pinned(Vec::new()), password, body);
    (value, stats)
}

fn fetch_in_scope(
    dest: &Path,
    stats: &Arc<Stats>,
    password: Option<&str>,
    options: Option<FetchOptions<'_>>,
) -> Result<(), Error> {
    scoped_with(stats, Trust::Pinned(Vec::new()), password, || {
        let repo = Repository::open(dest).unwrap();
        let mut remote = repo.find_remote("origin").unwrap();
        let mut options = options;
        remote.fetch::<&str>(&[], options.as_mut(), None)
    })
}

/// One fetch of `dest` over the spike with whatever `configure` adds to the callbacks; checks that it started no process.
fn fetch_attempt<'a>(dest: &Path, phase: &str, configure: impl FnOnce(&mut RemoteCallbacks<'a>)) -> Result<(), Error> {
    let mut callbacks = RemoteCallbacks::new();
    configure(&mut callbacks);
    let stats = Stats::new();
    let (result, launched) = count_launches(|| fetch_in_scope(dest, &stats, None, Some(fetch_options(callbacks))));
    assert_eq!(launched, 0, "{phase}");
    result
}

fn push_in_scope(dest: &Path, stats: &Arc<Stats>, password: Option<&str>, refspecs: &[&str]) -> PushOutcome {
    scoped_with(stats, Trust::Pinned(Vec::new()), password, || push_plain(dest, refspecs))
}

/// A push of `refspecs` to `origin` that collects the per-reference statuses.
fn push_plain(dest: &Path, refspecs: &[&str]) -> PushOutcome {
    let repo = Repository::open(dest).unwrap();
    let mut remote = repo.find_remote("origin").unwrap();
    let statuses = RefCell::new(Vec::new());
    let mut callbacks = RemoteCallbacks::new();
    callbacks.push_update_reference(|name, status| {
        statuses.borrow_mut().push((name.to_string(), status.map(str::to_string)));
        Ok(())
    });
    let mut options = PushOptions::new();
    options.remote_callbacks(callbacks);
    let result = remote.push(refspecs, Some(&mut options)).map_err(|e| e.message().to_string());
    drop(options);
    (result, statuses.into_inner())
}

// =====================================================================================================================
// File remotes (libgit2's local transport; no process, no TLS, no SSH)
// =====================================================================================================================

/// A remote with `main` (two commits), `topic`, tag `v1` (lightweight) and tag `v1-annotated`.
fn file_remote(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let remote = scratch.path("remote.git");
    run_git(&scratch.dir, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let work = scratch.work("seed");
    commit(&work, "b.txt", "b\n", "two");
    run_git(&work, &["branch", "topic"]);
    run_git(&work, &["tag", "v1"]);
    run_git(&work, &["tag", "-a", "-m", "annotated", "v1-annotated"]);
    run_git(&work, &["push", "--quiet", remote.to_str().unwrap(), "main", "topic", "--tags"]);
    (remote, work)
}

#[test]
fn file_remote_clone_fetch_push_prune_tags_tracking_start_no_process() {
    gated!();
    let _serial = serial();
    init();
    let scratch = Scratch::new("file_remote_full");
    let (remote, seed) = file_remote(&scratch);
    let dest = scratch.path("clone");
    let oracle = scratch.path("oracle-clone");
    run_git(&scratch.dir, &["clone", "--quiet", remote.to_str().unwrap(), oracle.to_str().unwrap()]);

    // Clone by plain path. `NoLinks`: libgit2 hardlinks the object files of a local clone by default, Git does so too but
    // the app must not depend on it (a later gc of either side would otherwise act on shared files).
    let (repo, launched) = count_launches(|| {
        RepoBuilder::new().clone_local(git2::build::CloneLocal::NoLinks).clone(&url_of(&remote), &dest).unwrap()
    });
    assert_eq!(launched, 0, "cloning a file remote started a process");
    drop(repo);
    assert_eq!(rev(&dest, "HEAD"), rev(&seed, "main"));
    assert_eq!(rev(&dest, "origin/topic"), rev(&seed, "topic"));
    assert_eq!(run_git(&dest, &["branch", "--show-current"]), "main");
    let tags = run_git(&dest, &["tag", "--list"]);
    assert!(tags.contains("v1") && tags.contains("v1-annotated"), "tags after clone: {tags}");
    // Same refs and the same remote and tracking configuration as Git's own clone.
    assert_eq!(refs(&dest), refs(&oracle));
    assert_eq!(sorted_remote_config(&dest), sorted_remote_config(&oracle));
    println!("clone config (libgit2): {:?}", sorted_remote_config(&dest));

    // Clone by file:// URL.
    let dest2 = scratch.path("clone-url");
    let (_, launched) = count_launches(|| RepoBuilder::new().clone(&file_url(&remote), &dest2).unwrap());
    assert_eq!(launched, 0);
    assert_eq!(rev(&dest2, "HEAD"), rev(&seed, "main"));

    // The remote moves: new commit, a new annotated tag, `topic` deleted, a new branch.
    commit(&seed, "c.txt", "c\n", "three");
    run_git(&seed, &["tag", "-a", "-m", "second", "v2"]);
    run_git(&seed, &["branch", "extra"]);
    run_git(&seed, &["push", "--quiet", remote.to_str().unwrap(), "main", "extra", "--tags"]);
    run_git(&seed, &["push", "--quiet", remote.to_str().unwrap(), "--delete", "topic"]);

    let (_, launched) = count_launches(|| {
        let repo = Repository::open(&dest).unwrap();
        let mut remote = repo.find_remote("origin").unwrap();
        let mut options = FetchOptions::new();
        options.prune(FetchPrune::On).download_tags(AutotagOption::Auto);
        remote.fetch::<&str>(&[], Some(&mut options), None).unwrap();
    });
    assert_eq!(launched, 0, "fetching from a file remote started a process");
    assert_eq!(rev(&dest, "origin/main"), rev(&seed, "main"));
    assert!(
        !try_git(&dest, &["rev-parse", "--verify", "--quiet", "refs/remotes/origin/topic"]).0,
        "pruned branch is still there"
    );
    assert_eq!(rev(&dest, "origin/extra"), rev(&seed, "extra"));
    assert!(run_git(&dest, &["tag", "--list"]).contains("v2"), "the new tag was not fetched");
    // Git agrees with the result.
    run_git(&oracle, &["fetch", "--quiet", "--prune", "origin"]);
    assert_eq!(
        run_git(&dest, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/remotes", "refs/tags"]),
        run_git(&oracle, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/remotes", "refs/tags"])
    );

    // Push: a local commit goes to the remote; a deletion goes too.
    run_git(&dest, &["merge", "--quiet", "--ff-only", "origin/main"]);
    let local_tip = commit(&dest, "d.txt", "d\n", "four");
    let before_push = rev(&dest, "origin/main");
    let (outcome, launched) =
        count_launches(|| push_plain(&dest, &["refs/heads/main:refs/heads/main", ":refs/heads/extra"]));
    assert_eq!(launched, 0, "pushing to a file remote started a process (local upload-pack/receive-pack)");
    assert!(outcome.0.is_ok() && outcome.1.iter().all(|(_, status)| status.is_none()), "{outcome:?}");
    assert_eq!(rev(&remote, "main"), local_tip);
    assert!(
        !try_git(&remote, &["rev-parse", "--verify", "--quiet", "refs/heads/extra"]).0,
        "the deletion was not pushed"
    );
    // After an accepted push libgit2 moves the remote-tracking ref itself (`git_remote_update_tips` at the end of
    // `git_remote_push`), as Git does.
    assert_ne!(before_push, local_tip);
    assert_eq!(rev(&dest, "origin/main"), local_tip, "libgit2 did not move origin/main after the push");
    run_git(&oracle, &["fetch", "--quiet", "origin"]);
    run_git(&oracle, &["merge", "--quiet", "--ff-only", "origin/main"]);
    let oracle_tip = commit(&oracle, "o.txt", "o\n", "oracle five");
    run_git(&oracle, &["push", "--quiet", "origin", "main"]);
    assert_eq!(rev(&oracle, "origin/main"), oracle_tip, "Git moves origin/main after a push");

    // Tracking configuration: `Branch::set_upstream` writes what `git branch --set-upstream-to` writes.
    run_git(&dest, &["branch", "feature-native", "origin/main"]);
    run_git(&dest, &["branch", "feature-git", "origin/main"]);
    run_git(&dest, &["branch", "--unset-upstream", "feature-native"]);
    run_git(&dest, &["branch", "--unset-upstream", "feature-git"]);
    {
        let repo = Repository::open(&dest).unwrap();
        let mut branch = repo.find_branch("feature-native", BranchType::Local).unwrap();
        branch.set_upstream(Some("origin/main")).expect("set_upstream");
    }
    run_git(&dest, &["branch", "--set-upstream-to=origin/main", "feature-git"]);
    let tracking = |branch: &str| -> Vec<String> {
        let (_, text) = try_git(&dest, &["config", "--get-regexp", &format!("^branch\\.{branch}\\.")]);
        text.lines().map(|l| l.replace(branch, "<branch>")).collect()
    };
    let (native, git) = (tracking("feature-native"), tracking("feature-git"));
    assert_eq!(native.len(), 2, "{native:?}");
    assert_eq!(native, git, "set_upstream does not write what git branch --set-upstream-to writes");
}

/// What Git allows when it pushes to a local repository, and what libgit2's local transport does with the same push.
/// Item 8 of the G1 review: libgit2 refuses every push into a non-bare repository ("local push doesn't (yet) support
/// pushing to non-bare repos"), where Git allows a push to a branch that is not checked out, a new branch and a
/// deletion (and, when the target says so, an update of the checked-out branch). libgit2 also runs no hook of a bare
/// target. The table is printed as `MATRIX` lines for the owner's decision; Git's and libgit2's answers are asserted.
#[test]
fn file_remote_push_to_local_repositories_git_versus_libgit2() {
    gated!();
    let _serial = serial();
    init();
    let scratch = Scratch::new("file_remote_matrix");
    struct Case {
        name: &'static str,
        bare: bool,
        config: &'static [(&'static str, &'static str)],
        hook: bool,
        refspec: &'static str,
        /// Git's expected answer: does the push succeed.
        git_ok: bool,
    }
    let cases = [
        Case {
            name: "non-bare: update the checked-out branch (default)",
            bare: false,
            config: &[],
            hook: false,
            refspec: "refs/heads/main:refs/heads/main",
            git_ok: false,
        },
        Case {
            name: "non-bare: update another branch",
            bare: false,
            config: &[],
            hook: false,
            refspec: "refs/heads/main:refs/heads/side",
            git_ok: true,
        },
        Case {
            name: "non-bare: create a branch",
            bare: false,
            config: &[],
            hook: false,
            refspec: "refs/heads/main:refs/heads/created",
            git_ok: true,
        },
        Case {
            name: "non-bare: delete another branch",
            bare: false,
            config: &[],
            hook: false,
            refspec: ":refs/heads/side",
            git_ok: true,
        },
        Case {
            name: "non-bare, denyCurrentBranch=updateInstead: update the checked-out branch",
            bare: false,
            config: &[("receive.denyCurrentBranch", "updateInstead")],
            hook: false,
            refspec: "refs/heads/main:refs/heads/main",
            git_ok: true,
        },
        Case {
            name: "non-bare, denyCurrentBranch=ignore: update the checked-out branch",
            bare: false,
            config: &[("receive.denyCurrentBranch", "ignore")],
            hook: false,
            refspec: "refs/heads/main:refs/heads/main",
            git_ok: true,
        },
        Case {
            name: "bare with a rejecting pre-receive hook",
            bare: true,
            config: &[],
            hook: true,
            refspec: "refs/heads/main:refs/heads/main",
            git_ok: false,
        },
        Case {
            name: "bare without a hook (control)",
            bare: true,
            config: &[],
            hook: false,
            refspec: "refs/heads/main:refs/heads/main",
            git_ok: true,
        },
    ];
    let build = |tag: &str, case: &Case| -> (PathBuf, PathBuf) {
        let target = if case.bare {
            let target = scratch.path(&format!("{tag}.git"));
            run_git(&scratch.dir, &["init", "--quiet", "--bare", "--initial-branch=main", target.to_str().unwrap()]);
            let seed = scratch.work(&format!("{tag}-seed"));
            run_git(&seed, &["branch", "side"]);
            run_git(&seed, &["push", "--quiet", target.to_str().unwrap(), "main", "side"]);
            target
        } else {
            let target = scratch.work(tag);
            run_git(&target, &["branch", "side"]);
            target
        };
        for (key, value) in case.config {
            run_git(&target, &["config", key, value]);
        }
        let clone = scratch.path(&format!("{tag}-clone"));
        run_git(&scratch.dir, &["clone", "--quiet", target.to_str().unwrap(), clone.to_str().unwrap()]);
        commit(&clone, "x.txt", "x\n", "local");
        if case.hook {
            std::fs::write(
                target.join("hooks").join("pre-receive"),
                "#!/bin/sh\necho 'declined by the test hook' >&2\nexit 1\n",
            )
            .unwrap();
        }
        (target, clone)
    };
    let mut rows = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let (git_target, git_clone) = build(&format!("g{index}"), case);
        let (lg_target, lg_clone) = build(&format!("l{index}"), case);
        let git_before = refs(&git_target);
        let (git_ok, git_text) = try_git(&git_clone, &["push", "origin", case.refspec]);
        let git_moved = refs(&git_target) != git_before;
        assert_eq!(git_ok, case.git_ok, "Git's answer changed for {:?}: {git_text}", case.name);
        assert_eq!(git_ok, git_moved, "{:?}: Git's result and the remote's refs disagree: {git_text}", case.name);
        if case.name.contains("updateInstead") {
            assert!(git_target.join("x.txt").exists(), "updateInstead did not update the work tree");
        }

        let lg_before = refs(&lg_target);
        // The spelling the user gives: a branch on a fresh clone has the same local refs as Git's clone.
        let (lg_outcome, launched) = count_launches(|| push_plain(&lg_clone, &[case.refspec]));
        assert_eq!(launched, 0);
        let lg_moved = refs(&lg_target) != lg_before;
        let answer = match &lg_outcome.0 {
            Ok(()) => format!("accepted, statuses {:?}, remote refs moved: {lg_moved}", lg_outcome.1),
            Err(message) => format!("refused ({message}), remote refs moved: {lg_moved}"),
        };
        rows.push(format!(
            "MATRIX {:<80} | Git: {} | libgit2: {answer}",
            case.name,
            if git_ok { "allowed" } else { "refused" }
        ));
        if !case.bare {
            assert!(
                lg_outcome.0.as_ref().is_err_and(|m| m.contains("non-bare")) && !lg_moved,
                "libgit2's behaviour for {:?} changed: {lg_outcome:?}; update the report",
                case.name
            );
        }
        if case.hook {
            // The hook of a bare target is not run: the push the hook would decline is accepted.
            assert!(lg_outcome.0.is_ok() && lg_moved, "libgit2 honoured (or failed on) the hook: {lg_outcome:?}");
        } else if case.bare {
            assert!(lg_outcome.0.is_ok() && lg_moved, "{lg_outcome:?}");
        }
    }
    for row in rows {
        println!("{row}");
    }
}

/// Fetch updating several tips with one of them locked: libgit2 applies the others and fails (no `--atomic`). A download
/// followed by a `git2::Transaction` that locks every ref first gives the all-or-nothing outcome for the lock case.
#[test]
fn fetch_with_a_ref_lock_collision_is_partial_in_libgit2_and_atomic_with_a_transaction() {
    gated!();
    let _serial = serial();
    init();
    let scratch = Scratch::new("ref_lock_collision");
    let (remote, seed) = file_remote(&scratch);
    let dest = scratch.path("clone");
    RepoBuilder::new().clone(&url_of(&remote), &dest).unwrap();
    for name in ["a1", "b2", "c3"] {
        run_git(&seed, &["branch", name]);
    }
    commit(&seed, "e.txt", "e\n", "four");
    run_git(&seed, &["push", "--quiet", remote.to_str().unwrap(), "main", "a1", "b2", "c3"]);
    // Branches a1, b2 and c3 all point at the old main; move each so that the fetch has three updates plus main.
    for name in ["a1", "b2", "c3"] {
        run_git(&seed, &["checkout", "--quiet", name]);
        commit(&seed, &format!("{name}.txt"), name, name);
        run_git(&seed, &["push", "--quiet", remote.to_str().unwrap(), name]);
    }
    run_git(&seed, &["checkout", "--quiet", "main"]);
    let before = refs(&dest);

    // A competing writer holds the lock of refs/remotes/origin/b2 (Git would hold it during its own update).
    let lock = dest.join(".git").join("refs").join("remotes").join("origin").join("b2.lock");
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, b"").unwrap();

    // Git with --atomic changes nothing when a lock is held.
    let (git_ok, git_text) = try_git(&dest, &["fetch", "--atomic", "origin"]);
    assert!(!git_ok, "git fetch --atomic should fail on the lock: {git_text}");
    assert_eq!(refs(&dest), before, "git fetch --atomic changed refs although a lock was held");

    // libgit2's own fetch.
    let (result, launched) = count_launches(|| {
        let repo = Repository::open(&dest).unwrap();
        let mut remote = repo.find_remote("origin").unwrap();
        let mut options = FetchOptions::new();
        remote.fetch::<&str>(&[], Some(&mut options), None).map_err(|e| e.message().to_string())
    });
    assert_eq!(launched, 0);
    let after = refs(&dest);
    let changed = before != after;
    println!("FINDING: libgit2 fetch with refs/remotes/origin/b2.lock held: {result:?}; refs changed: {changed}");
    assert!(result.is_err(), "libgit2 was expected to fail on the lock");
    assert!(changed, "libgit2 was expected to update the unlocked refs (partial success); it changed nothing");

    // Reset the clone's refs, then do it as download + Transaction.
    std::fs::remove_file(&lock).unwrap();
    for line in before.lines() {
        let (name, id) = line.split_once(' ').unwrap();
        run_git(&dest, &["update-ref", name, id]);
    }
    for stale in ["refs/remotes/origin/a1", "refs/remotes/origin/c3"] {
        let _ = try_git(&dest, &["update-ref", "-d", stale]);
    }
    assert_eq!(refs(&dest), before);
    std::fs::write(&lock, b"").unwrap();
    let (outcome, launched) = count_launches(|| atomic_fetch(&dest));
    assert_eq!(launched, 0);
    println!("FINDING: download + Transaction with the lock held: {outcome:?}");
    assert!(outcome.is_err(), "the transaction should fail while the lock is held");
    assert_eq!(refs(&dest), before, "the transaction left refs changed after failing to lock");
    // Without the lock the same code applies every update.
    std::fs::remove_file(&lock).unwrap();
    let (outcome, _) = count_launches(|| atomic_fetch(&dest));
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(rev(&dest, "origin/b2"), rev(&seed, "b2"));
    assert_eq!(rev(&dest, "origin/c3"), rev(&seed, "c3"));
}

/// PROTOTYPE ONLY, NOT A TEMPLATE FOR T7a. It shows that locking every ref before setting any gives an all-or-nothing
/// update for the lock-collision case, nothing more. It does NOT implement what `git fetch --atomic` does: it ignores
/// the remote's configured refspecs (hard-coded `refs/heads/*`), tags and `--prune`, writes no FETCH_HEAD, checks no
/// fast-forward rule, writes a different reflog text, does not check that every object is present before it moves
/// refs, and drops the tracking refs of nothing. The real fetch has to be written against Git's behaviour, with this
/// only as a proof that `Transaction` can hold the locks.
fn atomic_fetch(dest: &Path) -> Result<usize, String> {
    let repo = Repository::open(dest).map_err(|e| e.to_string())?;
    let mut remote = repo.find_remote("origin").map_err(|e| e.to_string())?;
    let mut options = FetchOptions::new();
    remote.download::<&str>(&[], Some(&mut options)).map_err(|e| e.to_string())?;
    let mut wanted = Vec::new();
    for head in remote.list().map_err(|e| e.to_string())? {
        if let Some(branch) = head.name().strip_prefix("refs/heads/") {
            wanted.push((format!("refs/remotes/origin/{branch}"), head.oid()));
        }
    }
    remote.disconnect().map_err(|e| e.to_string())?;
    let mut transaction = repo.transaction().map_err(|e| e.to_string())?;
    for (name, _) in &wanted {
        transaction.lock_ref(name).map_err(|e| format!("lock {name}: {e}"))?;
    }
    for (name, id) in &wanted {
        transaction.set_target(name, *id, None, "fetch: native atomic update").map_err(|e| e.to_string())?;
    }
    transaction.commit().map_err(|e| e.to_string())?;
    Ok(wanted.len())
}

// =====================================================================================================================
// Smart HTTP over the spike (ureq + rustls): no libgit2 HTTP client, no OpenSSL
// =====================================================================================================================

#[test]
fn spike_http_anonymous_clone_fetch_push_prune_start_no_process() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("http_anonymous");
    let server = &init.servers.http;
    let bare = server.bare("anon");
    let seed = scratch.work("seed");
    commit(&seed, "b.txt", "b\n", "two");
    run_git(&seed, &["branch", "topic"]);
    run_git(&seed, &["tag", "v1"]);
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main", "topic", "--tags"]);
    let url = format!("http://127.0.0.1:{}/anon.git", server.port);
    let dest = scratch.path("clone");

    let ((result, stats), launched) =
        count_launches(|| scoped(None, || RepoBuilder::new().clone(&url, &dest).map(|_| ())));
    result.unwrap_or_else(|e| panic!("clone over the spike failed: {e}"));
    assert_eq!(launched, 0, "an HTTP clone started a process");
    assert_eq!(rev(&dest, "HEAD"), rev(&seed, "main"));
    assert!(run_git(&dest, &["tag", "--list"]).contains("v1"));
    assert_eq!(stats.credential_asks.load(Ordering::SeqCst), 0, "an anonymous server was asked for credentials");
    assert!(stats.requests.load(Ordering::SeqCst) >= 2 && stats.bytes_read.load(Ordering::SeqCst) > 0);

    commit(&seed, "c.txt", "c\n", "three");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "--delete", "topic"]);
    let stats = Stats::new();
    let (result, launched) = count_launches(|| {
        let mut options = FetchOptions::new();
        options.prune(FetchPrune::On);
        fetch_in_scope(&dest, &stats, None, Some(options))
    });
    result.unwrap();
    assert_eq!(launched, 0);
    assert_eq!(rev(&dest, "origin/main"), rev(&seed, "main"));
    assert!(!try_git(&dest, &["rev-parse", "--verify", "--quiet", "refs/remotes/origin/topic"]).0);

    run_git(&dest, &["merge", "--quiet", "--ff-only", "origin/main"]);
    let tip = commit(&dest, "d.txt", "d\n", "four");
    let stats = Stats::new();
    let (outcome, launched) =
        count_launches(|| push_in_scope(&dest, &stats, None, &["refs/heads/main:refs/heads/main"]));
    assert_eq!(launched, 0, "an HTTP push started a process");
    assert_eq!(outcome, (Ok(()), vec![("refs/heads/main".to_string(), None)]));
    assert_eq!(rev(&bare, "main"), tip);
    // Every request of the three operations came from the spike (the log is the server's view).
    let log = server.log_lines();
    assert!(log.iter().any(|l| l.contains("git-receive-pack")), "{log:?}");
}

/// 401: the provider is asked once, the request repeated once; a wrong password, a declined ask and a missing provider
/// end in an error, and the server sees no more than the two requests.
#[test]
fn spike_http_basic_authentication_asks_once_retries_once_then_fails() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("http_basic");
    let server = &init.servers.http_auth;
    let bare = server.bare("secured");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let url = format!("http://127.0.0.1:{}/secured.git", server.port);

    // Right password: one ask; the first request carries no Authorization header, every later one does.
    let start = server.log_lines().len();
    let dest = scratch.path("ok");
    let ((result, stats), launched) =
        count_launches(|| scoped(Some(PASSWORD), || RepoBuilder::new().clone(&url, &dest).map(|_| ())));
    result.unwrap_or_else(|e| panic!("clone with the right password failed: {e}"));
    assert_eq!(launched, 0);
    assert_eq!(
        stats.credential_asks.load(Ordering::SeqCst),
        1,
        "the provider should be asked once for a correct password"
    );
    let log = &server.log_lines()[start..];
    assert!(log[0].ends_with("401 anon"), "{log:?}");
    assert!(log[1..].iter().all(|l| l.ends_with("200 auth")) && log.len() >= 3, "{log:?}");
    assert_eq!(rev(&dest, "HEAD"), rev(&seed, "main"));

    // Wrong or expired password: ask once, retry once, then an error. The server sees exactly two requests.
    let start = server.log_lines().len();
    let wrong = scratch.path("wrong");
    let ((result, stats), launched) =
        count_launches(|| scoped(Some("expired-token"), || RepoBuilder::new().clone(&url, &wrong).map(|_| ())));
    assert_eq!(launched, 0);
    let message = result.expect_err("a wrong password must fail").message().to_string();
    println!("FINDING: spike, wrong password: {message}");
    assert_eq!(
        stats.credential_asks.load(Ordering::SeqCst),
        1,
        "the provider was asked again after a 401 with credentials"
    );
    assert_eq!(stats.requests.load(Ordering::SeqCst), 2);
    let log = &server.log_lines()[start..];
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(log[0].ends_with("401 anon") && log[1].ends_with("401 auth"), "{log:?}");
    assert!(!wrong.exists(), "a failed clone left {} behind", wrong.display());

    // No provider at all: nobody can be asked, one request, an error.
    let nobody = scratch.path("nobody");
    let stats = Stats::new();
    let result =
        scoped_with(&stats, Trust::Pinned(Vec::new()), None, || RepoBuilder::new().clone(&url, &nobody).map(|_| ()));
    assert!(result.is_err());
    assert_eq!(stats.credential_asks.load(Ordering::SeqCst), 0, "no provider: nobody can have been asked");
    assert_eq!(stats.requests.load(Ordering::SeqCst), 1);
    assert!(!nobody.exists());

    // The user declines the ask (a provider that answers nothing): asked once, one request, an error.
    let declined = scratch.path("declined");
    let stats = Stats::new();
    spike::register_once();
    let operation = spike::Operation::new(Trust::Pinned(Vec::new()), stats.clone()).with_credentials(|_| None);
    let result = spike::scope(operation, || RepoBuilder::new().clone(&url, &declined).map(|_| ()));
    assert!(result.is_err());
    assert_eq!(stats.credential_asks.load(Ordering::SeqCst), 1);
    assert_eq!(stats.requests.load(Ordering::SeqCst), 1);
    assert!(!declined.exists());

    // Outside `scope` the transport refuses to run at all (it fails closed).
    spike::register_once();
    let stray = scratch.path("stray");
    let error = failure(RepoBuilder::new().clone(&url, &stray));
    println!("FINDING: no operation state: {}", error.message());
    assert!(error.message().contains("no operation state"), "{}", error.message());
}

#[test]
fn spike_http_push_rejection_is_reported_only_through_the_status_callback() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("http_push_rejection");
    let server = &init.servers.http;
    let bare = server.bare("rejecting");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let url = format!("http://127.0.0.1:{}/rejecting.git", server.port);
    let dest = scratch.path("clone");
    scoped(None, || RepoBuilder::new().clone(&url, &dest).map(|_| ())).0.unwrap();

    // The server's pre-receive hook declines everything.
    let hook = bare.join("hooks").join("pre-receive");
    std::fs::write(&hook, "#!/bin/sh\necho 'declined by the test hook' >&2\nexit 1\n").unwrap();
    let tip = commit(&dest, "x.txt", "x\n", "declined");
    let before = rev(&bare, "main");

    let stats = Stats::new();
    let ((result, statuses), launched) =
        count_launches(|| push_in_scope(&dest, &stats, None, &["refs/heads/main:refs/heads/main"]));
    assert_eq!(launched, 0);
    println!("FINDING: server-side rejection: push() returned {result:?}; statuses {statuses:?}");
    assert!(result.is_ok(), "push() now reports a server-side rejection as an error; update the report: {result:?}");
    assert!(
        statuses.iter().any(|(_, s)| s.as_deref().is_some_and(|s| s.contains("declined"))),
        "the rejection must show in the status callback: {statuses:?}"
    );
    assert_eq!(rev(&bare, "main"), before, "the rejected push changed the remote");
    assert_ne!(tip, before);
    std::fs::remove_file(&hook).unwrap();

    // A non-fast-forward push is refused locally, before anything is sent.
    let other = scratch.path("other");
    scoped(None, || RepoBuilder::new().clone(&url, &other).map(|_| ())).0.unwrap();
    let other_tip = commit(&other, "o.txt", "o\n", "other");
    run_git(&other, &["push", "--quiet", &url_of(&bare), "main"]);
    assert_eq!(rev(&bare, "main"), other_tip);
    let stats = Stats::new();
    let (result, statuses) = push_in_scope(&dest, &stats, None, &["refs/heads/main:refs/heads/main"]);
    println!("FINDING: non-fast-forward push: {result:?} {statuses:?}");
    assert!(result.is_err(), "a non-fast-forward push was accepted: {result:?} {statuses:?}");
    assert_eq!(rev(&bare, "main"), other_tip, "the refused push changed the remote");
}

/// Force-with-lease: libgit2 has no lease option. Its commands carry the advertised old value, and the server compares
/// it under its ref lock, so a remote that moved after the connection is refused. A lease on a value the user confirmed
/// earlier needs the advertised value checked in `push_negotiation` (which can abort before any object is sent).
#[test]
fn spike_http_force_with_lease_equivalent() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("http_lease");
    let server = &init.servers.http;
    let bare = server.bare("lease");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let url = format!("http://127.0.0.1:{}/lease.git", server.port);
    let dest = scratch.path("clone");
    scoped(None, || RepoBuilder::new().clone(&url, &dest).map(|_| ())).0.unwrap();
    let confirmed = rev(&dest, "origin/main");

    // A second actor publishes commit X on another branch (so the object exists on the server), and the local history is
    // rewritten (amend) so that the push needs force.
    let other = scratch.path("other");
    scoped(None, || RepoBuilder::new().clone(&url, &other).map(|_| ())).0.unwrap();
    let x = commit(&other, "x.txt", "x\n", "actor two");
    run_git(&other, &["push", "--quiet", &url_of(&bare), "HEAD:refs/heads/race"]);
    run_git(&dest, &["commit", "--quiet", "--amend", "-m", "rewritten"]);
    let rewritten = rev(&dest, "HEAD");
    assert_ne!(rewritten, confirmed);

    let advertised = RefCell::new(None);
    let attempt = |expect: &str, race: bool, bare: &Path| -> PushOutcome {
        let stats = Stats::new();
        scoped_with(&stats, Trust::Pinned(Vec::new()), None, || {
            let repo = Repository::open(&dest).unwrap();
            let mut remote = repo.find_remote("origin").unwrap();
            let statuses = RefCell::new(Vec::new());
            let mut callbacks = RemoteCallbacks::new();
            callbacks.push_negotiation(|updates| {
                for update in updates {
                    // libgit2 names the remote's current value `src` and the new local value `dst`.
                    *advertised.borrow_mut() = Some(update.src().to_string());
                    if update.src().to_string() != expect {
                        return Err(Error::from_str("lease: the remote branch is not at the confirmed commit"));
                    }
                }
                if race {
                    // The second actor moves main on the server after the connection was made and checked.
                    run_git(bare, &["update-ref", "refs/heads/main", &x]);
                }
                Ok(())
            });
            callbacks.push_update_reference(|name, status| {
                statuses.borrow_mut().push((name.to_string(), status.map(str::to_string)));
                Ok(())
            });
            let mut options = PushOptions::new();
            options.remote_callbacks(callbacks);
            let result = remote
                .push(&["+refs/heads/main:refs/heads/main"], Some(&mut options))
                .map_err(|e| e.message().to_string());
            drop(options);
            (result, statuses.into_inner())
        })
    };

    // 1. The remote already moved before we connect: the lease check in the callback stops the push before any object is
    //    sent and nothing changes.
    run_git(&bare, &["update-ref", "refs/heads/main", &x]);
    let ((result, statuses), launched) = count_launches(|| attempt(&confirmed, false, &bare));
    assert_eq!(launched, 0);
    println!("FINDING: lease checked in push_negotiation, remote already moved: {result:?} {statuses:?}");
    assert!(result.is_err());
    assert_eq!(rev(&bare, "main"), x, "the aborted push changed the remote");
    run_git(&bare, &["update-ref", "refs/heads/main", &confirmed]);

    // 2. The race: the check passes, then the remote moves before the commands are sent. The command carries the
    //    advertised old value, so the server must refuse (the compare happens on the server, under its ref lock).
    let ((result, statuses), _) = count_launches(|| attempt(&confirmed, true, &bare));
    println!(
        "FINDING: remote moved after the lease check: push() {result:?}, statuses {statuses:?}, remote main now {}, \
         advertised {:?}, confirmed {confirmed}, racer {x}, rewritten {rewritten}",
        rev(&bare, "main"),
        advertised.borrow()
    );
    assert_eq!(rev(&bare, "main"), x, "the racing writer's commit was overwritten by a stale forced push");
    assert!(
        result.is_err() || statuses.iter().any(|(_, s)| s.is_some()),
        "a stale forced push was reported as success: {result:?} {statuses:?}"
    );
    run_git(&bare, &["update-ref", "refs/heads/main", &confirmed]);

    // 3. No race at all: succeeds and the remote has the rewritten commit.
    let ((result, statuses), _) = count_launches(|| attempt(&confirmed, false, &bare));
    assert!(result.is_ok() && statuses.iter().all(|(_, s)| s.is_none()), "{result:?} {statuses:?}");
    assert_eq!(rev(&bare, "main"), rewritten);
}

/// Fetch cancellation through libgit2's callbacks: before the transfer, during the pack transfer, after the transfer but
/// before the references move, and between reference updates.
#[test]
fn spike_http_fetch_cancellation_points_through_callbacks() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("http_cancel");
    let server = &init.servers.http;
    let bare = server.bare("cancel");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let url = format!("http://127.0.0.1:{}/cancel.git", server.port);
    let dest = scratch.path("clone");
    scoped(None, || RepoBuilder::new().clone(&url, &dest).map(|_| ())).0.unwrap();
    let before = refs(&dest);
    let packs_before = pack_files(&dest);

    // The remote gets 40 files of 48 KiB of random data (about 2 MB) on main and on a second branch.
    let bulk_tip = commit_bulk(&seed, "bulk", 40, 48 * 1024, "bulk");
    run_git(&seed, &["branch", "second"]);
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main", "second"]);
    assert_eq!(rev(&bare, "main"), bulk_tip);

    let reset = || {
        for line in refs(&dest).lines() {
            let (name, _) = line.split_once(' ').unwrap();
            if !before.contains(name) {
                run_git(&dest, &["update-ref", "-d", name]);
            }
        }
        for line in before.lines() {
            let (name, id) = line.split_once(' ').unwrap();
            run_git(&dest, &["update-ref", name, id]);
        }
    };
    let no_temporary_pack = |phase: &str| {
        let leftovers: Vec<String> =
            pack_files(&dest).into_iter().filter(|n| n.contains("pack_git2_") || n.starts_with("tmp_")).collect();
        assert!(leftovers.is_empty(), "{phase}: temporary pack files left: {leftovers:?}");
    };

    // During the pack transfer: the transfer progress callback returns false after the first report with objects.
    let reports = Cell::new(0u32);
    let error = fetch_attempt(&dest, "during the transfer", |callbacks| {
        let reports = &reports;
        callbacks.transfer_progress(move |stats| {
            reports.set(reports.get() + 1);
            !(stats.received_objects() > 0 && stats.received_objects() < stats.total_objects())
        });
    })
    .expect_err("the operation should have failed");
    println!(
        "FINDING: cancel during transfer after {} progress reports: {:?}/{:?}: {}",
        reports.get(),
        error.class(),
        error.code(),
        error.message()
    );
    assert!(reports.get() >= 1);
    assert_eq!(refs(&dest), before, "references moved after a cancelled transfer");
    assert_eq!(pack_files(&dest), packs_before, "a cancelled transfer left or changed pack files");
    no_temporary_pack("during the transfer");

    // After the data arrived, before the references move: cancel at the last progress report.
    let last_seen = Cell::new(false);
    let result = fetch_attempt(&dest, "after the transfer, before the ref update", |callbacks| {
        let last_seen = &last_seen;
        callbacks.transfer_progress(move |stats| {
            if stats.indexed_objects() == stats.total_objects() && stats.total_objects() > 0 {
                last_seen.set(true);
                return false;
            }
            true
        });
    });
    println!(
        "FINDING: cancel at the final progress report (saw it: {}): {:?}; refs unchanged: {}; packs {:?}",
        last_seen.get(),
        result.as_ref().map_err(|e| e.message().to_string()),
        refs(&dest) == before,
        pack_files(&dest)
    );
    assert!(last_seen.get(), "the final progress report never came");
    assert!(result.is_err(), "cancelling at the final progress report did not fail the fetch");
    assert_eq!(refs(&dest), before, "references moved after a cancel at the final progress report");
    no_temporary_pack("at the final progress report");
    reset();

    // Between reference updates: stop in the update_tips callback after the first update.
    let updates = RefCell::new(Vec::new());
    let result = fetch_attempt(&dest, "in update_tips", |callbacks| {
        let updates = &updates;
        callbacks.update_tips(move |name, _old, _new| {
            updates.borrow_mut().push(name.to_string());
            updates.borrow().len() < 2
        });
    });
    let changed: Vec<String> = refs(&dest).lines().filter(|l| !before.contains(*l)).map(str::to_string).collect();
    println!(
        "FINDING: update_tips returning false on the second update: {:?}; callback saw {:?}; refs changed: {changed:?}",
        result.as_ref().map_err(|e| e.message().to_string()),
        updates.borrow()
    );
    assert!(!changed.is_empty(), "expected a partial update");
    reset();

    // A good fetch afterwards works and leaves a consistent repository.
    fetch_attempt(&dest, "final fetch", |_| {}).unwrap();
    run_git(&dest, &["fsck", "--no-progress"]);
    assert_eq!(rev(&dest, "origin/main"), rev(&seed, "main"));
}

/// The cancel flag of the spike, tripped while the pack is being read through the subtransport: the fetch fails, the
/// references and the object store are exactly as before (no `pack_git2_*`, no other pack), and the same fetch
/// without the cancel then reads the whole pack through the subtransport.
#[test]
fn spike_http_fetch_cancelled_in_the_subtransports_read() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("http_fetch_cancel_read");
    let server = &init.servers.http;
    let bare = server.bare("cancelfetch");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let url = format!("http://127.0.0.1:{}/cancelfetch.git", server.port);
    let dest = scratch.path("clone");
    scoped(None, || RepoBuilder::new().clone(&url, &dest).map(|_| ())).0.unwrap();

    // A second writer pushes 40 new files of random data (about 2 MB) to the repository the fetch reads.
    let other = scratch.path("other");
    run_git(&scratch.dir, &["clone", "--quiet", &url, other.to_str().unwrap()]);
    let more_tip = commit_bulk(&other, "more", 40, 48 * 1024, "more bulk");
    run_git(&other, &["push", "--quiet", "origin", "main"]);
    assert_eq!(rev(&bare, "main"), more_tip, "the second writer pushed to another repository than the one fetched");
    assert_ne!(rev(&dest, "origin/main"), more_tip);

    let before = refs(&dest);
    let packs_before = pack_files(&dest);
    let objects_before = run_git(&dest, &["count-objects", "-v"]);

    // Cancel in the first response (the advertisement: before any pack data), and after 300 kB of the pack.
    for (limit, least, most) in [(1usize, 1usize, 100_000usize), (300_000, 300_000, 1_000_000)] {
        let stats = Stats::new();
        stats.cancel_read_after.store(limit, Ordering::SeqCst);
        let (result, launched) = count_launches(|| fetch_in_scope(&dest, &stats, None, None));
        assert_eq!(launched, 0);
        let error = result.expect_err("the cancelled fetch should have failed");
        let read = stats.bytes_read.load(Ordering::SeqCst);
        println!(
            "FINDING: fetch cancelled in the subtransport's read after {limit} bytes: {:?}/{:?}: {} (bytes read: {read})",
            error.class(),
            error.code(),
            error.message()
        );
        assert!(error.message().contains("cancel"), "the error does not say it was a cancel: {}", error.message());
        assert!((least..most).contains(&read), "the cancel did not happen where intended: {read} bytes read");
        assert_eq!(refs(&dest), before, "references moved after a cancelled fetch");
        assert_eq!(pack_files(&dest), packs_before, "a cancelled fetch left a pack behind: {:?}", pack_files(&dest));
        assert!(pack_files(&dest).iter().all(|n| !n.contains("pack_git2_") && !n.starts_with("tmp_")));
        assert_eq!(
            run_git(&dest, &["count-objects", "-v"]),
            objects_before,
            "a cancelled fetch changed the object store"
        );
    }

    // The same fetch, not cancelled: the whole pack comes through the subtransport and the refs move.
    let stats = Stats::new();
    fetch_in_scope(&dest, &stats, None, None).unwrap();
    let read = stats.bytes_read.load(Ordering::SeqCst);
    assert!(read >= 1_500_000, "the pack did not come through the subtransport: {read} bytes");
    assert_eq!(rev(&dest, "origin/main"), more_tip);
    run_git(&dest, &["fsck", "--no-progress"]);
}

/// The push body is streamed: the bytes libgit2 writes wait in a short queue, never as a whole, and go out chunked. A
/// push cancelled in the subtransport's write leaves the remote exactly as it was (the server saw an incomplete body).
#[test]
fn spike_http_push_streams_the_body_and_cancels_in_the_write() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("http_push_stream");
    let server = &init.servers.http;
    let bare = server.bare("pushstream");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let url = format!("http://127.0.0.1:{}/pushstream.git", server.port);
    let dest = scratch.path("clone");
    scoped(None, || RepoBuilder::new().clone(&url, &dest).map(|_| ())).0.unwrap();
    let tip_before = rev(&bare, "main");
    commit_bulk(&dest, "bulk", 40, 48 * 1024, "bulk push");

    // Cancel once 300 kB were written to the request body.
    let refs_before = refs(&bare);
    let packs_before = pack_files(&bare);
    let headers_before = server.header_log().len();
    let stats = Stats::new();
    stats.cancel_write_after.store(300_000, Ordering::SeqCst);
    let (outcome, launched) =
        count_launches(|| push_in_scope(&dest, &stats, None, &["refs/heads/main:refs/heads/main"]));
    assert_eq!(launched, 0);
    let message = outcome.0.clone().expect_err("the cancelled push should have failed");
    println!(
        "FINDING: push cancelled in the subtransport's write: {message} ({} bytes written)",
        stats.bytes_written.load(Ordering::SeqCst)
    );
    assert!(message.contains("cancel"), "{message}");
    assert!(
        stats.bytes_written.load(Ordering::SeqCst) >= 300_000 && stats.bytes_written.load(Ordering::SeqCst) < 1_000_000
    );
    // The server finds out when the connection ends; poll its log for the aborted body.
    let mut aborted = false;
    for _ in 0..100 {
        let log = server.header_log();
        if log[headers_before..].iter().any(|l| l.contains("git-receive-pack") && l.ends_with("body=ABORTED")) {
            aborted = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(aborted, "the server did not see an aborted body: {:?}", &server.header_log()[headers_before..]);
    assert_eq!(rev(&bare, "main"), tip_before, "a cancelled push changed the remote branch");
    assert_eq!(refs(&bare), refs_before);
    assert_eq!(pack_files(&bare), packs_before, "a cancelled push left a pack on the remote");
    assert!(quarantines(&bare).is_empty(), "a cancelled push left a quarantine: {:?}", quarantines(&bare));

    // The same push, not cancelled: streamed (a small queue, a chunked body) and accepted.
    let headers_before = server.header_log().len();
    let stats = Stats::new();
    let (outcome, launched) =
        count_launches(|| push_in_scope(&dest, &stats, None, &["refs/heads/main:refs/heads/main"]));
    assert_eq!(launched, 0);
    assert!(outcome.0.is_ok() && outcome.1.iter().all(|(_, s)| s.is_none()), "{outcome:?}");
    assert_eq!(rev(&bare, "main"), rev(&dest, "HEAD"));
    let written = stats.bytes_written.load(Ordering::SeqCst);
    let high_water = stats.queue_high_water.load(Ordering::SeqCst);
    println!(
        "FINDING: push body {written} bytes, at most {high_water} bytes held in memory (limit {})",
        spike::QUEUE_LIMIT
    );
    assert!(written >= 1_500_000, "the pack was smaller than expected: {written}");
    assert!(high_water <= spike::QUEUE_LIMIT, "the spike buffered {high_water} bytes of the body");
    assert!(written > 8 * high_water, "the body was not streamed: {written} written, {high_water} held at most");
    assert_eq!(stats.bytes_sent.load(Ordering::SeqCst), written, "not every written byte went out");
    let log = server.header_log();
    let post = log[headers_before..].iter().find(|l| l.contains("git-receive-pack")).expect("no receive-pack POST");
    assert!(post.contains("te=chunked") && post.contains("len=none"), "the body was not sent chunked: {post}");
    assert!(post.ends_with(&format!("body={written}")), "{post}");
}

/// Push cancellation through libgit2's callbacks: `push_negotiation` can stop before objects are sent; the transfer
/// callback has no return value, so a panic in it is the only way to stop a push from there. git2 catches the panic at
/// the FFI boundary (`panic.rs`: `wrap` stores it, the callback returns -1) and libgit2 honours that -1 and fails the
/// push; git2 re-raises the stored panic when the call returns, which is why `catch_unwind` outside sees it.
#[test]
fn spike_http_push_cancellation_through_callbacks() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("http_push_cancel");
    let server = &init.servers.http;
    let bare = server.bare("pushcancel");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let url = format!("http://127.0.0.1:{}/pushcancel.git", server.port);
    let dest = scratch.path("clone");
    scoped(None, || RepoBuilder::new().clone(&url, &dest).map(|_| ())).0.unwrap();
    commit_bulk(&dest, "bulk", 40, 48 * 1024, "bulk");
    let before = rev(&bare, "main");

    // Before any object is sent.
    let stats = Stats::new();
    let (result, launched) = count_launches(|| {
        scoped_with(&stats, Trust::Pinned(Vec::new()), None, || {
            let repo = Repository::open(&dest).unwrap();
            let mut remote = repo.find_remote("origin").unwrap();
            let mut callbacks = RemoteCallbacks::new();
            callbacks.push_negotiation(|_| Err(Error::from_str("cancelled by the user")));
            let mut options = PushOptions::new();
            options.remote_callbacks(callbacks);
            remote
                .push(&["refs/heads/main:refs/heads/main"], Some(&mut options))
                .map_err(|e| (e.class(), e.code(), e.message().to_string()))
        })
    });
    assert_eq!(launched, 0);
    println!("FINDING: push cancelled in push_negotiation: {result:?}");
    assert!(result.is_err());
    assert_eq!(stats.bytes_written.load(Ordering::SeqCst), 0, "objects were sent after the negotiation was cancelled");
    assert_eq!(rev(&bare, "main"), before);

    // During the pack transfer: a panic in the progress callback, caught outside.
    let sent = Cell::new(0usize);
    let stats = Stats::new();
    let (outcome, launched) = count_launches(|| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scoped_with(&stats, Trust::Pinned(Vec::new()), None, || {
                let repo = Repository::open(&dest).unwrap();
                let mut remote = repo.find_remote("origin").unwrap();
                let mut callbacks = RemoteCallbacks::new();
                callbacks.push_transfer_progress(|_current, _total, bytes| {
                    sent.set(bytes);
                    if bytes > 0 {
                        panic!("test: cancel push transfer");
                    }
                });
                let mut options = PushOptions::new();
                options.remote_callbacks(callbacks);
                remote
                    .push(&["refs/heads/main:refs/heads/main"], Some(&mut options))
                    .map_err(|e| e.message().to_string())
            })
        }))
    });
    assert_eq!(launched, 0);
    println!(
        "FINDING: push transfer callback panic: unwound = {}, bytes reported {}, bytes written to the body {}",
        outcome.is_err(),
        sent.get(),
        stats.bytes_written.load(Ordering::SeqCst)
    );
    assert!(outcome.is_err(), "the panic did not reach the caller: {outcome:?}");
    assert!(sent.get() > 0);
    assert_eq!(rev(&bare, "main"), before, "an aborted push changed the remote");
    // The next push works.
    let stats = Stats::new();
    let outcome = push_in_scope(&dest, &stats, None, &["refs/heads/main:refs/heads/main"]);
    assert!(outcome.0.is_ok(), "{outcome:?}");
    assert_eq!(rev(&bare, "main"), rev(&dest, "HEAD"));
}

// =====================================================================================================================
// TLS (rustls with the platform verifier or a pinned test certificate)
// =====================================================================================================================

#[test]
fn spike_https_trusts_only_what_the_test_pins_and_never_touches_the_system_store() {
    gated!();
    let _serial = serial();
    let init = init();
    let scratch = Scratch::new("https");
    let server = &init.servers.https_auth;
    let bare = server.bare("tls");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let url = format!("https://127.0.0.1:{}/tls.git", server.port);
    let right = std::fs::read(init.root.join("tls").join("ca.der")).expect("ca.der");
    let other = std::fs::read(init.root.join("tls-other").join("ca.der")).expect("the other ca.der");
    assert_ne!(right, other);

    // 1. The operating system's verifier does not know the test certificate: no request reaches the server (the TLS
    //    handshake fails first) and nobody is asked for credentials.
    let log_before = server.log_lines().len();
    let stats = Stats::new();
    let (result, launched) = count_launches(|| {
        scoped_with(&stats, Trust::Platform, Some(PASSWORD), || {
            RepoBuilder::new().clone(&url, &scratch.path("platform")).map(|_| ())
        })
    });
    assert_eq!(launched, 0, "TLS (the platform verifier) started a process");
    let error = result.expect_err("the platform verifier accepted a self-signed test certificate");
    println!(
        "FINDING: platform verifier, self-signed certificate: {:?}/{:?}: {}",
        error.class(),
        error.code(),
        error.message()
    );
    assert_eq!(
        stats.credential_asks.load(Ordering::SeqCst),
        0,
        "credentials were requested over an untrusted connection"
    );
    assert_eq!(server.log_lines().len(), log_before, "a request reached the server over an untrusted connection");

    // 2. Another certificate pinned: rejected the same way.
    let stats = Stats::new();
    let result = scoped_with(&stats, Trust::Pinned(vec![other]), Some(PASSWORD), || {
        RepoBuilder::new().clone(&url, &scratch.path("wrong-pin")).map(|_| ())
    });
    let error = result.expect_err("a wrong pin was accepted");
    println!("FINDING: wrong pin: {:?}/{:?}: {}", error.class(), error.code(), error.message());
    assert_eq!(stats.credential_asks.load(Ordering::SeqCst), 0);
    assert_eq!(server.log_lines().len(), log_before);

    // 3. The pinned certificate: clone, fetch and push work, with one credential ask.
    let dest = scratch.path("pinned");
    let stats = Stats::new();
    let (result, launched) = count_launches(|| {
        scoped_with(&stats, Trust::Pinned(vec![right.clone()]), Some(PASSWORD), || {
            RepoBuilder::new().clone(&url, &dest).map(|_| ())
        })
    });
    result.unwrap_or_else(|e| panic!("clone over HTTPS with the pinned certificate failed: {e}"));
    assert_eq!(launched, 0, "TLS (rustls) started a process");
    assert_eq!(rev(&dest, "HEAD"), rev(&seed, "main"));
    assert_eq!(stats.credential_asks.load(Ordering::SeqCst), 1);

    commit(&seed, "c.txt", "c\n", "two");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    let stats = Stats::new();
    let (result, launched) = count_launches(|| {
        scoped_with(&stats, Trust::Pinned(vec![right.clone()]), Some(PASSWORD), || {
            let repo = Repository::open(&dest).unwrap();
            repo.find_remote("origin").unwrap().fetch::<&str>(&[], None, None)
        })
    });
    result.unwrap();
    assert_eq!(launched, 0);
    assert_eq!(rev(&dest, "origin/main"), rev(&seed, "main"));

    run_git(&dest, &["merge", "--quiet", "--ff-only", "origin/main"]);
    let tip = commit_bulk(&dest, "tls", 8, 48 * 1024, "pushed over https");
    let stats = Stats::new();
    let (outcome, launched) = count_launches(|| {
        scoped_with(&stats, Trust::Pinned(vec![right.clone()]), Some(PASSWORD), || {
            push_plain(&dest, &["refs/heads/main:refs/heads/main"])
        })
    });
    assert_eq!(launched, 0);
    assert!(outcome.0.is_ok() && outcome.1.iter().all(|(_, s)| s.is_none()), "{outcome:?}");
    assert_eq!(rev(&bare, "main"), tip);
    let log = server.header_log();
    assert!(log.last().is_some_and(|l| l.contains("te=chunked")), "{log:?}");
}

// =====================================================================================================================
// SSH by starting the OpenSSH client from a custom libgit2 transport (what the `ssh_exec` backend does, in Rust)
// =====================================================================================================================

mod exec_ssh {
    use git2::transport::{Service, SmartSubtransport, SmartSubtransportStream, Transport};
    use git2::{Error, Remote};
    use std::io::{self, Read, Write};
    use std::path::PathBuf;
    use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    pub static SPAWNED: AtomicU32 = AtomicU32::new(0);

    pub struct Config {
        pub program: PathBuf,
        pub key: PathBuf,
        pub known_hosts: PathBuf,
        /// An (empty) client configuration file of the test: the owner's `~/.ssh/config` is never read.
        pub config_file: PathBuf,
    }

    /// The null device, as the OpenSSH client for this system spells it.
    pub const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

    /// The options that isolate a test start of the OpenSSH client from the machine's own SSH setup. Every start of the
    /// client in this binary (the transport and the calibration) is built from this list, and a test checks it.
    pub fn isolation_options(config: &Config) -> Vec<String> {
        let mut args = Vec::new();
        let mut option = |text: String| {
            args.push("-o".to_string());
            args.push(text);
        };
        option("BatchMode=yes".into());
        option("IdentityAgent=none".into());
        option("IdentitiesOnly=yes".into());
        option(format!("UserKnownHostsFile={}", config.known_hosts.display()));
        option(format!("GlobalKnownHostsFile={NULL_DEVICE}"));
        option("StrictHostKeyChecking=accept-new".into());
        // Alongside `-F`, the client reads no other configuration file.
        args.push("-F".to_string());
        args.push(config.config_file.display().to_string());
        args.push("-i".to_string());
        args.push(config.key.display().to_string());
        args
    }

    /// The whole argument list of one start: the isolation options, the port, `user@host` and the remote command.
    /// A host or user that starts with `-` would be read as an option (`-oProxyCommand=...` runs a command), so it is
    /// refused here.
    pub fn arguments(
        config: &Config,
        user_host: &str,
        port: Option<&str>,
        remote_command: &str,
    ) -> Result<Vec<String>, Error> {
        if user_host.starts_with('-') || user_host.contains("@-") || user_host.contains(char::is_whitespace) {
            return Err(Error::from_str("refused: the SSH user or host looks like an option"));
        }
        let mut args = isolation_options(config);
        if let Some(port) = port {
            args.push("-p".to_string());
            args.push(port.to_string());
        }
        args.push("--".to_string());
        args.push(user_host.to_string());
        args.push(remote_command.to_string());
        Ok(args)
    }

    struct Session {
        child: Child,
        stdin: Option<ChildStdin>,
        stdout: ChildStdout,
    }

    pub struct ExecSsh {
        config: Arc<Config>,
        session: Arc<Mutex<Option<Session>>>,
    }

    pub struct Stream(Arc<Mutex<Option<Session>>>);

    impl Read for Stream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let mut guard = self.0.lock().unwrap();
            // The lock is held while blocked on the pipe: libgit2 reads and writes this stream from one thread.
            guard.as_mut().ok_or_else(|| io::Error::other("closed"))?.stdout.read(buffer)
        }
    }

    impl Write for Stream {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            let mut guard = self.0.lock().unwrap();
            let session = guard.as_mut().ok_or_else(|| io::Error::other("closed"))?;
            session.stdin.as_mut().ok_or_else(|| io::Error::other("stdin closed"))?.write(buffer)
        }

        fn flush(&mut self) -> io::Result<()> {
            let mut guard = self.0.lock().unwrap();
            match guard.as_mut().and_then(|s| s.stdin.as_mut()) {
                Some(stdin) => stdin.flush(),
                None => Ok(()),
            }
        }
    }

    impl SmartSubtransport for ExecSsh {
        fn action(&self, url: &str, action: Service) -> Result<Box<dyn SmartSubtransportStream>, Error> {
            let command = match action {
                Service::UploadPackLs => Some("git-upload-pack"),
                Service::ReceivePackLs => Some("git-receive-pack"),
                Service::UploadPack | Service::ReceivePack => None,
            };
            if let Some(command) = command {
                let rest = url.strip_prefix("sgdssh://").ok_or_else(|| Error::from_str("not an sgdssh URL"))?;
                let (authority, path) = rest.split_once('/').ok_or_else(|| Error::from_str("no path"))?;
                let (user_host, port) = match authority.rsplit_once(':') {
                    Some((host, port)) => (host, Some(port)),
                    None => (authority, None),
                };
                let mut ssh = Command::new(&self.config.program);
                ssh.args(arguments(
                    &self.config,
                    user_host,
                    port,
                    &format!("{command} '/{}'", path.replace('\'', "'\\''")),
                )?);
                ssh.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    ssh.creation_flags(0x0800_0000);
                }
                let mut child = ssh.spawn().map_err(|e| Error::from_str(&format!("cannot start ssh: {e}")))?;
                SPAWNED.fetch_add(1, Ordering::SeqCst);
                let stdin = child.stdin.take();
                let stdout = child.stdout.take().unwrap();
                *self.session.lock().unwrap() = Some(Session { child, stdin, stdout });
            }
            Ok(Box::new(Stream(self.session.clone())))
        }

        fn close(&self) -> Result<(), Error> {
            if let Some(mut session) = self.session.lock().unwrap().take() {
                drop(session.stdin.take());
                let _ = session.child.kill();
                let _ = session.child.wait();
            }
            Ok(())
        }
    }

    pub fn register(config: Config) {
        let config = Arc::new(config);
        // SAFETY: registers a process-wide transport for a prefix no other test uses, before it is used.
        unsafe {
            git2::transport::register("sgdssh", move |remote: &Remote<'_>| {
                Transport::smart(remote, false, ExecSsh { config: config.clone(), session: Arc::new(Mutex::new(None)) })
            })
            .unwrap();
        }
    }
}

/// No ssh is started: the argument list the transport (and the calibration) builds must isolate the client from the
/// machine's SSH configuration, agent and known hosts, and must refuse a host that would be read as an option.
#[test]
fn the_openssh_command_line_is_isolated_from_the_machines_ssh_setup() {
    gated!();
    let config = exec_ssh::Config {
        program: "ssh".into(),
        key: "C:/temp/test-key".into(),
        known_hosts: "C:/temp/known_hosts".into(),
        config_file: "C:/temp/ssh_config-empty".into(),
    };
    let args = exec_ssh::arguments(&config, "git@127.0.0.1", Some("2222"), "git-upload-pack '/r.git'").unwrap();
    let has_pair = |flag: &str, value: &str| args.windows(2).any(|w| w[0] == flag && w[1] == value);
    assert!(has_pair("-F", "C:/temp/ssh_config-empty"), "{args:?}");
    assert!(has_pair("-o", "IdentityAgent=none"), "{args:?}");
    assert!(has_pair("-o", "UserKnownHostsFile=C:/temp/known_hosts"), "{args:?}");
    assert!(has_pair("-o", &format!("GlobalKnownHostsFile={}", exec_ssh::NULL_DEVICE)), "{args:?}");
    assert!(has_pair("-o", "IdentitiesOnly=yes"), "{args:?}");
    assert!(has_pair("-i", "C:/temp/test-key"), "{args:?}");
    assert!(has_pair("-o", "BatchMode=yes"), "{args:?}");
    // The host and the command come after `--`, so that nothing in them can be an option.
    let dashes = args.iter().position(|a| a == "--").expect("no `--` before the host");
    assert_eq!(&args[dashes + 1..], ["git@127.0.0.1", "git-upload-pack '/r.git'"]);
    for refused in ["-oProxyCommand=calc", "git@-oProxyCommand=calc", "git@host name"] {
        assert!(exec_ssh::arguments(&config, refused, None, "x").is_err(), "{refused} was not refused");
    }
}

#[test]
fn ssh_through_a_custom_transport_that_starts_openssh() {
    gated!();
    let _serial = serial();
    let init = init();
    let Some(ssh) = init.ssh.clone() else { panic!("no OpenSSH client found for the harness") };
    let ssh_program = ssh.clone();
    let scratch = Scratch::new("ssh_exec");
    let server = &init.servers.ssh_ed25519;
    let bare = server.bare("exec");
    let seed = scratch.work("seed");
    run_git(&seed, &["push", "--quiet", bare.to_str().unwrap(), "main"]);
    static ONCE: std::sync::Once = std::sync::Once::new();
    let config = || exec_ssh::Config {
        program: ssh.clone(),
        key: init.servers.keys.ed25519.clone(),
        known_hosts: init.root.join("known_hosts-exec"),
        config_file: init.root.join("ssh_config-empty"),
    };
    std::fs::write(init.root.join("ssh_config-empty"), "").unwrap();
    ONCE.call_once(|| exec_ssh::register(config()));
    let url = format!("sgdssh://git@127.0.0.1:{}/exec.git", server.port);
    let dest = scratch.path("clone");
    // Calibration: how many processes one plain start of the OpenSSH client counts (Windows' ssh.exe may start a helper).
    // Built from the same isolated argument list as the transport's own starts.
    let calibration = exec_ssh::arguments(
        &exec_ssh::Config { known_hosts: init.root.join("known_hosts-calibration"), ..config() },
        "git@127.0.0.1",
        Some(&server.port.to_string()),
        "git-upload-pack '/exec.git'",
    )
    .unwrap();
    let (_, per_spawn) = count_launches(|| {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new(&ssh_program)
            .args(&calibration)
            .creation_flags(0x0800_0000)
            .stdin(std::process::Stdio::null())
            .output();
    });
    assert!(per_spawn >= 1, "the calibration start of the OpenSSH client was not counted: the counter does not work");
    println!("FINDING: one start of the OpenSSH client counts {per_spawn} process(es) in the job");
    let spawned_before = exec_ssh::SPAWNED.load(std::sync::atomic::Ordering::SeqCst);
    let (result, launched) = count_launches(|| RepoBuilder::new().clone(&url, &dest).map(|_| ()));
    result.unwrap_or_else(|e| panic!("clone through the OpenSSH client failed: {e}"));
    let spawned = exec_ssh::SPAWNED.load(std::sync::atomic::Ordering::SeqCst) - spawned_before;
    assert_eq!(launched, spawned * per_spawn, "processes other than the OpenSSH client were started");
    assert!(spawned >= 1);
    assert_eq!(rev(&dest, "HEAD"), rev(&seed, "main"));

    let tip = commit(&dest, "p.txt", "p\n", "pushed through ssh");
    let ((), launched) = count_launches(|| {
        let repo = Repository::open(&dest).unwrap();
        let mut remote = repo.find_remote("origin").unwrap();
        remote.push(&["refs/heads/main:refs/heads/main"], None).unwrap();
    });
    assert!(launched >= 1);
    assert_eq!(rev(&bare, "main"), tip);
    println!(
        "FINDING: OpenSSH-through-custom-transport: {spawned} ssh process(es) for the clone; the server log: {:?}",
        server.log_lines()
    );
}
