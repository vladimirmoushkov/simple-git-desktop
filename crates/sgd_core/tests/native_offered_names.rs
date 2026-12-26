//! Names a server offers that no Git makes: ones no reference can have, and one that is a folder of another. What a clone, a fetch and a pull do with them, and what is left afterwards, beside Git.
//! The server is `git upload-pack` behind a small `git://` one that changes the names; no network.

mod common;
#[path = "common/renaming_server.rs"]
mod renaming;

use common::{Sandbox, run, run_with};
use renaming::renaming_server;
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

/// Git with the protocol the server speaks: whether it did it, and what it said.
fn theirs(folder: &Path, arguments: &[&str]) -> (bool, String) {
    // (the engine's fetch calls itself so in the reflogs; Git takes its arguments)
    let action = (arguments[0] == "fetch").then_some(("GIT_REFLOG_ACTION", "fetch origin"));
    let git = ["-c", "protocol.version=0"];
    let output = common::command().envs(action).current_dir(folder).args(git).args(arguments).output().unwrap();
    (output.status.success(), String::from_utf8(output.stderr).unwrap())
}

/// The references and where each is kept, HEAD, and FETCH_HEAD.
fn state(folder: &Path) -> (String, Vec<(String, String)>, String) {
    let fetched = std::fs::read_to_string(folder.join(".git/FETCH_HEAD")).unwrap_or_else(|_| "none".to_string());
    (run(folder, &["for-each-ref"]), references(folder), fetched)
}

/// Two clones of `address`: Git's and the engine's, and what the person is told.
fn clones(sandbox: &Sandbox, address: &str) -> (PathBuf, PathBuf, String) {
    let (oracle, ours) = (sandbox.path(&["oracle"]), sandbox.path(&["ours"]));
    let clone = ["-c", "protocol.version=0", "clone", "--quiet", address, &text(&oracle)];
    run_with(&NO_SYSTEM, &sandbox.root, &clone);
    let (_, notices) = native().clone_repository_noticing(address, &ours, None, &Cancel::new(), None).unwrap();
    assert_eq!(references(&oracle), references(&ours));
    (oracle, ours, notices.join("\n"))
}

/// Branches a clone and a fetch leave out, and the person is told.
#[test]
fn branches_with_impossible_names_are_left_out_as_git_leaves_them_out() {
    let sandbox = Sandbox::new("odd_names_branches");
    let server = serve(&sandbox);
    let names: &'static [(&str, &str)] = &[
        ("refs/heads/bad-name", "refs/heads/bad~name"),
        ("refs/heads/word-lock", "refs/heads/word.lock"),
        ("refs/heads/dev", "refs/heads/aux"),
        ("refs/tags/odd-tag", "refs/tags/odd~tag"),
    ];
    for (name, _) in names {
        run(&server, &["update-ref", name, "main"]);
    }
    run(&server, &["branch", "also-good"]);
    let port = renaming_server(&server, names);
    let (oracle, ours, notices) = clones(&sandbox, &format!("git://127.0.0.1:{port}/server"));
    let kept = run(&ours, &["for-each-ref"]);
    assert!(kept.contains("origin/also-good") && kept.contains("origin/aux"), "{kept}");
    for name in ["bad~name", "word.lock", "odd~tag"] {
        assert!(notices.contains(name), "{name}: {notices}");
    }
    // a fetch, with one more branch to bring: the tags would stop it
    for (name, _) in names.iter().filter(|(name, _)| name.starts_with("refs/tags/")) {
        run(&server, &["update-ref", "-d", name]);
    }
    run(&server, &["branch", "later"]);
    let (done, said) = theirs(&oracle, &["fetch", "--quiet", "--atomic"]);
    assert!(done && said.contains("Ignoring funny ref"), "{said}");
    let git = native();
    let mut told = git.fetch_noticing(&git.open(&ours).unwrap(), None, &Cancel::new(), None).unwrap();
    assert_eq!(state(&oracle), state(&ours));
    assert!(told.pop().is_some_and(|told| told.contains("bad~name")));
    assert!(run(&ours, &["for-each-ref"]).contains("origin/later"));
}

