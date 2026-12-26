//! What a clone leaves in its repository besides the files, compared with the installed Git's own clone: the reflogs (which
//! references have one, and what each says), an empty server repository, and a server whose HEAD names no branch. The
//! server is a local repository; no network.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const NO_SYSTEM: [(&str, &str); 1] = [("GIT_CONFIG_NOSYSTEM", "1")];

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Every reflog file of a repository, as `name: message of each entry (old and new id)`; who wrote it is left out.
fn reflogs(clone: &Path) -> Vec<String> {
    let logs = clone.join(".git").join("logs");
    let mut found = Vec::new();
    let mut stack = vec![logs.clone()];
    while let Some(folder) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = text(path.strip_prefix(&logs).unwrap());
            let body = std::fs::read_to_string(&path).unwrap();
            let entries: Vec<String> = body
                .lines()
                .map(|line| {
                    let (head, message) = line.split_once('\t').unwrap_or((line, ""));
                    let ids: Vec<&str> = head.split(' ').take(2).collect();
                    format!("{} {} {message}", ids[0], ids[1])
                })
                .collect();
            found.push(format!("{name}: {}", entries.join(" | ")));
        }
    }
    found.sort();
    found
}

fn serve(sandbox: &Sandbox) -> PathBuf {
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    run(&server, &["tag", "-a", "v1", "-m", "annotated"]);
    run(&server, &["branch", "topic"]);
    server
}

fn both(sandbox: &Sandbox, server: &Path, tag: &str) -> (PathBuf, PathBuf) {
    let oracle = sandbox.path(&[&format!("oracle-{tag}")]);
    run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(server), &text(&oracle)]);
    let ours = sandbox.path(&[&format!("ours-{tag}")]);
    native().clone_repository(&text(server), &ours, &Cancel::new(), None).unwrap();
    (oracle, ours)
}

#[test]
fn the_reflogs_of_a_clone_are_gits() {
    let sandbox = Sandbox::new("clone_shape_logs");
    let server = serve(&sandbox);
    let (oracle, ours) = both(&sandbox, &server, "logs");
    let (theirs, mine) = (reflogs(&oracle), reflogs(&ours));
    // the same files with the same messages, and the same ids (both write the same commit)
    let url_free = |lines: &[String]| -> Vec<String> {
        lines.iter().map(|line| line.split("clone: from").next().unwrap().to_string() + "clone: from").collect()
    };
    assert_eq!(url_free(&theirs), url_free(&mine), "Git: {theirs:#?}\nours: {mine:#?}");
    assert!(mine.iter().any(|line| line.starts_with("HEAD:") && line.contains("clone: from")), "{mine:#?}");
    assert!(mine.iter().any(|line| line.starts_with("refs/remotes/origin/HEAD:")), "{mine:#?}");
    assert!(!mine.iter().any(|line| line.contains("storing head") || line.contains("storing tag")), "{mine:#?}");
}

/// An empty folder that is there, named in another way than the system does: through a link, or on Windows with the short
/// names of the temporary folder. (The clone's own staging folder in it was taken for somebody else's file.)
#[test]
fn a_clone_goes_into_an_empty_folder_that_a_link_leads_to() {
    let sandbox = Sandbox::new("clone_shape_link");
    let server = serve(&sandbox);
    let (real, link) = (sandbox.path(&["real"]), sandbox.path(&["link"]));
    std::fs::create_dir(&real).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output();
        assert!(made.unwrap().status.success());
    }
    for (parent, name) in [(&link, "below"), (&real, "plain")] {
        let [oracle, ours] = ["git", "engine"].map(|side| parent.join(format!("{name}-{side}")));
        for folder in [&oracle, &ours] {
            std::fs::create_dir(folder).unwrap();
        }
        run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(&oracle)]);
        native().clone_repository(&text(&server), &ours, &Cancel::new(), None).unwrap();
        for folder in [&oracle, &ours] {
            let mut names: Vec<_> =
                std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
            names.sort();
            assert_eq!(names, [".git", "a.txt"], "{folder:?}");
        }
    }
}

#[test]
fn an_empty_server_repository_gives_an_unborn_branch_with_its_settings_and_git_s_notice() {
    let sandbox = Sandbox::new("clone_shape_empty");
    let server = sandbox.init("server");
    let oracle = sandbox.path(&["oracle"]);
    run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(&oracle)]);
    let ours = sandbox.path(&["ours"]);
    let (_, notes) = native().clone_repository_noticing(&text(&server), &ours, None, &Cancel::new(), None).unwrap();
    for key in ["branch.main.remote", "branch.main.merge"] {
        assert_eq!(run(&ours, &["config", "--get", key]), run(&oracle, &["config", "--get", key]), "{key}");
    }
    assert_eq!(run(&ours, &["symbolic-ref", "HEAD"]), run(&oracle, &["symbolic-ref", "HEAD"]));
    assert!(notes.iter().any(|note| note.contains("You appear to have cloned an empty repository")), "{notes:?}");
    assert!(reflogs(&ours).is_empty(), "{:?}", reflogs(&ours));
}

