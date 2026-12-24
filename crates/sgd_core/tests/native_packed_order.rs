//! A `packed-refs` that says it is sorted and is not: no program writes one, and readers disagree about it. It is not rewritten,
//! no reference changes, and the person hears which lines they are. What Git and libgit2 write is never taken for one.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, PACKED_REFS_NOT_IN_ORDER, WriteKind};
use std::path::{Path, PathBuf};

const REFUSED: &str = "has lines Git would not write";

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

/// A server and a clone of it with branches and tags whose names test the order, and settings that prune.
fn pair(sandbox: &Sandbox, name: &str) -> (PathBuf, PathBuf) {
    let server = sandbox.init(&format!("{name}-server"));
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    for branch in ["a", "a-b", "a.b", "ab/c", "A2", "gone", "z"] {
        run(&server, &["branch", branch]);
    }
    run(&server, &["tag", "-a", "v1", "-m", "annotated"]);
    run(&server, &["tag", "light"]);
    let clone = sandbox.path(&[name]);
    run(&sandbox.root, &["clone", "-q", &server.to_string_lossy(), &clone.to_string_lossy()]);
    run(&clone, &["config", "fetch.prune", "true"]);
    run(&clone, &["branch", "side"]);
    (server, clone)
}

fn packed(clone: &Path) -> PathBuf {
    clone.join(".git").join("packed-refs")
}

fn listed(folder: &Path) -> Option<String> {
    let output = common::command().current_dir(folder).args(["for-each-ref"]).output().unwrap();
    output.status.success().then(|| String::from_utf8(output.stdout).unwrap())
}

fn copied(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copied(&entry.path(), &target)
        } else {
            _ = std::fs::copy(entry.path(), target).unwrap()
        }
    }
}

#[test]
fn files_that_other_programs_write_are_taken_as_git_takes_them() {
    let sandbox = Sandbox::new("packed_order_good");
    let lines = |clone: &Path| -> Vec<String> {
        std::fs::read_to_string(packed(clone)).unwrap().lines().skip(1).map(str::to_string).collect()
    };
    type Make<'a> = &'a dyn Fn(&Path);
    let kinds: [(&str, Make); 7] = [
        ("clone", &|_| {}),
        ("pack-refs", &|clone| _ = run(clone, &["pack-refs", "--all"])),
        ("gc", &|clone| _ = run(clone, &["gc", "-q"])),
        ("libgit2", &|clone| {
            git2::Repository::open(clone).unwrap().refdb().unwrap().compress().unwrap();
            assert!(!clone.join(".git/refs/heads/side").exists());
        }),
        ("no-header", &|clone| {
            run(clone, &["pack-refs", "--all"]);
            std::fs::write(packed(clone), lines(clone).join("\n") + "\n").unwrap();
        }),
        // (without the word any order is good: here the references of the last line come first)
        ("not-sorted", &|clone| {
            run(clone, &["pack-refs", "--all"]);
            let mut entries: Vec<String> = Vec::new();
            for line in lines(clone) {
                match entries.last_mut() {
                    Some(entry) if line.starts_with('^') => *entry += &format!("\n{line}"),
                    _ => entries.push(line),
                }
            }
            entries.reverse();
            let text = format!("# pack-refs with: peeled fully-peeled \n{}\n", entries.join("\n"));
            std::fs::write(packed(clone), text).unwrap();
        }),
        // (by hand, with the first line that JGit writes: no JGit is run here)
        ("jgit", &|clone| {
            run(clone, &["pack-refs", "--all"]);
            std::fs::write(packed(clone), format!("# pack-refs with: peeled\n{}\n", lines(clone).join("\n"))).unwrap();
        }),
    ];
    for (name, make) in kinds {
        let (server, ours) = pair(&sandbox, name);
        make(&ours);
        let theirs = sandbox.path(&[&format!("{name}-git")]);
        copied(&ours, &theirs);
        run(&server, &["branch", "-D", "gone"]);
        run(&server, &["branch", "later"]);
        let git = native();
        let location = git.open(&ours).unwrap();
        assert_eq!(git.write_blocked(&location, WriteKind::Fetch), None, "{name}");
        let before = git.branches(&location);
        assert!(!format!("{before:?}").contains(REFUSED), "{name}: {before:?}");
        let fetched = common::command().current_dir(&theirs).args(["fetch", "-q"]).output().unwrap().status.success();
        let answer = git.fetch(&location, &Cancel::new(), None);
        assert!(!format!("{answer:?}").contains(REFUSED), "{name}: {answer:?}");
        println!("{name}: Git {fetched}, ours {:?}", answer.as_ref().map(|_| ()).map_err(|error| error.to_string()));
        assert!(fetched && answer.is_ok(), "{name}: Git {fetched}, ours {answer:?}");
        assert_eq!(listed(&ours), listed(&theirs), "{name}");
        let names: Vec<String> = git.branches(&location).unwrap().into_iter().map(|branch| branch.name).collect();
        assert_eq!(names.join("\n"), run(&ours, &["branch", "--format=%(refname:short)"]).trim(), "{name}");
    }
}

