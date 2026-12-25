//! A file whose name the disk of a Mac has with its accents in pieces while the index has them in one, or the other way round:
//! what is staged and stashed is what Git stages and stashes, and a switch and a worktree's removal go as Git's. Such a
//! disk is needed, so elsewhere than on macOS nothing runs here (`native_walk_tests` has the same with a
//! folder that is made to list its names so).
#![cfg(target_os = "macos")]

mod common;

use common::{Sandbox, command, run, run_input};
use sgd_core::{Cancel, Change};
use std::path::{Path, PathBuf};

const COMPOSED: (&str, &str) = ("\u{e9}t\u{e9}", "r\u{e9}sum\u{e9}.txt");
const DECOMPOSED: (&str, &str) = ("e\u{301}te\u{301}", "re\u{301}sume\u{301}.txt");
const SETTINGS: [&str; 3] = ["true", "false", "unset"];

/// A tracked file in a folder with the names of `tracked`, on the disk with those of `on_disk`: edited, and with a new one.
fn repository(bench: &Sandbox, name: &str, tracked: (&str, &str), on_disk: (&str, &str), setting: &str) -> PathBuf {
    let repo = bench.init(name);
    let exact = ["-c", "core.precomposeunicode=false", "-c", "core.ignorecase=false"];
    for file in ["same-", "edit-"] {
        let blob = run_input(&repo, "one\n", &["hash-object", "-w", "--stdin"]);
        let entry = format!("100644,{},{}/{file}{}", blob.trim(), tracked.0, tracked.1);
        run(&repo, &[&exact[..], &["update-index", "--add", "--cacheinfo", &entry]].concat());
    }
    run(&repo, &[&exact[..], &["commit", "--quiet", "-m", "base"]].concat());
    match setting {
        "unset" => drop(command().current_dir(&repo).args(["config", "--unset", "core.precomposeunicode"]).output()),
        _ => drop(run(&repo, &["config", "core.precomposeunicode", setting])),
    }
    for (file, content) in [("same-", "one\n"), ("edit-", "two\n"), ("new-", "new\n")] {
        bench.write(&repo, &format!("{}/{file}{}", on_disk.0, on_disk.1), content);
    }
    repo
}

/// Each case in two repositories, one for Git and one for the engine.
fn each_case(name: &str, compare: &mut dyn FnMut(&str, &Path, &Path, &str)) {
    common::prepare();
    let bench = Sandbox::new(name);
    let probe = bench.root.join("probe");
    std::fs::create_dir_all(&probe).unwrap();
    std::fs::write(probe.join(DECOMPOSED.1), "x").unwrap();
    assert!(probe.join(COMPOSED.1).exists(), "this disk tells the two spellings apart");
    let cases = [("composed", COMPOSED, DECOMPOSED), ("in pieces", DECOMPOSED, COMPOSED)];
    for (number, (index, tracked, on_disk)) in cases.into_iter().enumerate() {
        for setting in SETTINGS {
            let [git, ours] = ["git", "ours"]
                .map(|who| repository(&bench, &format!("{who}-{number}-{setting}"), tracked, on_disk, setting));
            compare(&format!("index {index}, core.precomposeunicode {setting}"), &git, &ours, on_disk.0);
        }
    }
}

fn staged(repo: &Path) -> String {
    run(repo, &["-c", "core.quotepath=true", "ls-files", "--stage"])
}

fn folder(path: &str) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code: '?',
        worktree_code: '?',
        is_untracked: true,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