/// A tag with such a name that a fetch would follow. An atomic one (Fetch) stops: no reference is written, nothing pruned,
/// FETCH_HEAD is empty. A plain one (the fetch of a pull) writes everything else and fails then. The hook hears
/// the same from both. With `--tags` the tag is left out instead.
#[test]
fn a_followed_tag_with_an_impossible_name_stops_a_fetch_as_it_stops_git() {
    for hook in [false, true] {
        let sandbox = Sandbox::new(if hook { "odd_names_tag_hook" } else { "odd_names_tag" });
        let server = serve(&sandbox);
        run(&server, &["branch", "gone"]);
        let port = renaming_server(&server, &[("refs/tags/odd-tag", "refs/tags/odd~tag")]);
        let (oracle, ours, _) = clones(&sandbox, &format!("git://127.0.0.1:{port}/server"));
        run(&server, &["branch", "-D", "gone"]);
        run(&server, &["branch", "later"]);
        run(&server, &["tag", "good-tag"]);
        run(&server, &["tag", "odd-tag"]);
        sandbox.write(&server, "a.txt", "b\n");
        sandbox.commit(&server, "two");
        for folder in [&oracle, &ours] {
            run(folder, &["config", "fetch.prune", "true"]);
            if hook {
                let hook = folder.join(".git/hooks/reference-transaction");
                std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
                common::write_hook(hook, "#!/bin/sh\n{ echo \"$1\"; cat; } >> .git/heard\n").unwrap();
            }
        }
        let heard = |folder: &Path| std::fs::read_to_string(folder.join(".git/heard")).unwrap_or_default();
        let git = native();
        let location = git.open(&ours).unwrap();
        let before = run(&ours, &["for-each-ref"]);
        for (what, arguments) in [
            ("fetch", &["fetch", "--quiet", "--atomic"][..]),
            // (nothing to bring any more)
            ("again", &["fetch", "--quiet", "--atomic"]),
            ("pull", &["pull", "--ff-only", "--no-rebase"]),
        ] {
            let (done, said) = theirs(&oracle, arguments);
            let words = match what {
                "fetch" => "error: no such remote ref refs/tags/odd~tag",
                _ => "error: refusing to update ref with bad name 'refs/tags/odd~tag'",
            };
            assert!(!done && said.contains(words), "{what}: {said}");
            let answer =
                if what != "pull" { git.fetch(&location, &Cancel::new(), None) } else { git.pull(&location, None) };
            let error = answer.expect_err(what).to_string();
            assert!(error.contains(words), "{what}: {error}");
            assert_eq!(state(&ours), state(&oracle), "{what}, hook {hook}");
            assert_eq!(heard(&ours), heard(&oracle), "{what}, the hook");
            assert_eq!(run(&ours, &["for-each-ref"]) == before, what != "pull", "only the pull has pruned");
        }
        assert_eq!(hook, !heard(&ours).is_empty());
        // every tag asked for: left out
        for folder in [&oracle, &ours] {
            run(folder, &["config", "remote.origin.tagOpt", "--tags"]);
        }
        let (done, said) = theirs(&oracle, &["fetch", "--quiet", "--atomic"]);
        assert!(done && said.contains("Ignoring funny ref"), "{said}");
        git.fetch(&location, &Cancel::new(), None).unwrap();
        assert_eq!(state(&ours), state(&oracle));
        assert!(run(&ours, &["for-each-ref"]).contains("refs/tags/good-tag"));
    }
}

/// `top` and `top/ic`, which no folder can hold as files: a clone takes both, as Git's. Afterwards both are listed; each step
/// ends as Git's does, and leaves the same references in the same places.
#[test]
fn a_name_that_is_a_folder_of_another_is_cloned_and_used_as_git_does() {
    let sandbox = Sandbox::new("odd_names_folder");
    let server = serve(&sandbox);
    run(&server, &["branch", "top"]);
    run(&server, &["branch", "top-ic"]);
    let port = renaming_server(&server, &[("refs/heads/top-ic", "refs/heads/top/ic")]);
    let (oracle, ours, _) = clones(&sandbox, &format!("git://127.0.0.1:{port}/server"));
    let git = native();
    let location = git.open(&ours).unwrap();
    let details = git.read_branch_details(&location, &Cancel::new()).unwrap();
    for name in ["origin/top", "origin/top/ic"] {
        assert!(details.remote_branches.iter().any(|branch| branch == name), "{name}: {:?}", details.remote_branches);
    }
    for folder in [&oracle, &ours] {
        run(folder, &["config", "fetch.prune", "true"]);
    }
    let never = Cancel::new();
    let mut differences = Vec::new();
    let mut step = |what: &str, arguments: &[&str], own: &dyn Fn() -> anyhow::Result<()>| {
        let ((done, said), answer) = (theirs(&oracle, arguments), own());
        if done != answer.is_ok() || state(&oracle) != state(&ours) {
            differences.push(format!(
                "{what}: Git {done} ({said}), the engine {answer:?}\n{:#?}\n{:#?}",
                state(&oracle),
                state(&ours)
            ));
        }
        done
    };
    let fetch = || git.fetch(&location, &never, None);
    let switch = |name: &str| git.switch(&location, name, None, &never);
    assert!(step("nothing new", &["fetch", "--quiet", "--atomic"], &fetch));
    assert!(step("switch to top", &["switch", "--quiet", "top"], &|| switch("top")));
    assert!(!step("switch to top/ic", &["switch", "--quiet", "top/ic"], &|| switch("top/ic")));
    assert!(step("back to main", &["switch", "--quiet", "main"], &|| switch("main")));
    assert!(step("delete top", &["branch", "--quiet", "--delete", "top"], &|| git.delete_branch(&location, "top")));
    assert!(step("switch to top/ic", &["switch", "--quiet", "top/ic"], &|| switch("top/ic")));
    sandbox.write(&server, "a.txt", "b\n");
    sandbox.commit(&server, "two");
    step("main moved", &["fetch", "--quiet", "--atomic"], &fetch);
    run(&server, &["branch", "--force", "top"]);
    step("top moved", &["fetch", "--quiet", "--atomic"], &fetch);
    run(&server, &["branch", "--force", "top-ic"]);
    step("both moved", &["fetch", "--quiet", "--atomic"], &fetch);
    run(&server, &["branch", "-D", "top-ic"]);
    step("top/ic gone", &["fetch", "--quiet", "--atomic"], &fetch);
    step("top/ic gone, again", &["fetch", "--quiet", "--atomic"], &fetch);
    assert!(differences.is_empty(), "{}", differences.join("\n\n"));
}

