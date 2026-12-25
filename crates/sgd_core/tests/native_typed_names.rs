//! Names that a person types or pastes with their accents in pieces: of a branch, a remote and a worktree. What Git makes of
//! them (`core.precomposeunicode` on, off and not set) is printed (`EVIDENCE`) and the engine is compared with it after each
//! step: the names of the references, their files on the disk, `packed-refs`, HEAD, the settings and the names on the remote.
//! Only macOS has a use for the setting; elsewhere both take the names as they are.

mod common;

use common::{Sandbox, command, run};
use sgd_core::{Cancel, Remote};
use std::path::{Path, PathBuf};

const SETTINGS: [&str; 3] = ["true", "false", "unset"];
const BRANCH: &str = "the\u{65}\u{301}me/re\u{301}sume\u{301}";
const REMOTE: &str = "re\u{301}mote";

struct Place {
    top: PathBuf,
    repo: PathBuf,
    bare: PathBuf,
}

fn place(bench: &Sandbox, who: &str, setting: &str) -> Place {
    let top = bench.root.join(format!("{who}-{setting}"));
    let repo = bench.init(&format!("{who}-{setting}/repo"));
    bench.write(&repo, "a.txt", "one\n");
    run(&repo, &["add", "."]);
    run(&repo, &["commit", "--quiet", "-m", "one"]);
    let bare = top.join("bare.git");
    run(&top, &["init", "--quiet", "--bare", "bare.git"]);
    run(&repo, &["config", "protocol.file.allow", "always"]);
    // (`git init` sets it on a disk of a Mac only)
    drop(command().current_dir(&repo).args(["config", "--unset", "core.precomposeunicode"]).output());
    if setting != "unset" {
        run(&repo, &["config", "core.precomposeunicode", setting]);
    }
    Place { top, repo, bare }
}

/// The names of all files and folders below `folder`, as the disk lists them.
fn names(folder: &Path, relative: &str, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(folder.join(relative)) else { return };
    for entry in entries.map(|entry| entry.unwrap()) {
        let name = entry.file_name().into_string().unwrap();
        let path = if relative.is_empty() { name } else { format!("{relative}/{name}") };
        found.push(path.clone());
        if entry.file_type().unwrap().is_dir() {
            names(folder, &path, found);
        }
    }
}

/// Everything that has a name, with the letters beyond ASCII written out.
fn state(place: &Place) -> Vec<String> {
    let git_dir = place.repo.join(".git");
    let mut found = Vec::new();
    for (what, folder) in
        [("refs", git_dir.join("refs")), ("logs", git_dir.join("logs")), ("bare", place.bare.join("refs"))]
    {
        let mut below = Vec::new();
        names(&folder, "", &mut below);
        found.extend(below.into_iter().map(|name| format!("{what}/{name}")));
    }
    let mut worktrees = Vec::new();
    names(&git_dir, "worktrees", &mut worktrees);
    found.extend(
        worktrees.iter().filter(|name| name.matches('/').count() == 1 || name.ends_with("/logs/HEAD")).cloned(),
    );
    // (Git and the engine write a path of Windows with either slash, and in a config with each `\` twice)
    let top = place.top.to_str().unwrap();
    let ways = [top.replace('\\', "\\\\"), top.to_string(), top.replace('\\', "/")];
    let below_top = |text: &str| ways.iter().fold(text.to_string(), |text, way| text.replace(way.as_str(), ""));
    // (of `logs/HEAD` the name only: it holds commit ids, which differ when the two commits are made in different seconds)
    let is_told =
        |name: &&String| name.ends_with("/gitdir") || (name.ends_with("/HEAD") && !name.ends_with("/logs/HEAD"));
    for file in worktrees.iter().filter(is_told) {
        found.push(format!("{file}: {}", below_top(std::fs::read_to_string(git_dir.join(file)).unwrap().trim())));
    }
    for repo in [&place.repo, &place.bare] {
        found.extend(run(repo, &["for-each-ref", "--format=ref %(refname) %(symref)"]).lines().map(str::to_string));
    }
    let packed = std::fs::read_to_string(git_dir.join("packed-refs")).unwrap_or_default();
    found.extend(packed.lines().filter_map(|line| line.split_once(' ')).map(|(_, name)| format!("packed {name}")));
    found.push(format!("HEAD {}", std::fs::read_to_string(git_dir.join("HEAD")).unwrap().trim()));
    let config = std::fs::read_to_string(git_dir.join("config")).unwrap();
    let shown = |line: &&str| line.contains("remote") || line.contains("branch") || line.contains("merge");
    found.extend(config.lines().filter(shown).map(|line| format!("config {}", below_top(line.trim()))));
    found.sort();
    found
        .iter()
        .map(|line| {
            line.chars().map(|c| if c.is_ascii() { c.to_string() } else { c.escape_unicode().to_string() }).collect()
        })
        .collect()
}