/// A server whose HEAD names a branch that is not there. Git with protocol 0 (the engine's) takes the branch of the default
/// name if the server has it (checked out, with its settings, no `origin/HEAD`), else it checks nothing out, keeps its unborn
/// default branch, gives that the settings and warns. The clone's HEAD, branch settings, files, remote-tracking references
/// and reflogs are Git's in both cases.
#[test]
fn a_server_head_that_names_no_branch_is_guessed_as_git_with_protocol_0_guesses() {
    // (the server's only branch, whether the default branch `main` is there)
    for (name, branch) in [("clone_shape_nohead_main", "main"), ("clone_shape_nohead_other", "dev")] {
        let sandbox = Sandbox::new(name);
        let server = serve(&sandbox);
        if branch != "main" {
            run(&server, &["branch", "-m", "main", branch]);
        }
        run(&server, &["symbolic-ref", "HEAD", "refs/heads/gone"]);
        let oracle = sandbox.path(&["oracle"]);
        let output = run_with(
            &NO_SYSTEM,
            &sandbox.root,
            &["-c", "protocol.version=0", "clone", "--quiet", "--no-hardlinks", &text(&server), &text(&oracle)],
        );
        drop(output);
        let ours = sandbox.path(&["ours"]);
        let (_, notes) = native().clone_repository_noticing(&text(&server), &ours, None, &Cancel::new(), None).unwrap();
        let git = |clone: &Path, args: &[&str]| {
            let mut all = vec!["-c", "core.quotepath=off"];
            all.extend_from_slice(args);
            run_with(&NO_SYSTEM, clone, &all)
        };
        let state = |clone: &Path| {
            (
                git(clone, &["symbolic-ref", "HEAD"]),
                git(clone, &["config", "--get-regexp", "^branch\\."]),
                git(clone, &["ls-files"]),
                git(clone, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"]),
                clone.join("a.txt").exists(),
                reflogs(clone),
            )
        };
        let (mine, theirs) = (state(&ours), state(&oracle));
        assert_eq!(mine, theirs, "{name}");
        assert_eq!(
            notes.iter().any(|note| note.contains("remote HEAD refers to nonexistent ref")),
            branch != "main",
            "{name}: {notes:?}"
        );
        assert_eq!(mine.4, branch == "main", "{name}");
        assert!(
            run(&ours, &["for-each-ref", "refs/remotes/origin"]).contains(&format!("refs/remotes/origin/{branch}"))
        );
    }
}

/// Everything of a clone that says what its references are: the files and folders below `refs` and `logs`, `packed-refs`,
/// `HEAD` and the other files at the top, byte for byte; of a reflog line all but who wrote it and when.
fn references(clone: &Path) -> Vec<(String, String)> {
    fn walk(base: &Path, at: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), text(entry.path().strip_prefix(base).unwrap()));
            if path.is_dir() {
                out.push((format!("{name}/"), String::new()));
                walk(base, &path, out);
            } else if !name.starts_with("logs/") {
                out.push((name, String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned()));
            }
        }
    }
    let git = clone.join(".git");
    let mut out = Vec::new();
    for folder in ["refs", "logs"] {
        walk(&git, &git.join(folder), &mut out);
    }
    for entry in std::fs::read_dir(&git).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // (the index holds times, the settings have tests of their own, a description is only in a template)
        if entry.path().is_file() && !["index", "config", "description"].contains(&name.as_str()) {
            out.push((name, String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap()).into_owned()));
        }
    }
    out.extend(reflogs(clone).into_iter().map(|line| ("log".to_string(), line)));
    out.sort();
    out
}