/// A rule for fetching that is none is named, in Git's words, and nothing is fetched.
#[test]
fn an_invalid_refspec_is_named_as_git_names_it() {
    let sandbox = Sandbox::new("odd_refspec");
    let server = serve(&sandbox);
    for (index, spec) in ["+refs/heads/*:refs/remotes/origin/x", "refs/heads/main:refs/heads/a~b"].iter().enumerate() {
        let mut said = Vec::new();
        for side in ["git", "ours"] {
            let folder = sandbox.init(&format!("{side}{index}"));
            run(&folder, &["config", "remote.origin.url", &text(&server)]);
            run(&folder, &["config", "remote.origin.fetch", spec]);
            let before = references(&folder);
            said.push(if side == "git" {
                let output = common::command().current_dir(&folder).args(["fetch", "origin"]).output().unwrap();
                assert!(!output.status.success());
                String::from_utf8(output.stderr).unwrap().trim().to_string()
            } else {
                let git = native();
                format!("{:#}", git.fetch(&git.open(&folder).unwrap(), &Cancel::new(), None).unwrap_err())
            });
            assert_eq!(references(&folder), before);
        }
        assert!(said[1].contains(&said[0]) && said[0].starts_with("fatal: invalid refspec"), "{said:#?}");
    }
}

/// The clone of a submodule: it is whole without those names, for Git and for the engine, which says so and does not fail.
#[test]
fn a_submodule_is_cloned_without_the_impossible_names_and_the_person_is_told() {
    let sandbox = Sandbox::new("odd_names_submodule");
    let server = serve(&sandbox);
    run(&server, &["branch", "bad-name"]);
    let port = renaming_server(&server, &[("refs/heads/bad-name", "refs/heads/bad~name")]);
    let address = format!("git://127.0.0.1:{port}/server");
    let outer = sandbox.init("outer");
    let (theirs, ours) = (sandbox.path(&["theirs"]), sandbox.path(&["ours"]));
    run(&outer, &["-c", "protocol.version=0", "submodule", "--quiet", "add", &address, "lib"]);
    run(&outer, &["commit", "--quiet", "-m", "a submodule"]);
    for folder in [&theirs, &ours] {
        run(&sandbox.root, &["clone", "--quiet", &text(&outer), &text(folder)]);
    }
    run(&theirs, &["-c", "protocol.version=0", "submodule", "--quiet", "update", "--init", "--", "lib"]);
    let git = native();
    let location = git.open(&ours).unwrap();
    let told = git.initialize_submodules(&location, &["lib".to_string()], None, &Cancel::new()).unwrap();
    assert!(told.len() == 1 && told[0].contains("lib") && told[0].contains("bad~name"), "{told:?}");
    for arguments in [&["submodule", "status"][..], &["submodule", "foreach", "--quiet", "git for-each-ref"]] {
        assert_eq!(run(&ours, arguments), run(&theirs, arguments));
    }
    let told = git.add_submodule(&location, &address, "more", None, None, &Cancel::new()).unwrap();
    assert!(told.len() == 1 && told[0].contains("more") && told[0].contains("bad~name"), "{told:?}");
    // nothing to clone, nothing to say
    assert!(git.check_out_recorded_submodules(&location, &[], None, &Cancel::new()).unwrap().is_empty());
}

/// The same with SHA-256 names. (Submodules are not written in such a repository yet.)
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&["a_submodule_is_cloned_without_the_impossible_names_and_the_person_is_told"]);
}