#[test]
fn packed_refs_that_are_not_in_order_are_not_rewritten() {
    let sandbox = Sandbox::new("packed_order_bad");
    for (name, sorted, line, at_end) in [
        ("order", true, "refs/heads/side", true),
        ("twice", true, "refs/heads/side", false),
        ("twice-unsorted", false, "refs/heads/side", true),
        ("upstream", true, "refs/remotes/origin/main", true),
        ("upstream-twice", true, "refs/remotes/origin/main", false),
        // (Git counts a line whose name no reference can have in the order, too)
        ("broken-name", true, "refs/heads/odd~name", true),
    ] {
        let (server, ours) = pair(&sandbox, name);
        run(&ours, &["pack-refs", "--all"]);
        sandbox.write(&server, "a.txt", "b\n");
        sandbox.commit(&server, "two");
        run(&ours, &["fetch", "-q"]);
        // (another commit than the name has)
        let which = if line.contains("remotes") { "HEAD" } else { "origin/HEAD" };
        let other = run(&ours, &["rev-parse", which]).trim().to_string();
        let mut text = std::fs::read_to_string(packed(&ours)).unwrap();
        let added = format!("{other} {line}\n");
        if at_end {
            text += &added;
        } else {
            let own = format!(" {line}\n");
            let after = text.find(&own).unwrap() + own.len();
            text.insert_str(after, &added);
        }
        if !sorted {
            text = text.replacen(" sorted ", " ", 1);
        }
        std::fs::write(packed(&ours), &text).unwrap();
        // what a fetch would write there: names that differ in capitals only, one to prune, one that is new
        run(&ours, &["config", "core.ignorecase", "true"]);
        run(&server, &["branch", "-D", "gone"]);
        run(&server, &["branch", "later"]);
        run(&server, &["branch", "LATER"]);
        sandbox.write(&ours, "new.txt", "new\n");
        let state = || {
            let mut files = Vec::new();
            let mut folders = vec![ours.join(".git/refs"), ours.join(".git/logs")];
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(folder).unwrap().flatten() {
                    if entry.path().is_dir() {
                        folders.push(entry.path());
                    } else {
                        files.push((entry.path(), std::fs::read(entry.path()).unwrap()));
                    }
                }
            }
            files.sort();
            (std::fs::read_to_string(packed(&ours)).unwrap(), std::fs::read(ours.join(".git/HEAD")).unwrap(), files)
        };
        let before = state();
        let git = native();
        let location = git.open(&ours).unwrap();
        let never = Cancel::new();

        // it opens, with its files and its history
        let status = git.status(&location).unwrap();
        assert_eq!(status.head.as_deref(), Some(run(&ours, &["rev-parse", "HEAD"]).trim()), "{name}");
        // (a name is looked up as Git does it, by halves)
        let apart = run(&ours, &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"]);
        assert_eq!(format!("{}\t{}", status.ahead, status.behind), apart.trim(), "{name}");
        assert_eq!(git.count_commits(&location, status.head.as_deref().unwrap()).unwrap(), 1, "{name}");
        assert_eq!(git.write_blocked(&location, WriteKind::Fetch), Some(PACKED_REFS_NOT_IN_ORDER), "{name}");
        assert_eq!(git.write_blocked(&location, WriteKind::Stage), None, "{name}");

        // what lists or changes references names the lines
        let answers: [(&str, anyhow::Result<()>); 8] = [
            ("fetch", git.fetch(&location, &never, None).map(drop)),
            ("pull", git.pull(&location, None).map(drop)),
            ("push", git.push(&location, "main", None, None).map(drop)),
            ("delete", git.delete_branch(&location, "a")),
            ("create", git.create_branch(&location, "fresh")),
            ("branches", git.branches(&location).map(drop)),
            ("tips", git.list_branch_tips(&location).map(drop)),
            ("details", git.read_branch_details(&location, &never).map(drop)),
        ];
        for (what, answer) in answers {
            let said = format!("{:#}", answer.expect_err(what));
            assert!(said.contains(REFUSED) && said.contains(line), "{name}, {what}: {said}");
            assert!(said.contains("Nothing was changed."), "{name}, {what}: {said}");
        }
        assert!(state() == before, "{name}: something changed");

        // once the line is gone, everything goes on
        let good: Vec<&str> = text.lines().filter(|have| **have != *added.trim_end()).collect();
        std::fs::write(packed(&ours), good.join("\n") + "\n").unwrap();
        run(&ours, &["config", "core.ignorecase", "false"]);
        git.status(&location).unwrap();
        assert_eq!(git.write_blocked(&location, WriteKind::Fetch), None, "{name}");
        git.fetch(&location, &never, None).unwrap();
        let now = common::command().current_dir(&ours).args(["rev-parse", "-q", "--verify", line]).output().unwrap();
        assert_ne!(String::from_utf8(now.stdout).unwrap().trim(), other, "{name}");
    }
}