fn git(folder: &Path, args: &[&str]) -> bool {
    let output = command().current_dir(folder).args(args).output().unwrap();
    if !output.status.success() {
        eprintln!("git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }
    output.status.success()
}

/// What Git does and what the engine does, one step after the other, each in its own repository.
type Step<'a> = (&'a str, &'a dyn Fn(&Place) -> bool, &'a dyn Fn(&Place) -> anyhow::Result<()>);

fn compare(name: &str, steps: &[Step<'_>]) {
    common::prepare();
    let bench = Sandbox::new(name);
    let mut failed = Vec::new();
    for setting in SETTINGS {
        let [by_git, ours] = ["git", "ours"].map(|who| place(&bench, who, setting));
        let mut is_same = true;
        for (step, theirs, own) in steps {
            let accepted = theirs(&by_git);
            let expected = state(&by_git);
            eprintln!("EVIDENCE|{name}|{setting}|{step}|{accepted}|{expected:#?}");
            // (after a difference the engine's next steps would only say it again; Git's are still of use)
            if !is_same {
                continue;
            }
            let answer = own(&ours);
            let found = state(&ours);
            if answer.is_ok() != accepted || found != expected {
                let only = |some: &[String], other: &[String]| {
                    some.iter().filter(|line| !other.contains(line)).cloned().collect::<Vec<_>>()
                };
                failed.push(format!(
                    "core.precomposeunicode {setting}, {step}: Git {accepted}, ours {answer:?}\nonly Git: {:#?}\nonly ours: {:#?}",
                    only(&expected, &found),
                    only(&found, &expected)
                ));
                is_same = false;
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

#[test]
fn a_branch_is_made_switched_packed_and_deleted_as_by_git() {
    let engine = common::native(Vec::new());
    let engine = &engine;
    let pack = |place: &Place| git(&place.repo, &["pack-refs", "--all"]);
    let on_main = |place: &Place| engine.switch(&engine.open(&place.repo)?, "main", None, &Cancel::new());
    compare(
        "typed_branch",
        &[
            ("create", &|place| git(&place.repo, &["switch", "--quiet", "--create", BRANCH]), &|place| {
                engine.create_branch(&engine.open(&place.repo)?, BRANCH)
            }),
            ("create again", &|place| git(&place.repo, &["switch", "--quiet", "--create", BRANCH]), &|place| {
                engine.create_branch(&engine.open(&place.repo)?, BRANCH)
            }),
            ("back", &|place| git(&place.repo, &["switch", "--quiet", "main"]), &on_main),
            ("switch", &|place| git(&place.repo, &["switch", "--quiet", BRANCH]), &|place| {
                engine.switch(&engine.open(&place.repo)?, BRANCH, None, &Cancel::new())
            }),
            ("back again", &|place| git(&place.repo, &["switch", "--quiet", "main"]), &on_main),
            ("pack", &pack, &|place| pack(place).then_some(()).ok_or_else(|| anyhow::anyhow!("not packed"))),
            ("delete", &|place| git(&place.repo, &["branch", "--quiet", "--delete", "--", BRANCH]), &|place| {
                engine.delete_branch(&engine.open(&place.repo)?, BRANCH)
            }),
        ],
    );
}

#[test]
fn a_remote_and_a_pushed_branch_are_named_as_by_git() {
    let engine = common::native(Vec::new());
    let engine = &engine;
    let add = |place: &Place| git(&place.repo, &["remote", "add", REMOTE, place.bare.to_str().unwrap()]);
    compare(
        "typed_remote",
        &[
            ("add a remote", &add, &|place| {
                let url = place.bare.to_str().unwrap().to_string();
                let remote = Remote { name: REMOTE.to_string(), url, account: String::new() };
                engine.save_remote(&engine.open(&place.repo)?, &remote, true)
            }),
            ("create", &|place| git(&place.repo, &["switch", "--quiet", "--create", BRANCH]), &|place| {
                engine.create_branch(&engine.open(&place.repo)?, BRANCH)
            }),
            ("push", &|place| git(&place.repo, &["push", "--quiet", "--set-upstream", REMOTE, BRANCH]), &|place| {
                engine.push(&engine.open(&place.repo)?, BRANCH, Some(REMOTE), None)
            }),
        ],
    );
}

#[test]
fn a_worktree_and_its_branch_are_named_as_by_git() {
    let engine = common::native(Vec::new());
    let engine = &engine;
    compare(
        "typed_worktree",
        &[(
            "add",
            &|place| {
                let folder = place.top.join("tre\u{301}e");
                git(&place.repo, &["worktree", "add", "--quiet", "-b", BRANCH, folder.to_str().unwrap(), "HEAD"])
            },
            &|place| {
                let folder = place.top.join("tre\u{301}e");
                engine.add_worktree(&engine.open(&place.repo)?, &folder, BRANCH, Some("HEAD"), None, &Cancel::new())
            },
        )],
    );
}

/// The app has nothing to rename a branch or to make a tag: what Git does with such a name is only printed.
#[test]
fn what_git_does_with_a_renamed_branch_and_a_tag() {
    common::prepare();
    let bench = Sandbox::new("typed_only_git");
    for setting in SETTINGS {
        let place = place(&bench, "git", setting);
        assert!(git(&place.repo, &["branch", "plain"]));
        let renamed = git(&place.repo, &["branch", "--move", "plain", BRANCH]);
        let tagged = git(&place.repo, &["tag", "ta\u{301}g"]);
        eprintln!("EVIDENCE|typed_only_git|{setting}|renamed {renamed}, tagged {tagged}|{:#?}", state(&place));
    }
}
