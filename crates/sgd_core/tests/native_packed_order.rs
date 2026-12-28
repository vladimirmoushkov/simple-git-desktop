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
        // (what a tag leads to, without the tag: before the first name, and after the one that v1 has)
        ("peeled-first", true, "^", false),
        ("peeled-twice", true, "^", true),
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
        let (added, line) = match line {
            "^" => (format!("^{other}\n"), format!("^{other}")),
            _ => (format!("{other} {line}\n"), line.to_string()),
        };
        if at_end {
            text += &added;
        } else if line.starts_with('^') {
            text.insert_str(text.find('\n').unwrap() + 1, &added);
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
        // (packed, or the next name is the same file where capitals do not count)
        run(&server, &["pack-refs", "--all"]);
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
            assert!(said.contains(REFUSED) && said.contains(&line), "{name}, {what}: {said}");
            assert!(said.contains("Nothing was changed."), "{name}, {what}: {said}");
        }
        assert!(state() == before, "{name}: something changed");

        // once the line is gone, everything goes on
        let good: Vec<&str> = text.lines().filter(|have| **have != *added.trim_end()).collect();
        std::fs::write(packed(&ours), good.join("\n") + "\n").unwrap();
        // (where the files don't tell `later` from `LATER`, the setting has to say so: Git can't keep both there, either)
        if !cfg!(any(windows, target_os = "macos")) {
            run(&ours, &["config", "core.ignorecase", "false"]);
        }
        git.status(&location).unwrap();
        assert_eq!(git.write_blocked(&location, WriteKind::Fetch), None, "{name}");
        git.fetch(&location, &never, None).unwrap();
        let now = common::command().current_dir(&ours).args(["rev-parse", "-q", "--verify", &line]).output().unwrap();
        assert_ne!(String::from_utf8(now.stdout).unwrap().trim(), other, "{name}");
    }
}