/// `refs/replace/` changes what other objects are read as: it is fetched only when a refspec asks for it.
#[test]
fn a_replacement_of_the_server_is_not_fetched_unasked() {
    let sandbox = Sandbox::new("packed_order_replace");
    for (name, spec) in [("unasked", None), ("asked", Some("+refs/replace/*:refs/replace/*"))] {
        let (server, ours) = pair(&sandbox, name);
        sandbox.write(&server, "a.txt", "b\n");
        sandbox.commit(&server, "two");
        run(&server, &["replace", "HEAD~1", "HEAD"]);
        if let Some(spec) = spec {
            run(&ours, &["config", "--add", "remote.origin.fetch", spec]);
        }
        let theirs = sandbox.path(&[&format!("{name}-git")]);
        copied(&ours, &theirs);
        run(&theirs, &["fetch", "-q"]);
        let git = native();
        git.fetch(&git.open(&ours).unwrap(), &Cancel::new(), None).unwrap();
        assert_eq!(listed(&ours), listed(&theirs), "{name}");
        assert_eq!(listed(&ours).unwrap().contains("refs/replace/"), spec.is_some(), "{name}");
    }
}

/// With other line breaks each name ends with a carriage return for Git: it finds no branch and refuses to fetch.
#[test]
fn packed_refs_with_other_line_breaks_are_refused_as_git_refuses_them() {
    let sandbox = Sandbox::new("packed_order_breaks");
    for (name, header) in [("header", true), ("no-header", false)] {
        let (server, ours) = pair(&sandbox, name);
        run(&ours, &["pack-refs", "--all"]);
        let text = std::fs::read_to_string(packed(&ours)).unwrap();
        let text = if header { text.as_str() } else { text.split_once('\n').unwrap().1 }.replace('\n', "\r\n");
        std::fs::write(packed(&ours), &text).unwrap();
        run(&server, &["branch", "later"]);
        let git = native();
        let location = git.open(&ours).unwrap();
        git.status(&location).unwrap();
        assert_eq!(git.write_blocked(&location, WriteKind::Fetch), Some(PACKED_REFS_NOT_IN_ORDER), "{name}");
        for answer in [
            git.fetch(&location, &Cancel::new(), None).map(drop),
            git.create_branch(&location, "fresh"),
            git.branches(&location).map(drop),
        ] {
            let said = format!("{:#}", answer.expect_err(name));
            assert!(said.contains(REFUSED) && said.contains("refs/heads/main\\r"), "{name}: {said}");
        }
        assert_eq!(std::fs::read_to_string(packed(&ours)).unwrap(), text, "{name}");
        assert!(!ours.join(".git/refs/remotes/origin/later").exists() && !ours.join(".git/refs/heads/fresh").exists());
        let git_fetch = common::command().current_dir(&ours).args(["fetch", "-q"]).output().unwrap();
        assert!(!git_fetch.status.success(), "{name}: Git fetches");
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