/// The clone itself holds a name that no reference can have, as a file or a line of `packed-refs`: Git fetches nothing and names
/// it. (A file that ends in `.lock` or begins with a dot is none of its references.)
#[test]
fn a_clone_with_an_impossible_name_of_its_own_fetches_nothing_as_git() {
    let sandbox = Sandbox::new("odd_own_names");
    let server = serve(&sandbox);
    let mut wrong = Vec::new();
    for name in [
        "refs/heads/bad~name",
        "refs/tags/bad~name",
        "refs/remotes/origin/bad~name",
        "refs/heads/x.lock",
        "refs/heads/.hidden",
    ] {
        for packed in [false, true] {
            for pull in [false, true] {
                let mut ends = Vec::new();
                let tip = run(&server, &["rev-parse", "HEAD"]).trim().to_string();
                let folders = ["git", "ours"].map(|side| {
                    let folder = sandbox.path(&[&format!("{}{packed}{pull}{side}", name.replace(['/', '~'], "_"))]);
                    run(&sandbox.root, &["clone", "--quiet", &text(&server), &text(&folder)]);
                    (side, folder)
                });
                run(&server, &["commit", "--quiet", "--allow-empty", "-m", "more"]);
                for (side, folder) in folders {
                    if packed {
                        run(&folder, &["pack-refs", "--all"]);
                        let file = folder.join(".git/packed-refs");
                        let content = std::fs::read_to_string(&file).unwrap();
                        let (head, rest) = content.split_once('\n').unwrap();
                        // (the line `^...` of an annotated tag belongs to the one before it)
                        let mut lines: Vec<String> = rest.replace("\n^", "^").lines().map(str::to_string).collect();
                        lines.push(format!("{tip} {name}"));
                        lines.sort_by_key(|line| line.split_once(' ').map(|(_, name)| name.to_string()));
                        let lines = lines.join("\n").replace('^', "\n^");
                        std::fs::write(&file, format!("{head}\n{lines}\n")).unwrap();
                    } else {
                        std::fs::write(folder.join(".git").join(name), format!("{tip}\n")).unwrap();
                    }
                    let said = if side == "git" {
                        let arguments: &[&str] =
                            if pull { &["pull", "--ff-only", "--no-rebase"] } else { &["fetch", "--atomic"] };
                        let (done, said) = theirs(&folder, arguments);
                        (!done).then_some(said)
                    } else {
                        let git = native();
                        let location = git.open(&folder).unwrap();
                        let ended =
                            if pull { git.pull(&location, None) } else { git.fetch(&location, &Cancel::new(), None) };
                        ended.err().map(|error| format!("{error:#}"))
                    };
                    let moved =
                        std::fs::read_to_string(folder.join(".git/refs/remotes/origin/main")).unwrap_or_default();
                    let moved = !moved.is_empty() && moved.trim() != tip;
                    ends.push((said.as_ref().map(|said| said.contains(name)), moved, said));
                }
                let (ours, git) = (ends.pop().unwrap(), ends.pop().unwrap());
                if (ours.0, ours.1) != (git.0, git.1) {
                    wrong.push(format!("{name}, packed {packed}, pull {pull}:\n  Git {git:?}\n  ours {ours:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A line of `packed-refs` that says the commit of an annotated tag, and no tag before it: Git reads nothing of such a file.
#[test]
fn a_packed_refs_with_a_line_out_of_its_place_stops_a_fetch_as_it_stops_git() {
    let sandbox = Sandbox::new("odd_packed_refs");
    let server = serve(&sandbox);
    let folders = ["git", "ours"].map(|side| {
        let folder = sandbox.path(&[side]);
        run(&sandbox.root, &["clone", "--quiet", &text(&server), &text(&folder)]);
        run(&folder, &["pack-refs", "--all"]);
        let file = folder.join(".git/packed-refs");
        let content = std::fs::read_to_string(&file).unwrap();
        let line = content.lines().find(|line| line.starts_with('^')).expect("the annotated tag").to_string();
        let (head, rest) = content.split_once('\n').unwrap();
        std::fs::write(&file, format!("{head}\n{line}\n{}", rest.replace(&format!("{line}\n"), ""))).unwrap();
        folder
    });
    run(&server, &["commit", "--quiet", "--allow-empty", "-m", "more"]);
    let [git, ours] = folders;
    let before = references(&ours);
    let (done, said) = theirs(&git, &["fetch"]);
    assert!(!done && said.contains("packed-refs"), "{said}");
    let engine = native();
    let error = engine.fetch(&engine.open(&ours).unwrap(), &Cancel::new(), None).expect_err("it was fetched");
    assert!(format!("{error:#}").contains("packed"), "{error:#}");
    assert_eq!(references(&ours), before);
}