#[test]
fn a_folder_and_everything_are_staged_as_git_stages_them() {
    let mut failed = Vec::new();
    each_case("spelling_stage", &mut |what, git, ours, name| {
        let engine = common::native(Vec::new());
        let location = engine.open(ours).unwrap();
        // the folder by its name, then everything that has a row
        run(git, &["add", "-A", "--", name]);
        engine.stage(&location, &[folder(name)]).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        if staged(git) != staged(ours) {
            failed.push(format!("{what}, the folder\ngit:\n{}ours:\n{}", staged(git), staged(ours)));
        }
        run(git, &["add", "-A"]);
        let rows = engine.status(&location).unwrap().changes;
        engine.stage(&location, &rows).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        if staged(git) != staged(ours) {
            failed.push(format!("{what}, everything\ngit:\n{}ours:\n{}", staged(git), staged(ours)));
        }
    });
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// A stash holds what Git's holds and leaves the same files, or it is refused and nothing is changed.
#[test]
fn a_stash_loses_no_file() {
    let mut failed = Vec::new();
    each_case("spelling_stash", &mut |what, git, ours, name| {
        let engine = common::native(Vec::new());
        let location = engine.open(ours).unwrap();
        let files = |repo: &Path| {
            let folder = std::fs::read_dir(repo.join(name)).unwrap();
            let mut files: Vec<_> = folder
                .map(|entry| entry.unwrap().path())
                .map(|path| (path.file_name().unwrap().to_owned(), std::fs::read(path).unwrap()))
                .collect();
            files.sort();
            files
        };
        let before = files(ours);
        let answer = engine.stash(&location, None, true, &Cancel::new());
        eprintln!("EVIDENCE|stash|{what}|{:?}", answer.as_ref().map(|stash| stash.created).map_err(|e| e.to_string()));
        if answer.is_err() {
            if files(ours) != before || !run(ours, &["stash", "list"]).is_empty() {
                failed.push(format!("{what}: refused, and something is changed"));
            }
            return;
        }
        run(git, &["stash", "push", "--quiet", "--include-untracked"]);
        for part in ["stash@{0}^{tree}", "stash@{0}^3^{tree}"] {
            if run(git, &["rev-parse", part]) != run(ours, &["rev-parse", part]) {
                failed.push(format!("{what}: another {part}"));
            }
        }
        // (the spelling on the disk may be another one than Git's: its content counts)
        let contents = |repo: &Path| files(repo).into_iter().map(|(_, content)| content).collect::<Vec<_>>();
        if contents(git) != contents(ours) {
            failed.push(format!("{what}\ngit:  {:?}\nours: {:?}", files(git), files(ours)));
        }
    });
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// The files of `repo` under the spelling of a disk that has their accents in pieces.
fn respell(folder: &Path, names: &[(&str, &str)]) {
    for (composed, in_pieces) in names {
        let content = std::fs::read(folder.join(composed)).unwrap();
        std::fs::remove_file(folder.join(composed)).unwrap();
        std::fs::write(folder.join(in_pieces), content).unwrap();
        let folder = folder.join(in_pieces);
        let folder = folder.parent().unwrap();
        let listed: Vec<_> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert!(listed.iter().any(|name| Path::new(in_pieces).file_name() == Some(name)), "{listed:?}");
    }
}

fn git_does(folder: &Path, args: &[&str]) -> bool {
    let output = command().current_dir(folder).args(args).output().unwrap();
    eprintln!("EVIDENCE|git {args:?}|{}|{}", output.status, String::from_utf8_lossy(&output.stderr));
    output.status.success()
}

/// `core.precomposeunicode` is what `git init` writes here; without it the answers are only shown.
fn as_git(what: &str, setting: &str, git: bool, ours: anyhow::Result<()>) {
    eprintln!("EVIDENCE|{what}|core.precomposeunicode {setting}|git {git}|ours {ours:?}");
    if setting == "true" {
        assert!(git, "{what}: Git refuses it");
        ours.unwrap_or_else(|error| panic!("{what}: {error:#}"));
    }
}

/// One tracked file with an accent, and an ignore rule with one.
fn small_repository(bench: &Sandbox, name: &str, setting: &str) -> PathBuf {
    let repo = bench.init(name);
    bench.write(&repo, ".gitignore", "cach\u{e9}/\n");
    bench.write(&repo, "d/file\u{e9}.txt", "one\n");
    run(&repo, &["config", "core.precomposeunicode", setting]);
    run(&repo, &["add", "."]);
    run(&repo, &["commit", "--quiet", "-m", "one"]);
    repo
}

#[test]
fn a_worktree_is_removed_as_git_removes_it() {
    common::prepare();
    let bench = Sandbox::new("spelling_worktree");
    for setting in ["true", "false"] {
        let removed = |who: &str| {
            let repo = small_repository(&bench, &format!("{who}-{setting}"), setting);
            let tree = bench.root.join(format!("{who}-{setting}-tree"));
            run(&repo, &["worktree", "add", "--quiet", "-b", "side", tree.to_str().unwrap()]);
            respell(&tree, &[("d/file\u{e9}.txt", "d/filee\u{301}.txt")]);
            bench.write(&tree, "cache\u{301}/x", "ignored\n");
            (repo, tree)
        };
        let (repo, tree) = removed("git");
        let git = git_does(&repo, &["worktree", "remove", tree.to_str().unwrap()]);
        let (repo, tree) = removed("ours");
        let engine = common::native(Vec::new());
        let location = engine.open(&repo).unwrap();
        let listed = engine.worktrees(&location).unwrap();
        let side = listed.iter().find(|one| one.path.file_name() == tree.file_name()).expect("the worktree is listed");
        let ours = engine.remove_worktree_with(&location, side, 0);
        assert_eq!(ours.is_err(), tree.join("d/file\u{e9}.txt").exists(), "all of it goes, or nothing");
        as_git("worktree remove", setting, git, ours);
    }
}

#[test]
fn a_folder_becomes_a_file_as_git_switches() {
    common::prepare();
    let bench = Sandbox::new("spelling_switch");
    for setting in ["true", "false"] {
        let make = |who: &str| {
            let repo = small_repository(&bench, &format!("{who}-{setting}"), setting);
            run(&repo, &["switch", "--quiet", "-c", "file"]);
            run(&repo, &["rm", "--quiet", "-r", "d"]);
            bench.write(&repo, "d", "a file\n");
            run(&repo, &["add", "d"]);
            run(&repo, &["commit", "--quiet", "-m", "two"]);
            run(&repo, &["switch", "--quiet", "main"]);
            respell(&repo, &[("d/file\u{e9}.txt", "d/filee\u{301}.txt")]);
            repo
        };
        let git = git_does(&make("git"), &["switch", "--quiet", "file"]);
        let repo = make("ours");
        let engine = common::native(Vec::new());
        let ours = engine.switch(&engine.open(&repo).unwrap(), "file", None, &Cancel::new());
        assert_eq!(ours.is_ok(), repo.join("d").is_file());
        as_git("switch", setting, git, ours);
    }
}

#[test]
fn a_stash_leaves_an_empty_ignored_folder() {
    common::prepare();
    let bench = Sandbox::new("spelling_folder");
    let make = |who: &str| {
        let repo = small_repository(&bench, who, "true");
        std::fs::create_dir(repo.join("cache\u{301}")).unwrap();
        std::fs::create_dir(repo.join("empty")).unwrap();
        bench.write(&repo, "new.txt", "new\n");
        repo
    };
    let by_git = make("git");
    run(&by_git, &["stash", "push", "--quiet", "--include-untracked"]);
    let ours = make("ours");
    let engine = common::native(Vec::new());
    engine.stash(&engine.open(&ours).unwrap(), None, true, &Cancel::new()).unwrap();
    for folder in ["cache\u{301}", "empty", "new.txt"] {
        assert_eq!(ours.join(folder).exists(), by_git.join(folder).exists(), "{folder}");
    }
}

/// The folder of a new submodule is typed, or pasted with its accents in pieces: the index and `.gitmodules` have Git's name.
#[test]
fn a_submodule_is_added_under_gits_name() {
    common::prepare();
    let bench = Sandbox::new("spelling_submodule");
    let inner = small_repository(&bench, "inner", "true");
    let address = inner.to_str().unwrap();
    // (only the person's own settings can allow a submodule from a folder: here those of the tests' own home)
    let home = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".gitconfig");
    run(&inner, &["config", "--file", home.to_str().unwrap(), "protocol.file.allow", "always"]);
    let mut failed = Vec::new();
    for setting in SETTINGS {
        let add = |who: &str| {
            let repo = small_repository(&bench, &format!("{who}-{setting}"), "true");
            match setting {
                "unset" => drop(run(&repo, &["config", "--unset", "core.precomposeunicode"])),
                _ => drop(run(&repo, &["config", "core.precomposeunicode", setting])),
            }
            if who == "git" {
                let allow = ["-c", "protocol.file.allow=always"];
                run(&repo, &[&allow[..], &["submodule", "--quiet", "add", "--", address, DECOMPOSED.0]].concat());
            } else {
                let engine = common::native(Vec::new());
                let location = engine.open(&repo).unwrap();
                engine.add_submodule(&location, address, DECOMPOSED.0, None, None, &Cancel::new()).unwrap();
            }
            (staged(&repo), std::fs::read_to_string(repo.join(".gitmodules")).unwrap())
        };
        let [by_git, ours] = ["git", "ours"].map(add);
        eprintln!("EVIDENCE|submodule add|{setting}|{by_git:?}");
        if ours != by_git {
            failed.push(format!("core.precomposeunicode {setting}\ngit:  {by_git:?}\nours: {ours:?}"));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}