/// Lines that Git reads no further at, and a file that was cut off: what a rewrite would make of it looks good, with the last
/// reference lost or under half its name.
#[test]
fn a_file_that_git_does_not_read_to_its_end_is_not_rewritten() {
    let sandbox = Sandbox::new("packed_order_lines");
    let mut failures = Vec::new();
    type Damage = (&'static str, fn(&str, &str) -> (String, String));
    // the text and the id of a commit; the new text, and what the person is told of it
    let damages: [Damage; 9] = [
        ("comment", |text, _| (text.replacen('\n', "\n# mine\n", 1), "# mine".into())),
        ("comment-first", |text, _| (format!("# mine\n{text}"), "# mine".into())),
        ("comment-last", |text, _| (format!("{text}# mine\n"), "# mine".into())),
        ("peeled-short", |text, id| (text.replacen(&format!("^{id}"), "^1234", 1), "^1234".into())),
        ("peeled-long", |text, id| (text.replacen(&format!("^{id}"), &format!("^{id}00"), 1), format!("^{id}00"))),
        ("peeled-words", |text, id| (text.replacen(&format!("^{id}"), &format!("^{id} x"), 1), format!("^{id} x"))),
        ("no-line-break", |text, id| (text.trim_end().to_string(), format!("^{id}"))),
        ("cut-in-the-name", |text, _| (text[..text.find("/v1").unwrap() + 2].to_string(), " refs/tags/v".into())),
        ("cut-in-the-id", |text, _| {
            let at = text.find(" refs/tags/v1").unwrap();
            (text[..at].to_string(), text[..at].lines().last().unwrap().to_string())
        }),
    ];
    for (name, damage) in damages {
        let (server, ours) = pair(&sandbox, name);
        run(&ours, &["pack-refs", "--all"]);
        let id = run(&ours, &["rev-parse", "HEAD"]).trim().to_string();
        let good = std::fs::read_to_string(packed(&ours)).unwrap();
        assert!(good.ends_with(&format!(" refs/tags/v1\n^{id}\n")), "{good}");
        let (text, told) = damage(&good, &id);
        assert_ne!(text, good, "{name}");
        // (what a fetch writes there and what it prunes)
        run(&server, &["branch", "-D", "gone"]);
        run(&server, &["branch", "later"]);
        run(&server, &["pack-refs", "--all"]);
        run(&server, &["branch", "LATER"]);
        run(&ours, &["config", "core.ignorecase", "true"]);
        let git = native();
        let location = git.open(&ours).unwrap();
        std::fs::write(packed(&ours), &text).unwrap();
        let before = everything(&ours);

        // (in a copy: a rename that Git gives up has moved the log by then)
        let theirs = sandbox.path(&[&format!("{name}-git")]);
        copied(&ours, &theirs);
        assert_eq!(listed(&theirs), None, "{name}: Git lists it");
        for args in [&["branch", "-D", "side"][..], &["branch", "-m", "side", "other"], &["pack-refs", "--all"]] {
            let done = common::command().current_dir(&theirs).args(args).output().unwrap().status;
            assert!(!done.success(), "{name}: Git does {args:?}");
            assert!(std::fs::read_to_string(packed(&theirs)).unwrap() == text, "{name}: Git writes the file, {args:?}");
        }

        let opened = git.open(&ours).map(drop);
        println!("{name}: opens: {:?}", opened.map_err(|error| format!("{error:#}")));
        let answers: [(&str, anyhow::Result<()>); 6] = [
            ("fetch", git.fetch(&location, &Cancel::new(), None).map(drop)),
            ("delete", git.delete_branch(&location, "side")),
            ("rename", sgd_core::native_write::rename_branch(&git, &location, "side", "other", &Cancel::new())),
            ("create", git.create_branch(&location, "fresh")),
            ("branches", git.branches(&location).map(drop)),
            ("tips", git.list_branch_tips(&location).map(drop)),
        ];
        for (what, answer) in answers {
            match answer {
                Ok(()) => failures.push(format!("{name}, {what}: it went on")),
                Err(error) => {
                    let said = format!("{error:#}");
                    if !(said.contains(REFUSED) && said.contains(&told) && said.contains("Nothing was changed.")) {
                        failures.push(format!("{name}, {what}: {said}"));
                    }
                }
            }
        }
        // (as Git's own fetch does, ours empties FETCH_HEAD before it ends)
        let mut after = everything(&ours);
        let fetched = ours.join(".git/FETCH_HEAD");
        assert_eq!(after.remove(&fetched).unwrap_or_default(), b"", "{name}");
        let different = |path: &&PathBuf| **path != fetched && after.get(*path) != before.get(*path);
        let changed: std::collections::BTreeSet<_> = after.keys().chain(before.keys()).filter(different).collect();
        if !changed.is_empty() {
            failures.push(format!("{name}: changed: {changed:?}, {}", std::fs::read_to_string(packed(&ours)).unwrap()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every file below `folder`, the repository's own included.
fn everything(folder: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let (mut found, mut folders) = (std::collections::BTreeMap::new(), vec![folder.to_path_buf()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else {
                found.insert(entry.path(), std::fs::read(entry.path()).unwrap());
            }
        }
    }
    found
}

/// Adds a line for `side` after the last one, with another commit; returns what the file had.
fn put_out_of_order(packed_refs: &Path, commit: &str) -> String {
    let text = std::fs::read_to_string(packed_refs).unwrap();
    assert!(text.contains(" sorted"), "{text}");
    std::fs::write(packed_refs, format!("{text}{commit} refs/heads/side\n")).unwrap();
    text
}

/// The drop of a stash and the writes for submodules, with the lines in the repository itself and in a submodule's.
#[test]
fn a_stash_and_submodules_name_the_lines_too() {
    let sandbox = Sandbox::new("packed_order_more");
    let (library, ours) = pair(&sandbox, "ours");
    let never = Cancel::new();
    let allow = ["-c", "protocol.file.allow=always"];
    let address = library.to_string_lossy().into_owned();
    run(&ours, &[&allow[..], &["submodule", "--quiet", "add", &address, "lib"]].concat());
    run(&ours, &["commit", "-qm", "with a submodule"]);
    // (the submodule is one commit behind what the server has, and not at the recorded one)
    let lib = ours.join("lib");
    run(&lib, &["branch", "side"]);
    run(&lib, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "own"]);
    sandbox.write(&library, "a.txt", "b\n");
    sandbox.commit(&library, "two");
    let commit = run(&ours, &["rev-parse", "HEAD"]).trim().to_string();
    run(&ours, &["pack-refs", "--all"]);
    run(&lib, &["pack-refs", "--all"]);
    // (after it: a stash in packed-refs is not dropped by the engine at all)
    sandbox.write(&ours, "a.txt", "changed\n");
    run(&ours, &["stash", "push", "-q", "--", "a.txt"]);
    let own = run(&lib, &["rev-parse", "HEAD"]).trim().to_string();

    let git = native();
    let location = git.open(&ours).unwrap();
    let stash = git.stashes(&location).unwrap().remove(0);
    let lib_path = ["lib".to_string()];
    type Write<'a> = (&'a str, &'a dyn Fn() -> anyhow::Result<()>);
    let writes: [Write; 6] = [
        ("stash drop", &|| git.drop_stash(&location, &stash, &never)),
        ("submodule add", &|| git.add_submodule(&location, &address, "more", None, None, &never).map(drop)),
        ("submodule init", &|| git.initialize_submodules(&location, &lib_path, None, &never).map(drop)),
        ("submodule recorded", &|| git.check_out_recorded_submodules(&location, &lib_path, None, &never).map(drop)),
        ("submodule latest", &|| git.check_out_latest_submodule(&location, "lib", None, &never).map(drop)),
        ("submodule remove", &|| git.remove_submodule(&location, "lib", &Default::default()).map(drop)),
    ];
    // (with SHA-256 names the engine does nothing with submodules, and says that first)
    let does = run(&ours, &["rev-parse", "--show-object-format"]).trim() == "sha1";
    let mut failures = Vec::new();
    for (place, at, other, which) in [
        ("the repository", packed(&ours), &commit, &writes[..]),
        ("the submodule", ours.join(".git/modules/lib/packed-refs"), &own, &writes[2..5]),
    ] {
        let good = put_out_of_order(&at, other);
        let before = everything(&ours);
        git.status(&location).unwrap();
        for (what, write) in which {
            match write() {
                Ok(()) => failures.push(format!("{what}, {place}: it went on")),
                Err(error) => {
                    let said = format!("{error:#}");
                    let is_named = match does || !what.starts_with("submodule") {
                        true => said.contains(REFUSED) && said.contains("refs/heads/side"),
                        false => said.contains("SHA-256 object names") && said.contains("nothing was changed"),
                    };
                    if !is_named {
                        failures.push(format!("{what}, {place}: {said}"));
                    }
                }
            }
            let now = everything(&ours);
            let changed: Vec<_> = now
                .iter()
                .filter(|(name, bytes)| before.get(*name) != Some(bytes))
                .map(|(name, _)| name)
                .chain(before.keys().filter(|name| !now.contains_key(*name)))
                .filter(|name| !name.ends_with(".git/index"))
                .collect();
            assert!(changed.is_empty(), "{what}, {place}: {changed:?}");
        }
        // (the address of a submodule is a setting; what opens the submodule's own repository looks at its lines all the same)
        let synced = git.sync_submodule_url(&location, "lib");
        assert_eq!(synced.is_ok(), does && place == "the repository", "{place}: {synced:?}");
        std::fs::write(&at, good).unwrap();
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    // in order again, they go on
    git.status(&location).unwrap();
    git.drop_stash(&location, &stash, &never).unwrap();
    assert!(listed(&ours).unwrap().contains("refs/heads/side") && !listed(&ours).unwrap().contains("refs/stash"));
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