/// A clone leaves its references as Git's does: the remote's branches and the tags in `packed-refs` only, with the line of
/// what a tag leads to, and as files the branch that is checked out, `HEAD` and `refs/remotes/origin/HEAD`.
#[test]
fn the_references_of_a_clone_are_gits_byte_for_byte() {
    type Change = fn(&Sandbox, &Path);
    let cases: [(&str, Change); 8] = [
        ("few", |_, _| {}),
        ("every_kind", |sandbox, server| {
            run(server, &["tag", "light"]);
            run(server, &["tag", "-a", "v1-again", "-m", "a tag of a tag", "v1"]);
            run(server, &["tag", "tree", "HEAD^{tree}"]);
            run(server, &["tag", "file", "HEAD:a.txt"]);
            run(server, &["tag", "-a", "of-a-tree", "-m", "m", "HEAD^{tree}"]);
            // a branch at a tag object cannot be made by `git branch`; a reference elsewhere is not cloned
            run(server, &["update-ref", "refs/notes/x", "HEAD"]);
            for name in ["a/b/c", "a-b", "a.b", "HEAD", "caf\u{e9}", "v1"] {
                run(server, &["update-ref", &format!("refs/heads/{name}"), "HEAD"]);
            }
            sandbox.write(server, "a.txt", "b\n");
            sandbox.commit(server, "two");
        }),
        ("many", |_, server| {
            let id = run(server, &["rev-parse", "HEAD"]);
            let tag = run(server, &["rev-parse", "v1"]);
            let line = |n: usize| match n % 3 {
                0 => format!("create refs/heads/many/{n} {}\n", id.trim()),
                1 => format!("create refs/tags/t{n} {}\n", id.trim()),
                _ => format!("create refs/tags/annotated/{n} {}\n", tag.trim()),
            };
            common::run_input(server, &(0..3000).map(line).collect::<String>(), &["update-ref", "--stdin"]);
        }),
        // (as many tag objects, also of tags, folders and files)
        ("many_objects", |_, server| {
            let [commit, folder, file] =
                ["HEAD", "HEAD^{tree}", "HEAD:a.txt"].map(|name| run(server, &["rev-parse", name]));
            let mut import = String::new();
            for n in 1..=1500 {
                let on = match n % 5 {
                    0 => folder.trim().to_string(),
                    1 => file.trim().to_string(),
                    2 => commit.trim().to_string(),
                    _ => format!(":{}", n - 1),
                };
                let who = "tagger T <t@example.com> 1700000000 +0000";
                import += &format!("tag objects/{n}\nmark :{n}\nfrom {on}\n{who}\ndata 2\nm\n\n");
            }
            common::run_input(server, &import, &["fast-import", "--quiet"]);
        }),
        // (the branch at the same commit is taken for the remote's, as Git does with this protocol)
        ("detached_at_a_branch", |_, server| _ = run(server, &["checkout", "--quiet", "--detach"])),
        ("detached_alone", |sandbox, server| {
            run(server, &["checkout", "--quiet", "--detach"]);
            sandbox.write(server, "a.txt", "alone\n");
            sandbox.commit(server, "alone");
        }),
        ("another_default", |_, server| _ = run(server, &["symbolic-ref", "HEAD", "refs/heads/topic"])),
        ("head_of_no_branch", |_, server| _ = run(server, &["symbolic-ref", "HEAD", "refs/heads/gone"])),
    ];
    let mut failures = Vec::new();
    for (name, change) in cases {
        let sandbox = Sandbox::new(&format!("clone_bytes_{name}"));
        let server = serve(&sandbox);
        change(&sandbox, &server);
        let (oracle, ours) = (sandbox.path(&["oracle"]), sandbox.path(&["ours"]));
        // (the engine speaks this version of the protocol)
        let git = ["-c", "protocol.version=0", "clone", "--quiet", "--no-hardlinks", &text(&server), &text(&oracle)];
        run_with(&NO_SYSTEM, &sandbox.root, &git);
        native().clone_repository(&text(&server), &ours, &Cancel::new(), None).unwrap();
        let (theirs, mine) = (references(&oracle), references(&ours));
        if !matches!(name, "head_of_no_branch" | "detached_alone") {
            assert!(theirs.iter().any(|(file, _)| file == "packed-refs"), "{name}: Git packs them");
        }
        for (one, other, who) in [(&theirs, &mine, "Git"), (&mine, &theirs, "the engine")] {
            for (file, what) in one.iter().filter(|entry| !other.contains(entry)).take(6) {
                failures.push(format!("{name}: only {who} has {file}: {}", what.chars().take(300).collect::<String>()));
            }
        }
        run_with(&NO_SYSTEM, &ours, &["fsck", "--strict"]);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Branches whose names differ only in capitals, where the files do not tell them apart (said by the setting here): each
/// is kept in `packed-refs`, as by Git.
#[test]
fn a_clone_keeps_names_that_differ_only_in_capitals() {
    let sandbox = Sandbox::new("clone_capitals");
    let server = serve(&sandbox);
    let mut text_of_refs = String::new();
    for name in ["Topic", "TOPIC", "dir/x", "DIR/y"] {
        text_of_refs.push_str(&format!("create refs/heads/{name} {}", run(&server, &["rev-parse", "HEAD"])));
        text_of_refs = text_of_refs.trim_end().to_string() + "\n";
    }
    if cfg!(any(windows, target_os = "macos")) {
        // (the server cannot hold them as files either)
        run(&server, &["pack-refs", "--all"]);
        let id = run(&server, &["rev-parse", "HEAD"]).trim().to_string();
        let packed = server.join(".git/packed-refs");
        let mut lines: Vec<String> = std::fs::read_to_string(&packed).unwrap().lines().map(String::from).collect();
        let at = lines.iter().position(|line| line.ends_with(" refs/heads/main")).unwrap();
        for name in ["TOPIC", "Topic", "DIR/y", "dir/x"] {
            lines.insert(at, format!("{id} refs/heads/{name}"));
        }
        lines[at..at + 5].sort_by(|a, b| a[41..].cmp(&b[41..]));
        std::fs::write(&packed, lines.join("\n") + "\n").unwrap();
    } else {
        common::run_input(&server, &text_of_refs, &["update-ref", "--stdin"]);
    }
    let (oracle, ours) = both(&sandbox, &server, "capitals");
    assert_eq!(references(&oracle), references(&ours));
    let packed = std::fs::read_to_string(ours.join(".git/packed-refs")).unwrap();
    for name in ["Topic", "TOPIC", "topic", "dir/x", "DIR/y"] {
        assert!(packed.contains(&format!(" refs/remotes/origin/{name}\n")), "{name}: {packed}");
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
