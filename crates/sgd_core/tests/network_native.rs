//! The built-in network engine (`Git::native`) against local repositories as remotes, with the installed Git as the
//! oracle: it runs the same operation on an identical twin, and the references, the configuration and the files must
//! be the same. libgit2's local transport is used for the path remotes; it starts no `upload-pack` or `receive-pack`.
//! Every test also asserts that the engine under test started no process and attempted no command-line Git.
//!
//! Network transports (HTTP, HTTPS, SSH, proxies) are in `native_transport.rs`, behind
//! `SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, Progress, RemoteRewrite, is_cancelled, network_refused};
use std::cell::Cell;
use std::path::{Path, PathBuf};

/// The engine, with no Git for Windows installation to read a system file from: the places the engine looks at
/// (`%ProgramFiles%` and `%LOCALAPPDATA%`) are an empty folder, like the oracle's `GIT_CONFIG_NOSYSTEM`. Only the
/// environment given to the engine changes; the process's own does not.
fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    static EMPTY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let empty = EMPTY.get_or_init(|| {
        let folder = std::env::temp_dir().join(format!("simplegit-nn-empty-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    });
    common::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

/// The engine under test started nothing and tried no command-line Git.
fn assert_no_launches(git: &Git, before: usize) {
    assert_eq!(git.processes_started(), 0, "the built-in engine started a process");
    assert_eq!(Git::cli_attempts_total(), before, "the built-in engine tried the command line");
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// A bare remote with `main`, a second branch, a lightweight and an annotated tag; returns (remote, a checkout of it).
fn remote_with_history(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let seed = sandbox.init("seed");
    sandbox.write(&seed, "a.txt", "a\n");
    sandbox.write(&seed, "dir/b.txt", "b\n");
    sandbox.commit(&seed, "one");
    run(&seed, &["tag", "light"]);
    sandbox.write(&seed, "c.txt", "c\n");
    sandbox.commit(&seed, "two");
    run(&seed, &["tag", "-a", "-m", "annotated", "v1"]);
    run(&seed, &["branch", "feature"]);
    run(&seed, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&seed, &["push", "--quiet", "origin", "main", "feature", "--tags"]);
    (remote, seed)
}

fn references(directory: &Path) -> String {
    run(directory, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"])
}

fn tracking_config(directory: &Path) -> String {
    let mut lines: Vec<String> = run(directory, &["config", "--local", "--get-regexp", r"^(remote|branch)\."])
        .lines()
        .map(str::to_string)
        .collect();
    lines.sort();
    lines.join("\n")
}

fn without_url(config: &str) -> String {
    config.lines().filter(|line| !line.starts_with("remote.origin.url ")).collect::<Vec<_>>().join("\n")
}

fn packs(directory: &Path) -> usize {
    let found = |folder: &Path| {
        std::fs::read_dir(folder)
            .map(|entries| entries.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "pack")).count())
            .unwrap_or(0)
    };
    let git_dir = if directory.join(".git").is_dir() { directory.join(".git") } else { directory.to_path_buf() };
    found(&git_dir.join("objects").join("pack"))
}

/// Two identical clones of `remote` made by Git: one for the oracle, one for the engine.
fn twins(sandbox: &Sandbox, remote: &Path) -> (PathBuf, PathBuf) {
    let make = |name: &str| {
        let path = sandbox.path(&[name]);
        run(&sandbox.root, &["clone", "--quiet", "--no-hardlinks", remote.to_str().unwrap(), path.to_str().unwrap()]);
        path
    };
    (make("oracle"), make("engine"))
}

#[test]
fn a_native_clone_is_the_clone_git_makes() {
    let sandbox = Sandbox::new("a_native_clone_is_the_clone_git_makes");
    let (remote, _) = remote_with_history(&sandbox);
    let git = native();
    let before = Git::cli_attempts_total();
    let oracle = sandbox.path(&["oracle"]);
    run(&sandbox.root, &["clone", "--quiet", "--no-hardlinks", &path_text(&remote), oracle.to_str().unwrap()]);

    let engine = sandbox.path(&["engine"]);
    let reports = std::cell::RefCell::new(Vec::<Progress>::new());
    let progress = |report: Progress| reports.borrow_mut().push(report);
    let location = git
        .clone_repository_with_progress(&path_text(&remote), &engine, Some(&progress), &Cancel::new(), None)
        .unwrap();
    assert_no_launches(&git, before);
    assert_eq!(location.worktree_path.as_deref().map(|p| p.join("dir").join("b.txt").is_file()), Some(true));

    assert_eq!(references(&engine), references(&oracle));
    assert_eq!(run(&engine, &["symbolic-ref", "HEAD"]), run(&oracle, &["symbolic-ref", "HEAD"]));
    assert_eq!(tracking_config(&engine), tracking_config(&oracle));
    assert_eq!(run(&engine, &["ls-files", "-s"]), run(&oracle, &["ls-files", "-s"]));
    assert_eq!(run(&engine, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_to_string(engine.join("c.txt")).unwrap(), "c\n");
    // nothing of the transfer is left behind
    let leftovers: Vec<String> = std::fs::read_dir(&engine)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".sgd-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    let reports = reports.into_inner();
    assert!(reports.iter().any(|r| r.phase == "Receiving objects"), "{reports:?}");
    assert!(reports.iter().any(|r| r.phase == "Updating files"), "{reports:?}");
    assert!(reports.iter().any(|r| r.phase == Progress::FINISHING && !r.can_cancel));
}

#[test]
fn a_native_clone_of_an_empty_repository_has_an_unborn_branch() {
    let sandbox = Sandbox::new("a_native_clone_of_an_empty_repository_has_an_unborn_branch");
    let remote = sandbox.path(&["empty.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let git = native();
    let before = Git::cli_attempts_total();
    let engine = sandbox.path(&["engine"]);
    git.clone_repository(&path_text(&remote), &engine, &Cancel::new(), None).unwrap();
    assert_no_launches(&git, before);
    assert!(engine.join(".git").is_dir());
    assert_eq!(references(&engine), "");
    assert_eq!(run(&engine, &["remote"]).trim(), "origin");
}

#[test]
fn a_failed_or_cancelled_clone_leaves_the_destination_as_it_was() {
    let sandbox = Sandbox::new("a_failed_or_cancelled_clone_leaves_the_destination_as_it_was");
    let (remote, _) = remote_with_history(&sandbox);
    let git = native();
    let before = Git::cli_attempts_total();

    // an address that does not exist: nothing is created
    let missing = sandbox.path(&["missing.git"]);
    let target = sandbox.path(&["into", "new"]);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let error =
        git.clone_repository_with_progress(&path_text(&missing), &target, None, &Cancel::new(), None).unwrap_err();
    assert!(!is_cancelled(&error), "{error}");
    assert!(!target.exists());
    assert_eq!(std::fs::read_dir(target.parent().unwrap()).unwrap().count(), 0, "a stage folder was left");

    // an existing empty folder stays empty (and stays)
    let empty = sandbox.path(&["empty-folder"]);
    std::fs::create_dir_all(&empty).unwrap();
    git.clone_repository_with_progress(&path_text(&missing), &empty, None, &Cancel::new(), None).unwrap_err();
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);

    // cancelled before the transfer, and during it
    let cancel = Cancel::new();
    cancel.cancel();
    let error = git.clone_repository_with_progress(&path_text(&remote), &target, None, &cancel, None).unwrap_err();
    assert!(is_cancelled(&error));
    assert!(!target.exists());
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let progress = move |report: Progress| {
        if report.phase == "Receiving objects" {
            stop.cancel();
        }
    };
    let error =
        git.clone_repository_with_progress(&path_text(&remote), &target, Some(&progress), &cancel, None).unwrap_err();
    assert!(is_cancelled(&error), "{error}");
    assert!(!target.exists());
    assert_eq!(std::fs::read_dir(target.parent().unwrap()).unwrap().count(), 0, "a stage folder was left");
    assert_no_launches(&git, before);
}

/// The remote moves: a new commit, a branch, tags (one of them on an old commit), and a branch is gone.
fn advance_remote(sandbox: &Sandbox, remote: &Path) {
    let other = sandbox.path(&["other"]);
    if !other.exists() {
        run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
    }
    sandbox.write(&other, "d.txt", "d\n");
    sandbox.commit(&other, "three");
    run(&other, &["branch", "topic"]);
    run(&other, &["tag", "newer"]);
    run(&other, &["tag", "-a", "-m", "on old history", "old-annotated", "HEAD~2"]);
    run(&other, &["push", "--quiet", "origin", "main", "topic", "--tags"]);
    run(&other, &["push", "--quiet", "origin", "--delete", "feature"]);
}

/// A folder can have a colon and an @ in its name: with a slash before them it is a folder, and nothing goes by ssh.
#[cfg(unix)]
#[test]
fn a_folder_that_looks_like_an_address_for_ssh_is_a_folder() {
    let sandbox = Sandbox::new("native_folder_with_a_colon");
    let (remote, _) = remote_with_history(&sandbox);
    let mut failures = Vec::new();
    for name in ["ann@host.invalid:x y%20.git", "host.invalid:x", "a:b?c#d"] {
        let folder = sandbox.path(&["places", name]);
        for parent in ["places", "theirs", "ours"] {
            std::fs::create_dir_all(sandbox.path(&[parent])).unwrap();
        }
        run(&sandbox.root, &["clone", "-q", "--bare", &path_text(&remote), &path_text(&folder)]);
        let git = native();
        let (theirs, ours) = (sandbox.path(&["theirs", name]), sandbox.path(&["ours", name]));
        run(&sandbox.root, &["clone", "-q", &path_text(&folder), &path_text(&theirs)]);
        if let Err(error) = git.clone_repository(&path_text(&folder), &ours, &Cancel::new(), None) {
            failures.push(format!("{name}, clone: {error:#}"));
            continue;
        }
        if references(&ours) != references(&theirs) || tracking_config(&ours) != tracking_config(&theirs) {
            failures.push(format!("{name}: {}\n{}", references(&ours), references(&theirs)));
        }
        let location = git.open(&ours).unwrap();
        sandbox.write(&ours, "mine.txt", "mine\n");
        sandbox.commit(&ours, "mine");
        let branch = run(&ours, &["branch", "--show-current"]).trim().to_string();
        for (what, answer) in [
            ("connection check", git.check_remote(&location, "origin", &Cancel::new(), None)),
            ("push", git.push(&location, &branch, None, None).map(drop)),
            ("fetch", git.fetch(&location, &Cancel::new(), None).map(drop)),
            ("pull", git.pull(&location, None).map(drop)),
        ] {
            if let Err(error) = answer {
                failures.push(format!("{name}, {what}: {error:#}"));
            }
        }
        if run(&folder, &["rev-parse", &branch]) != run(&ours, &["rev-parse", "HEAD"]) {
            failures.push(format!("{name}: the push did not arrive"));
        }
    }
    assert!(failures.is_empty(), "{}\n{}", failures.len(), failures.join("\n"));
}

/// A remote that is a folder on this computer and is gone, or holds no repository: the engine says it as Git does, with the
/// name of the folder, and looks for no server (libgit2 takes `C:/gone` for a server named `C` on Windows).
#[test]
fn a_folder_that_is_gone_is_said_in_gits_words() {
    let sandbox = Sandbox::new("native_folder_that_is_gone");
    let work = sandbox.init("work");
    sandbox.write(&work, "a.txt", "a\n");
    sandbox.commit(&work, "one");
    std::fs::create_dir_all(sandbox.path(&["plain"])).unwrap();
    sandbox.write(&sandbox.root, "plain/a.txt", "a\n");
    std::fs::create_dir_all(sandbox.path(&["empty"])).unwrap();
    std::fs::write(sandbox.path(&["file"]), "text\n").unwrap();
    let place = |name: &str| path_text(&sandbox.path(&[name]));
    let as_url = |name: &str| format!("file:///{}", place(name).replace('\\', "/").trim_start_matches('/'));
    run(&work, &["remote", "add", "origin", "x"]);
    run(&work, &["config", "branch.main.remote", "origin"]);
    run(&work, &["config", "branch.main.merge", "refs/heads/main"]);
    let git = native();
    let mut rows = vec![
        (place("gone"), "gone"),
        ("../gone".to_string(), "gone"),
        (as_url("gone"), "gone"),
        (place("plain"), "plain"),
        (as_url("plain"), "plain"),
        (place("empty"), "empty"),
        (place("file"), "file"),
    ];
    if !cfg!(windows) {
        rows.push((place("ann@host.invalid:gone"), "ann@host.invalid:gone"));
    }
    for (address, name) in rows {
        run(&work, &["config", "remote.origin.url", &address]);
        let location = git.open(&work).unwrap();
        let target = sandbox.path(&["cloned"]);
        for (command, answer) in [
            (&["fetch", "origin"][..], git.fetch(&location, &Cancel::new(), None).map(drop)),
            (&["ls-remote", "origin"], git.check_remote(&location, "origin", &Cancel::new(), None)),
            (&["push", "origin", "main"], git.push(&location, "main", None, None).map(drop)),
            (&["pull", "origin", "main"], git.pull(&location, None).map(drop)),
            (
                &["clone", &address, "../theirs"],
                git.clone_repository(&address, &target, &Cancel::new(), None).map(drop),
            ),
        ] {
            let case = format!("{address}, {}", command[0]);
            let theirs = common::command().current_dir(&work).args(command).output().unwrap();
            let theirs = String::from_utf8_lossy(&theirs.stderr).into_owned();
            let said = format!("{:#}", answer.expect_err(&case));
            // (Git's clone of a path has words of its own, and it takes a file for one that names the folder of a repository)
            let gits = "does not appear to be a git repository";
            assert!(theirs.contains(gits) || command[0] == "clone" || name == "file", "{case}: {theirs}");
            let words = if name == "file" { "is a file. Name the folder of the repository instead." } else { gits };
            assert!(said.contains(words) && said.contains(name), "{case}: {said}");
            assert!(!target.exists(), "{case}");
        }
    }
}

/// Which folder a local address leads to, beside Git: `x` where only `x.git` is there, both, a `.git` that is a file. Every
/// repository has a branch with its own name, so the references say which one answered, and a push which one was written.
#[test]
fn a_local_address_leads_to_the_repository_git_finds() {
    let sandbox = Sandbox::new("native_folder_git_finds");
    let bare = |at: &Path, name: &str| {
        run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch", name, at.to_str().unwrap()]);
        let seed = sandbox.path(&["seed"]);
        run(&seed, &["push", "--quiet", at.to_str().unwrap(), &format!("main:refs/heads/{name}")]);
    };
    let with_files = |at: &Path, name: &str| {
        run(&sandbox.root, &["init", "--quiet", "--initial-branch", name, at.to_str().unwrap()]);
        run(at, &["fetch", "--quiet", sandbox.path(&["seed"]).to_str().unwrap(), "main"]);
        run(at, &["reset", "--quiet", "--hard", "FETCH_HEAD"]);
    };
    let seed = sandbox.init("seed");
    sandbox.write(&seed, "a.txt", "a\n");
    sandbox.commit(&seed, "one");
    type Build<'a> = &'a dyn Fn(&Path);
    // (the shape, how it is made in a folder of its own, and the addresses that are asked)
    let shapes: [(&str, Build<'_>, &[&str]); 9] = [
        ("bare .git", &|at| bare(&at.join("x y.git"), "longer"), &["x y", "x y/", "x y/.git", "x y.git"]),
        ("files .git", &|at| with_files(&at.join("x y.git"), "longer"), &["x y", "x y.git"]),
        (
            "plain and bare .git",
            &|at| {
                std::fs::create_dir_all(at.join("x y")).unwrap();
                std::fs::write(at.join("x y/f"), "f").unwrap();
                bare(&at.join("x y.git"), "longer");
            },
            &["x y", "x y/"],
        ),
        (
            "two bare",
            &|at| {
                bare(&at.join("x y"), "shorter");
                bare(&at.join("x y.git"), "longer");
            },
            &["x y", "x y.git"],
        ),
        (
            "files and bare .git",
            &|at| {
                with_files(&at.join("x y"), "shorter");
                bare(&at.join("x y.git"), "longer");
            },
            &["x y", "x y/.git"],
        ),
        (
            "a file and bare .git",
            &|at| {
                std::fs::write(at.join("x y"), "text\n").unwrap();
                bare(&at.join("x y.git"), "longer");
            },
            &["x y"],
        ),
        ("twice .git", &|at| bare(&at.join("x y.git.git"), "longest"), &["x y", "x y.git"]),
        (
            "a .git that is linked to one with files",
            &|at| {
                with_files(&at.join("real"), "real");
                std::fs::create_dir_all(at.join("x y")).unwrap();
                std::fs::write(at.join("x y/.git"), "gitdir: ../real/.git\n").unwrap();
            },
            &["x y", "x y/.git"],
        ),
        (
            "a linked worktree",
            &|at| {
                with_files(&at.join("real"), "real");
                run(&at.join("real"), &["worktree", "add", "--quiet", "-b", "linked", "../x y"]);
            },
            &["x y", "x y/.git"],
        ),
    ];
    let git = native();
    let cancel = Cancel::new();
    let refs = |at: &Path| run(at, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    let (mut found, mut refused) = (0, 0);
    for (number, (shape, build, asks)) in shapes.into_iter().enumerate() {
        let has_files = shape.contains("files") || shape.contains("linked");
        // (a side for Git and one for the engine)
        let sides = ["theirs", "ours"].map(|side| {
            let at = sandbox.path(&[&format!("{number}"), side, "there"]);
            std::fs::create_dir_all(&at).unwrap();
            build(&at);
            let work = at.with_file_name("work");
            with_files(&work, "main");
            (at, work)
        });
        let [their_work, our_work] = [&sides[0].1, &sides[1].1];
        for (at, ask) in asks.iter().enumerate() {
            for form in ["path", "url", "relative"] {
                if form == "relative" && at > 0 {
                    continue;
                }
                let case = format!("{shape}, {ask}, {form}");
                // (a remote of its own each time)
                let remote = format!("{form}-{at}");
                let [their_address, our_address] = sides.each_ref().map(|(there, work)| {
                    let whole = path_text(&there.join(ask));
                    let address = match form {
                        "relative" => format!("../there/{ask}"),
                        "url" => format!("file:///{}", whole.trim_start_matches('/').replace(' ', "%20")),
                        _ => whole,
                    };
                    run(work, &["remote", "add", &remote, &address]);
                    run(work, &["config", "branch.main.remote", &remote]);
                    run(work, &["config", "branch.main.merge", "refs/heads/main"]);
                    address
                });
                let runs = |command: &[&str]| {
                    common::command().current_dir(their_work).args(command).output().unwrap().status.success()
                };
                let location = git.open(our_work).unwrap();
                let theirs = runs(&["fetch", "--quiet", &remote]);
                let ours = git.fetch(&location, &cancel, None);
                assert_eq!(ours.is_ok(), theirs, "{case}: {ours:?}");
                let checked = git.check_remote(&location, &remote, &cancel, None);
                assert_eq!(checked.is_ok(), theirs, "{case}: {checked:?}");
                let pushed = git.push(&location, "main", None, None).map(drop).map_err(|error| format!("{error:#}"));
                if has_files {
                    // (a push into a repository with files is refused, by the name of the folder that was found)
                    let said = pushed.expect_err(&case);
                    assert!(
                        said.contains("is a repository with a working tree") && said.contains("x y"),
                        "{case}: {said}"
                    );
                } else {
                    assert_eq!(pushed.is_ok(), runs(&["push", "--quiet", &remote, "main"]), "{case}: {pushed:?}");
                }
                assert_eq!(refs(our_work), refs(their_work), "{case}");
                found += usize::from(theirs);
                refused += usize::from(!theirs);
                // (Git's clone of a path is stricter where a slash ends it, and passes over a file of that name)
                if form == "relative" || form == "path" && (ask.ends_with('/') || shape == "a file and bare .git") {
                    continue;
                }
                let into = [their_work, our_work].map(|work| work.with_file_name(format!("cloned-{remote}")));
                let theirs = runs(&["clone", "--quiet", &their_address, into[0].to_str().unwrap()]);
                let ours = git.clone_repository(&our_address, &into[1], &cancel, None);
                assert_eq!(ours.is_ok(), theirs, "{case}: {:?}", ours.err());
                if theirs {
                    assert_eq!(refs(&into[1]), refs(&into[0]), "{case}");
                    let kept = run(&into[1], &["config", "remote.origin.url"]);
                    assert_eq!(kept.trim(), our_address, "{case}: the address as it was typed");
                }
            }
        }
        // (which one the pushes went to)
        for name in ["x y", "x y.git", "x y.git.git", "real"] {
            let [theirs, ours] = sides.each_ref().map(|(there, _)| there.join(name));
            if theirs.join("HEAD").exists() || theirs.join(".git").exists() {
                assert_eq!(refs(&ours), refs(&theirs), "{shape}, {name}");
            }
        }
    }
    println!("{found} found, {refused} refused");
    assert!(found > 35 && refused >= 6, "{found}, {refused}");
}

#[test]
fn a_native_fetch_gives_the_references_git_gives() {
    let sandbox = Sandbox::new("a_native_fetch_gives_the_references_git_gives");
    let (remote, _) = remote_with_history(&sandbox);
    let (oracle, engine) = twins(&sandbox, &remote);
    for directory in [&oracle, &engine] {
        run(directory, &["config", "fetch.prune", "true"]);
    }
    advance_remote(&sandbox, &remote);
    run(&oracle, &["fetch", "--quiet", "--atomic"]);

    let git = native();
    let before = Git::cli_attempts_total();
    let location = git.open(&engine).unwrap();
    git.fetch(&location, &Cancel::new(), None).unwrap();
    assert_no_launches(&git, before);

    assert_eq!(references(&engine), references(&oracle));
    let heads = references(&engine);
    assert!(heads.contains("refs/remotes/origin/topic"), "{heads}");
    assert!(!heads.contains("refs/remotes/origin/feature"), "pruned: {heads}");
    assert!(heads.contains("refs/tags/newer") && heads.contains("refs/tags/old-annotated"), "{heads}");
    assert!(engine.join(".git").join("FETCH_HEAD").is_file());
    let fetch_head = std::fs::read_to_string(engine.join(".git").join("FETCH_HEAD")).unwrap();
    assert!(fetch_head.contains("branch 'topic' of "), "{fetch_head}");
    // the checkout is untouched
    assert_eq!(run(&engine, &["status", "--porcelain"]), "");
    // and the repository is sound
    run(&engine, &["fsck", "--no-dangling"]);
}

#[test]
fn a_fetch_with_nothing_new_changes_nothing() {
    let sandbox = Sandbox::new("a_fetch_with_nothing_new_changes_nothing");
    let (remote, _) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    let git = native();
    let location = git.open(&engine).unwrap();
    let before = references(&engine);
    git.fetch(&location, &Cancel::new(), None).unwrap();
    assert_eq!(references(&engine), before);
}

#[test]
fn a_fetch_that_cannot_fast_forward_changes_no_reference_at_all() {
    let sandbox = Sandbox::new("a_fetch_that_cannot_fast_forward_changes_no_reference_at_all");
    let (remote, _) = remote_with_history(&sandbox);
    let (oracle, engine) = twins(&sandbox, &remote);
    // a refspec without `+`: a rewritten branch is refused, and with --atomic so is everything else
    for directory in [&oracle, &engine] {
        run(directory, &["config", "remote.origin.fetch", "refs/heads/*:refs/remotes/origin/*"]);
    }
    let other = sandbox.path(&["other"]);
    run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
    run(&other, &["reset", "--quiet", "--hard", "HEAD~1"]);
    sandbox.write(&other, "rewritten.txt", "r\n");
    sandbox.commit(&other, "rewritten");
    run(&other, &["branch", "extra"]);
    run(&other, &["push", "--quiet", "--force", "origin", "main", "extra"]);

    let before = references(&engine);
    assert!(
        common::command()
            .current_dir(&oracle)
            .args(["-c", "credential.helper=", "fetch", "--quiet", "--atomic"])
            .output()
            .map(|output| !output.status.success())
            .unwrap()
    );
    assert_eq!(references(&oracle), before, "the oracle changed a reference");

    let git = native();
    let location = git.open(&engine).unwrap();
    let error = git.fetch(&location, &Cancel::new(), None).unwrap_err();
    assert!(error.to_string().contains("non-fast-forward"), "{error}");
    assert_eq!(references(&engine), before);
}

#[test]
fn a_cancelled_fetch_changes_no_reference_and_no_pack() {
    let sandbox = Sandbox::new("a_cancelled_fetch_changes_no_reference_and_no_pack");
    let (remote, seed) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    // enough new data that the pack takes several steps
    sandbox.write(&seed, "big/readme.txt", "x\n");
    for index in 0..300 {
        sandbox.write(
            &seed,
            &format!("big/file{index}.txt"),
            &format!("{}\n", "content ".repeat(200) + &index.to_string()),
        );
    }
    sandbox.commit(&seed, "bulk");
    run(&seed, &["push", "--quiet", "origin", "main"]);

    let git = native();
    let location = git.open(&engine).unwrap();
    let refs_before = references(&engine);
    let packs_before = packs(&engine);

    // before the transfer
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(is_cancelled(&git.fetch(&location, &cancel, None).unwrap_err()));
    assert_eq!(references(&engine), refs_before);
    assert_eq!(packs(&engine), packs_before);

    // during the pack
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let seen = Cell::new(false);
    let progress = |report: Progress| {
        if report.phase == "Receiving objects" {
            seen.set(true);
            stop.cancel();
        }
    };
    let error = git.fetch_with_progress(&location, Some(&progress), &cancel, None).unwrap_err();
    assert!(seen.get(), "no pack progress was reported");
    assert!(is_cancelled(&error), "{error}");
    assert_eq!(references(&engine), refs_before);
    assert_eq!(packs(&engine), packs_before, "a cancelled transfer left a pack");

    // after the download, before the references change: the references stay, the complete pack may
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let seen = Cell::new(false);
    let progress = |report: Progress| {
        if report.phase == "Checking connectivity" {
            seen.set(true);
            stop.cancel();
        }
    };
    let error = git.fetch_with_progress(&location, Some(&progress), &cancel, None).unwrap_err();
    assert!(seen.get());
    assert!(is_cancelled(&error));
    assert_eq!(references(&engine), refs_before);
    run(&engine, &["fsck", "--no-dangling"]);

    // and a later fetch completes
    git.fetch(&location, &Cancel::new(), None).unwrap();
    assert_ne!(references(&engine), refs_before);
    assert_eq!(run(&engine, &["rev-parse", "origin/main"]), run(&seed, &["rev-parse", "main"]));
}

/// G2 finding 6: `remote.<name>.pruneTags` alone deleted local tags that the remote no longer has; Git deletes nothing
/// unless pruning is on, and then deletes the tags too.
#[test]
fn prune_tags_alone_deletes_nothing_and_with_prune_deletes_the_tags_like_git() {
    let sandbox = Sandbox::new("prune_tags_alone");
    let (remote, _) = remote_with_history(&sandbox);
    run(&remote, &["tag", "-d", "light"]);
    for (setting, deleted) in [
        (&[("remote.origin.pruneTags", "true")][..], false),
        (&[("remote.origin.pruneTags", "true"), ("remote.origin.prune", "true")][..], true),
    ] {
        let (oracle, engine) = twins(&sandbox, &remote.clone());
        // twins() clones the remote as it is now: put the tag back locally, as a clone made before the deletion has it
        for directory in [&oracle, &engine] {
            run(directory, &["tag", "light", "main"]);
            for (key, value) in setting {
                run(directory, &["config", key, value]);
            }
        }
        run(&oracle, &["fetch", "--quiet"]);
        let git = native();
        let location = git.open(&engine).unwrap();
        git.fetch(&location, &Cancel::new(), None).unwrap();
        let tags = run(&engine, &["tag", "--list"]);
        assert_eq!(tags, run(&oracle, &["tag", "--list"]), "the tags differ from Git's");
        assert_eq!(!tags.lines().any(|tag| tag == "light"), deleted, "{setting:?}: {tags}");
        let _ = std::fs::remove_dir_all(&oracle);
        let _ = std::fs::remove_dir_all(&engine);
    }
}

#[test]
fn a_native_push_publishes_a_branch_and_sets_the_upstream_like_git() {
    let sandbox = Sandbox::new("a_native_push_publishes_a_branch_and_sets_the_upstream_like_git");
    let (remote, _) = remote_with_history(&sandbox);
    let (oracle, engine) = twins(&sandbox, &remote);
    let oracle_remote = sandbox.path(&["oracle-remote.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", remote.to_str().unwrap(), oracle_remote.to_str().unwrap()]);
    run(&oracle, &["remote", "set-url", "origin", oracle_remote.to_str().unwrap()]);
    for (directory, name) in [(&oracle, "oracle"), (&engine, "engine")] {
        run(directory, &["switch", "--quiet", "-c", "release/new"]);
        sandbox.write(directory, "new.txt", &format!("{name}\n"));
        run(directory, &["add", "-A"]);
        run_with_date(directory, "publish");
    }
    run(&oracle, &["push", "--quiet", "--set-upstream", "origin", "refs/heads/release/new:refs/heads/release/new"]);

    let git = native();
    let before = Git::cli_attempts_total();
    let location = git.open(&engine).unwrap();
    git.push(&location, "release/new", Some("origin"), None).unwrap();
    assert_no_launches(&git, before);

    let engine_tip = run(&engine, &["rev-parse", "release/new"]).trim().to_string();
    assert_eq!(run(&remote, &["rev-parse", "release/new"]).trim(), engine_tip);
    assert_eq!(without_url(&tracking_config(&engine)), without_url(&tracking_config(&oracle)));
    assert!(tracking_config(&engine).contains("branch.release/new.merge refs/heads/release/new"));
    assert_eq!(run(&engine, &["rev-parse", "origin/release/new"]).trim(), engine_tip);

    // the next push goes to the upstream, and a fast-forward is fine
    sandbox.write(&engine, "more.txt", "m\n");
    let next = sandbox.commit(&engine, "more");
    git.push(&location, "release/new", None, None).unwrap();
    assert_eq!(run(&remote, &["rev-parse", "release/new"]).trim(), next);
    assert_eq!(run(&engine, &["rev-parse", "origin/release/new"]).trim(), next);
}

fn run_with_date(directory: &Path, message: &str) {
    common::run_with(
        &[("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z"), ("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")],
        directory,
        &["commit", "--quiet", "-m", message],
    );
}

#[test]
fn a_push_that_is_not_a_fast_forward_is_refused_and_the_remote_is_unchanged() {
    let sandbox = Sandbox::new("a_push_that_is_not_a_fast_forward_is_refused_and_the_remote_is_unchanged");
    let (remote, _) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    advance_remote(&sandbox, &remote);
    sandbox.write(&engine, "mine.txt", "m\n");
    sandbox.commit(&engine, "mine");
    let remote_before = references(&remote);

    let git = native();
    let location = git.open(&engine).unwrap();
    let error = git.push(&location, "main", None, None).unwrap_err();
    assert!(error.to_string().contains("non-fast-forward"), "{error}");
    assert_eq!(references(&remote), remote_before);
}

fn rewrite_of(engine: &Path, expected: &str) -> RemoteRewrite {
    RemoteRewrite {
        branch: "main".into(),
        local_commit: run(engine, &["rev-parse", "HEAD"]).trim().to_string(),
        remote: "origin".into(),
        remote_ref: "refs/heads/main".into(),
        expected_remote_commit: expected.to_string(),
        push_url: run(engine, &["remote", "get-url", "--push", "origin"]).trim().to_string(),
    }
}

#[test]
fn a_force_with_lease_rewrites_the_branch_the_lease_names_and_refuses_a_moved_one() {
    let sandbox = Sandbox::new("a_force_with_lease_rewrites_the_branch_the_lease_names_and_refuses_a_moved_one");
    let (remote, _) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    let git = native();
    let before = Git::cli_attempts_total();
    let location = git.open(&engine).unwrap();
    let expected = run(&remote, &["rev-parse", "main"]).trim().to_string();

    // amend the last commit
    sandbox.write(&engine, "amended.txt", "x\n");
    run(&engine, &["add", "-A"]);
    run(&engine, &["commit", "--quiet", "--amend", "-m", "two, amended"]);
    let rewrite = rewrite_of(&engine, &expected);

    // a second actor moves the remote first: the lease is stale, nothing is replaced
    let other = sandbox.path(&["other"]);
    run(&sandbox.root, &["clone", "--quiet", remote.to_str().unwrap(), other.to_str().unwrap()]);
    sandbox.write(&other, "theirs.txt", "t\n");
    let theirs = sandbox.commit(&other, "theirs");
    run(&other, &["push", "--quiet", "origin", "main"]);
    let error = git.rewrite_remote(&location, &rewrite, None, &Cancel::new(), None).unwrap_err();
    assert!(error.to_string().contains("stale info"), "{error}");
    assert_eq!(run(&remote, &["rev-parse", "main"]).trim(), theirs);

    // with the lease the remote really has, the rewrite goes through
    let rewrite = RemoteRewrite { expected_remote_commit: theirs.clone(), ..rewrite };
    // `theirs` is not in the engine's history: the divergence is one commit each way, which is small
    git.fetch(&location, &Cancel::new(), None).unwrap();
    git.rewrite_remote(&location, &rewrite, None, &Cancel::new(), None).unwrap();
    assert_eq!(run(&remote, &["rev-parse", "main"]).trim(), rewrite.local_commit);
    assert_eq!(run(&engine, &["rev-parse", "origin/main"]).trim(), rewrite.local_commit);
    assert_no_launches(&git, before);
}

#[test]
fn a_rewrite_checks_what_it_was_prepared_for() {
    let sandbox = Sandbox::new("a_rewrite_checks_what_it_was_prepared_for");
    let (remote, _) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    let git = native();
    let location = git.open(&engine).unwrap();
    let expected = run(&remote, &["rev-parse", "main"]).trim().to_string();
    let good = rewrite_of(&engine, &expected);
    let remote_before = references(&remote);

    let moved_head = RemoteRewrite { local_commit: "0".repeat(40), ..good.clone() };
    assert!(git.rewrite_remote(&location, &moved_head, None, &Cancel::new(), None).is_err());
    let other_branch = RemoteRewrite { branch: "feature".into(), ..good.clone() };
    assert!(git.rewrite_remote(&location, &other_branch, None, &Cancel::new(), None).is_err());
    let other_ref = RemoteRewrite { remote_ref: "refs/heads/feature".into(), ..good.clone() };
    assert_eq!(
        git.rewrite_remote(&location, &other_ref, None, &Cancel::new(), None).unwrap_err().to_string(),
        "The upstream changed. Review the current target before rewriting it."
    );
    let other_url = RemoteRewrite { push_url: "https://elsewhere.example.com/x.git".into(), ..good.clone() };
    assert_eq!(
        git.rewrite_remote(&location, &other_url, None, &Cancel::new(), None).unwrap_err().to_string(),
        "The upstream changed. Review the current target before rewriting it."
    );
    let cancelled = Cancel::new();
    cancelled.cancel();
    assert!(is_cancelled(&git.rewrite_remote(&location, &good, None, &cancelled, None).unwrap_err()));
    assert_eq!(references(&remote), remote_before);
}

#[test]
fn a_push_into_a_repository_that_would_run_something_is_refused() {
    let sandbox = Sandbox::new("a_push_into_a_repository_that_would_run_something_is_refused");
    let (remote, _) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    let git = native();
    let location = git.open(&engine).unwrap();
    let push = |target: &Path| {
        run(&engine, &["remote", "set-url", "origin", target.to_str().unwrap()]);
        sandbox.write(&engine, "p.txt", &format!("{}\n", target.display()));
        sandbox.commit(&engine, "p");
        git.push(&location, "main", None, None)
    };

    // a repository with a working tree
    let non_bare = sandbox.init("non-bare");
    sandbox.write(&non_bare, "x.txt", "x\n");
    sandbox.commit(&non_bare, "x");
    let error = push(&non_bare).unwrap_err();
    assert!(network_refused(&error).is_some_and(|refusal| refusal.setting == "local push"), "{error}");

    // hooks (a .sample file is not a hook), and settings that ask for more than is done here
    let hooked = sandbox.path(&["hooked.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", remote.to_str().unwrap(), hooked.to_str().unwrap()]);
    let hook = hooked.join("hooks").join("pre-receive");
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    let error = push(&hooked).unwrap_err();
    assert!(network_refused(&error).is_some_and(|refusal| refusal.setting == "hooks/pre-receive"), "{error}");
    std::fs::remove_file(&hook).unwrap();
    std::fs::write(hooked.join("hooks").join("pre-receive.sample"), "#!/bin/sh\n").unwrap();
    run(&hooked, &["config", "receive.fsckObjects", "true"]);
    let error = push(&hooked).unwrap_err();
    assert!(network_refused(&error).is_some_and(|refusal| refusal.setting == "receive.fsckObjects"), "{error}");

    // a plain bare repository is fine
    let plain = sandbox.path(&["plain.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", remote.to_str().unwrap(), plain.to_str().unwrap()]);
    push(&plain).unwrap();
    assert_eq!(run(&plain, &["rev-parse", "main"]), run(&engine, &["rev-parse", "main"]));
}

/// G2 finding 5: the engine runs the hook through lane C's hook runner (`native_push_hooks.rs`). Where there is no `sh`
/// to run it (this binary's engine has no Git for Windows installation), the push is refused before anything is sent.
/// Windows only: every other system has `sh`.
#[cfg(windows)]
#[test]
fn a_pre_push_hook_with_no_shell_to_run_it_refuses_the_push_before_anything_is_sent() {
    let sandbox = Sandbox::new("a_pre_push_hook_with_no_shell");
    let (remote, _) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    let git = native();
    let location = git.open(&engine).unwrap();
    sandbox.write(&engine, "h.txt", "h\n");
    sandbox.commit(&engine, "h");
    std::fs::write(engine.join(".git").join("hooks").join("pre-push"), "#!/bin/sh\nexit 1\n").unwrap();
    let before = references(&remote);
    let error = git.push(&location, "main", None, None).unwrap_err();
    let text = format!("{error}");
    assert!(text.contains("pre-push") && text.contains("sh"), "{text}");
    assert_eq!(references(&remote), before);
}

/// The address of a clone from a folder is the one that was typed: with a `\\` in it, too, which is a letter of the name on Linux
/// and macOS and the separator that Windows writes. A fetch by it finds the folder again.
#[test]
fn a_clone_from_a_folder_keeps_its_address_as_typed() {
    let sandbox = Sandbox::new("clone_typed_folder");
    let name = if cfg!(windows) { "from" } else { "fr\\om" };
    let from = sandbox.init(name);
    sandbox.write(&from, "a.txt", "one\n");
    sandbox.commit(&from, "one");
    let typed = from.to_str().unwrap();
    let addresses = [typed.to_string(), format!("{typed}{}", std::path::MAIN_SEPARATOR)];
    for (number, address) in addresses.iter().enumerate() {
        let [ours, theirs] = ["ours", "theirs"].map(|side| sandbox.path(&[&format!("{side}{number}")]));
        run(&sandbox.root, &["clone", "--quiet", address, theirs.to_str().unwrap()]);
        let git = native();
        let place = git.clone_repository(address, &ours, &Cancel::new(), None).expect("clone");
        let [told, expected] = [&ours, &theirs].map(|clone| run(clone, &["config", "remote.origin.url"]));
        assert_eq!(told, expected);
        run(&ours, &["fetch", "--quiet"]);
        drop(place);
    }
}

/// G2 finding 8: `url.<base>.insteadOf` decides where the engine connects, and the clone keeps the address as typed.
#[test]
fn instead_of_is_applied_to_clone_fetch_and_push_and_the_clone_keeps_the_typed_address() {
    let sandbox = Sandbox::new("instead_of");
    let (remote, _) = remote_with_history(&sandbox);
    // the rule is the test home's own (`common::MIRROR`): written before any test ran, never while Git reads it
    let folder = sandbox.root.file_name().unwrap().to_string_lossy().into_owned();
    let typed = format!("{}{folder}/remote.git", common::MIRROR);
    let oracle = sandbox.path(&["oracle"]);
    run(&sandbox.root, &["clone", "--quiet", &typed, oracle.to_str().unwrap()]);

    let git = native();
    let before = Git::cli_attempts_total();
    let engine = sandbox.path(&["engine"]);
    let location = git.clone_repository(&typed, &engine, &Cancel::new(), None).unwrap();
    assert_no_launches(&git, before);
    assert_eq!(run(&engine, &["config", "remote.origin.url"]).trim(), typed, "the typed address is kept");
    assert_eq!(run(&oracle, &["config", "remote.origin.url"]).trim(), typed);
    assert_eq!(references(&engine), references(&oracle));

    // fetch and push go through the rewritten address
    advance_remote(&sandbox, &remote);
    git.fetch(&location, &Cancel::new(), None).unwrap();
    assert_eq!(run(&engine, &["rev-parse", "origin/main"]), run(&remote, &["rev-parse", "main"]));
    run(&engine, &["merge", "--quiet", "--ff-only", "origin/main"]);
    sandbox.write(&engine, "pushed.txt", "p\n");
    let tip = sandbox.commit(&engine, "pushed");
    run(&engine, &["branch", "--set-upstream-to=origin/main"]);
    git.push(&location, "main", None, None).unwrap();
    assert_eq!(run(&remote, &["rev-parse", "main"]).trim(), tip);
}

/// G2 finding 9: Git fetches from the first address of a remote and pushes to all of them; libgit2 reports the last.
#[test]
fn a_remote_with_several_addresses_fetches_from_the_first_and_refuses_to_push() {
    let sandbox = Sandbox::new("several_addresses");
    let (remote, _) = remote_with_history(&sandbox);
    let stale = sandbox.path(&["stale.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", remote.to_str().unwrap(), stale.to_str().unwrap()]);
    let (oracle, engine) = twins(&sandbox, &remote);
    advance_remote(&sandbox, &remote);
    for directory in [&oracle, &engine] {
        run(directory, &["config", "--add", "remote.origin.url", stale.to_str().unwrap()]);
    }
    run(&oracle, &["fetch", "--quiet"]);
    let git = native();
    let location = git.open(&engine).unwrap();
    git.fetch(&location, &Cancel::new(), None).unwrap();
    assert_eq!(references(&engine), references(&oracle), "the first address was not the one fetched from");
    assert_eq!(run(&engine, &["rev-parse", "origin/main"]), run(&remote, &["rev-parse", "main"]));

    sandbox.write(&engine, "s.txt", "s\n");
    sandbox.commit(&engine, "s");
    let before = references(&remote);
    let error = git.push(&location, "main", None, None).unwrap_err();
    assert!(network_refused(&error).is_some_and(|refusal| refusal.setting == "remote.origin.pushurl"), "{error}");
    assert_eq!(references(&remote), before);
    assert_eq!(references(&stale), references(&stale));
}

#[test]
fn a_remote_helper_address_is_refused_by_name() {
    let sandbox = Sandbox::new("a_remote_helper_address_is_refused_by_name");
    let (remote, _) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    let git = native();
    let location = git.open(&engine).unwrap();
    run(&engine, &["remote", "set-url", "origin", "ext::sh -c touch% /tmp/x"]);
    let error = git.fetch(&location, &Cancel::new(), None).unwrap_err();
    assert!(network_refused(&error).is_some_and(|refusal| refusal.setting == "remote helper"), "{error}");
    run(&engine, &["remote", "set-url", "origin", "git@example.invalid:owner/repo.git"]);
    run(&engine, &["config", "core.sshCommand", "false"]);
    let error = git.fetch(&location, &Cancel::new(), None).unwrap_err();
    // (the program is started, and says nothing: native_ssh_program.rs has the rest)
    assert!(error.to_string().starts_with("fatal: Could not read from remote repository."), "{error}");
    run(&engine, &["config", "--unset", "core.sshCommand"]);
    run(&engine, &["remote", "set-url", "origin", "https://example.invalid/repo.git"]);
    run(&engine, &["config", "http.sslVerify", "false"]);
    let error = git.fetch(&location, &Cancel::new(), None).unwrap_err();
    assert!(network_refused(&error).is_some_and(|refusal| refusal.setting == "http.sslVerify"), "{error}");
    run(&engine, &["config", "http.sslVerify", "true"]);
    run(&engine, &["config", "http.sslCert", "client.pem"]);
    let error = git.fetch(&location, &Cancel::new(), None).unwrap_err();
    assert!(network_refused(&error).is_some_and(|refusal| refusal.setting == "http.sslCert"), "{error}");
    assert_eq!(git.processes_started(), 0);
}

#[test]
fn the_remote_lists_and_pages_are_read_without_git() {
    let sandbox = Sandbox::new("the_remote_lists_and_pages_are_read_without_git");
    let (remote, _) = remote_with_history(&sandbox);
    let (_, engine) = twins(&sandbox, &remote);
    run(&engine, &["remote", "add", "github", "git@github.com:example/project.git"]);
    run(&engine, &["remote", "add", "web", "https://user:secret@example.com/team/repo.git"]);
    let git = native();
    let before = Git::cli_attempts_total();
    let location = git.open(&engine).unwrap();
    assert_eq!(git.list_remotes(&location).unwrap(), ["github", "origin", "web"]);
    assert_eq!(git.get_remote_page_for(&location, "origin").unwrap(), None);
    assert_eq!(git.get_remote_page_for(&location, "web").unwrap().as_deref(), Some("https://example.com/team/repo"));
    assert_eq!(
        git.get_remote_page_for(&location, "github").unwrap().as_deref(),
        Some("https://github.com/example/project")
    );
    run(&engine, &["config", "branch.main.remote", "github"]);
    assert_eq!(
        git.get_remote_page(&location, Some("main")).unwrap().as_deref(),
        Some("https://github.com/example/project")
    );
    let error = git.get_remote_page_for(&location, "nope").unwrap_err();
    assert!(error.to_string().contains("No such remote"), "{error}");
    assert_no_launches(&git, before);
}
