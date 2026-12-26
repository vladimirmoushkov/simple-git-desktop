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

/// Git with `core.precomposeunicode` off for one call, whatever the repository says: names are stored as they are given.
fn literally(folder: &Path, args: &[&str]) -> bool {
    git(folder, &[&["-c", "core.precomposeunicode=false"], args].concat())
}

fn written(text: &str) -> String {
    text.chars().map(|c| if c.is_ascii() { c.to_string() } else { c.escape_unicode().to_string() }).collect()
}

/// The lines of `packed-refs` and the files below `refs`, spelled as they are there.
fn stored(repo: &Path) -> Vec<String> {
    let git_dir = if repo.join(".git").exists() { repo.join(".git") } else { repo.to_path_buf() };
    let mut found = Vec::new();
    names(&git_dir, "refs", &mut found);
    found.retain(|name| git_dir.join(name).is_file());
    let packed = std::fs::read_to_string(git_dir.join("packed-refs")).unwrap_or_default();
    let lines = packed.lines().filter(|line| !line.starts_with(['#', '^']));
    found.extend(lines.filter_map(|line| line.split_once(' ')).map(|(id, name)| format!("packed {name} {}", &id[..7])));
    found.sort();
    found.iter().map(|line| written(line)).collect()
}

fn listed(repo: &Path) -> Vec<String> {
    let format = "--format=%(refname:lstrip=2) %(HEAD) %(worktreepath)";
    let lines = run(repo, &["for-each-ref", format, "refs/heads"]);
    lines.lines().map(|line| written(line).replace(&written(repo.to_str().unwrap()), "HERE")).collect()
}

const WHOLE: &str = "the\u{e9}me/r\u{e9}sum\u{e9}";

fn is_the_branch(name: &str) -> bool {
    name == BRANCH || name == WHOLE
}

/// A branch that was stored in pieces, as a file, packed or both. What Git lists, and what it leaves when it deletes or renames
/// the listed name, is printed. The engine finds it, shows it as the current one where HEAD names it, and when it says that
/// the branch is deleted or renamed, neither the branch nor its log is there any more under any spelling.
#[test]
fn a_branch_that_is_stored_in_pieces_goes_as_a_whole() {
    common::prepare();
    let engine = common::native(Vec::new());
    let bench = Sandbox::new("typed_stored");
    let mut failed = Vec::new();
    for setting in SETTINGS {
        for (at, how) in ["loose", "packed", "both"].into_iter().enumerate() {
            let make = |who: &str| {
                let place = place(&bench, &format!("{who}{at}"), setting);
                assert!(literally(&place.repo, &["branch", BRANCH]));
                if how != "loose" {
                    assert!(literally(&place.repo, &["pack-refs", "--all"]));
                }
                if how == "both" {
                    run(&place.repo, &["commit", "--quiet", "--allow-empty", "-m", "two"]);
                    assert!(literally(&place.repo, &["update-ref", &format!("refs/heads/{BRANCH}"), "HEAD"]));
                }
                place
            };
            let what = format!("core.precomposeunicode {setting}, {how}");
            let by_git = make("git").repo;
            eprintln!("EVIDENCE|typed_stored|{what}|{:?}|git lists {:?}", stored(&by_git), listed(&by_git));
            assert!(literally(&by_git, &["symbolic-ref", "HEAD", &format!("refs/heads/{BRANCH}")]));
            eprintln!("EVIDENCE|typed_stored|{what}|HEAD in pieces|git lists {:?}", listed(&by_git));
            assert!(literally(&by_git, &["symbolic-ref", "HEAD", "refs/heads/main"]));
            let names = run(&by_git, &["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"]);
            for name in names.lines().filter(|name| is_the_branch(name)) {
                let gone = git(&by_git, &["branch", "--delete", "--", name]);
                eprintln!("EVIDENCE|typed_stored|{what}|git deletes {}: {gone}|{:?}", written(name), stored(&by_git));
            }
            let renames = make("gitr").repo;
            let renamed = git(&renames, &["branch", "--move", BRANCH, "new"]);
            eprintln!("EVIDENCE|typed_stored|{what}|git renames: {renamed}|{:?}", stored(&renames));

            for act in ["delete", "rename"] {
                let ours = make(&format!("ours-{act}")).repo;
                let location = engine.open(&ours).unwrap();
                let mut check = |is_so: bool, said: String| {
                    if !is_so {
                        failed.push(format!("{what}, {act}: {said}\nstored: {:?}", stored(&ours)));
                    }
                };
                assert!(literally(&ours, &["symbolic-ref", "HEAD", &format!("refs/heads/{BRANCH}")]));
                let branches = engine.branches(&location).unwrap();
                let current: Vec<_> = branches.iter().filter(|branch| branch.worktree_path.is_some()).collect();
                let is_shown = !current.is_empty() && current.iter().all(|branch| is_the_branch(&branch.name));
                check(is_shown, format!("the current branch in {branches:?}"));
                for branch in branches.iter().filter(|branch| is_the_branch(&branch.name)) {
                    let used = engine.delete_branch(&location, &branch.name);
                    check(used.is_err(), "the branch that is checked out is deleted".to_string());
                }
                assert!(literally(&ours, &["symbolic-ref", "HEAD", "refs/heads/main"]));
                let Some(name) = branches.iter().map(|branch| &branch.name).find(|name| is_the_branch(name)) else {
                    check(false, format!("it is not listed: {branches:?}"));
                    continue;
                };
                let answer = match act {
                    "delete" => engine.delete_branch(&location, name),
                    _ => sgd_core::native_write::rename_branch(&engine, &location, name, "new", &Cancel::new()),
                };
                let left: Vec<_> = engine.branches(&location).unwrap().into_iter().map(|branch| branch.name).collect();
                let is_gone = !left.iter().any(|name| is_the_branch(name));
                check(answer.is_ok() && is_gone, format!("{answer:?}, and then there are {left:?}"));
                let log = ours.join(".git/logs/refs/heads").join(BRANCH);
                check(!log.exists(), "its log is still there".to_string());
                check(act == "delete" || left.iter().any(|name| name == "new"), format!("no new one in {left:?}"));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// Writes both spellings of the branch into `packed-refs` of `repo`: so both can be there on every disk. Their commits, the one of
/// the name in one piece first.
fn give_both(repo: &Path) -> [String; 2] {
    let commit = |text: &str| run(repo, &["commit-tree", "-p", "HEAD", "-m", text, "HEAD^{tree}"]).trim().to_string();
    let ids = [commit("whole"), commit("pieces")];
    assert!(literally(repo, &["pack-refs", "--all"]));
    let path = repo.join(".git/packed-refs");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<(String, String)> = text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split_once(' ').unwrap())
        .map(|(id, name)| (name.to_string(), id.to_string()))
        .collect();
    lines.push((format!("refs/heads/{WHOLE}"), ids[0].clone()));
    lines.push((format!("refs/heads/{BRANCH}"), ids[1].clone()));
    lines.sort();
    let lines: String = lines.into_iter().map(|(name, id)| format!("{id} {name}\n")).collect();
    std::fs::write(&path, format!("# pack-refs with: peeled fully-peeled sorted \n{lines}")).unwrap();
    ids
}

fn id_of(repo: &Path, name: &str) -> String {
    let args = ["-c", "core.precomposeunicode=false", "rev-parse", "--verify", "--quiet", name];
    String::from_utf8(command().current_dir(repo).args(args).output().unwrap().stdout).unwrap().trim().to_string()
}

/// Two branches of a server, one with each spelling: a disk of a Mac has one file for both. Whatever a fetch brings, each reference
/// has the commit of its own branch, or the person is told.
#[test]
fn a_fetch_of_two_spellings_mixes_no_branches() {
    common::prepare();
    let engine = common::native(Vec::new());
    let bench = Sandbox::new("typed_fetch");
    let mut failed = Vec::new();
    for setting in SETTINGS {
        let server = place(&bench, "server", setting).repo;
        let ids = give_both(&server);
        for who in ["git", "ours"] {
            let here = place(&bench, &format!("fetch-{who}"), setting).repo;
            run(&here, &["remote", "add", "origin", server.to_str().unwrap()]);
            for round in ["first", "second"] {
                let (is_done, told) = if who == "git" {
                    (git(&here, &["fetch", "--quiet", "origin"]), String::new())
                } else {
                    let answer = engine.fetch_noticing(&engine.open(&here).unwrap(), None, &Cancel::new(), None);
                    (answer.is_ok(), format!("{answer:?}"))
                };
                let found = [WHOLE, BRANCH].map(|name| id_of(&here, &format!("refs/remotes/origin/{name}")));
                let kept = [0, 1].map(|at| found[at] == ids[at]);
                let what = format!("core.precomposeunicode {setting}, {round} fetch by {who}");
                eprintln!("EVIDENCE|typed_fetch|{what}: {is_done} {told}|right {kept:?}|{:?}", stored(&here));
                if who == "ours" && kept != [true; 2] && is_done && !told.contains("not kept") {
                    failed.push(format!("{what}: {found:?} for {ids:?}, and nothing is said: {told}"));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// A push into a folder that has the branch with the other spelling, and the setting on, as `git init` leaves it on a Mac: that
/// branch keeps its commit.
#[test]
fn a_push_leaves_the_branch_with_the_other_spelling() {
    common::prepare();
    let engine = common::native(Vec::new());
    let bench = Sandbox::new("typed_push");
    let mut failed = Vec::new();
    for setting in SETTINGS {
        for (at, [first, second]) in [[WHOLE, BRANCH], [BRANCH, WHOLE]].into_iter().enumerate() {
            for (packs, who) in [(false, "git"), (false, "ours"), (true, "git"), (true, "ours")] {
                let here = place(&bench, &format!("push-{who}-{at}-{packs}"), setting);
                run(&here.bare, &["config", "core.precomposeunicode", "true"]);
                let ids = give_both(&here.repo);
                let bare = here.bare.to_str().unwrap();
                let refspec = |name: &str| format!("refs/heads/{name}:refs/heads/{name}");
                assert!(literally(&here.repo, &["push", "--quiet", bare, &refspec(first)]));
                if packs {
                    assert!(literally(&here.bare, &["pack-refs", "--all"]));
                }
                let before = id_of(&here.bare, &format!("refs/heads/{first}"));
                assert_eq!(before, ids[at]);
                let (is_done, told) = if who == "git" {
                    (literally(&here.repo, &["push", "--quiet", bare, &refspec(second)]), String::new())
                } else {
                    run(&here.repo, &["remote", "add", "origin", bare]);
                    let answer = engine.push(&engine.open(&here.repo).unwrap(), second, Some("origin"), None);
                    (answer.is_ok(), format!("{answer:?}"))
                };
                let after = id_of(&here.bare, &format!("refs/heads/{first}"));
                let what =
                    format!("core.precomposeunicode {setting}, packed {packs}, {} pushed by {who}", written(second));
                let left = stored(&here.bare);
                eprintln!("EVIDENCE|typed_push|{what}: {is_done} {told}|kept {}|{left:?}", after == before);
                if who == "ours" && after != before {
                    failed.push(format!("{what}: the other branch was {before} and is {after}: {told}"));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// A branch that goes into a folder with the setting on, and then moves on: where Git's second push goes, so does ours. The
/// folder has the branch in pieces at first, or as the first push of each names it, and may have packed it meanwhile. (A
/// push after which Git leaves the folder with both spellings is none to follow.)
#[test]
fn a_branch_that_is_pushed_can_be_pushed_again() {
    common::prepare();
    let engine = common::native(Vec::new());
    let bench = Sandbox::new("typed_again");
    let mut failed = Vec::new();
    for setting in SETTINGS {
        for (at, (in_pieces, packs)) in
            [(false, false), (false, true), (true, false), (true, true)].into_iter().enumerate()
        {
            let what = format!("core.precomposeunicode {setting}, first push in pieces {in_pieces}, packed {packs}");
            let [by_git, ours] = ["git", "ours"].map(|who| {
                let here = place(&bench, &format!("again-{who}-{at}"), setting);
                run(&here.bare, &["config", "core.precomposeunicode", "true"]);
                run(&here.repo, &["remote", "add", "origin", here.bare.to_str().unwrap()]);
                assert!(literally(&here.repo, &["branch", BRANCH]));
                let push = || match who {
                    "git" => (git(&here.repo, &["push", "--quiet", "--set-upstream", "origin", BRANCH]), String::new()),
                    _ => {
                        let location = engine.open(&here.repo).unwrap();
                        let branches = engine.branches(&location).unwrap();
                        let listed = branches.iter().find(|branch| is_the_branch(&branch.name)).expect("it is listed");
                        let answer = engine.push(&location, &listed.name, Some("origin"), None);
                        (answer.is_ok(), format!("{answer:?}"))
                    }
                };
                if in_pieces {
                    let refspec = format!("refs/heads/{BRANCH}:refs/heads/{BRANCH}");
                    assert!(literally(&here.repo, &["push", "--quiet", "origin", &refspec]));
                } else {
                    let (is_done, told) = push();
                    assert!(is_done, "{what}, the first push by {who}: {told}");
                }
                if packs {
                    assert!(literally(&here.bare, &["pack-refs", "--all"]));
                }
                let id =
                    run(&here.repo, &["commit-tree", "-p", "HEAD", "-m", "more", "HEAD^{tree}"]).trim().to_string();
                assert!(literally(&here.repo, &["update-ref", &format!("refs/heads/{BRANCH}"), &id]));
                let (is_done, told) = push();
                let left = stored(&here.bare);
                let arrived = [BRANCH, WHOLE].iter().any(|name| id_of(&here.bare, &format!("refs/heads/{name}")) == id);
                eprintln!("EVIDENCE|typed_again|{what}: {who} {is_done}, arrived {arrived}|{left:?}|{told}");
                (is_done, arrived, left, told)
            });
            let has_both = |left: &[String]| {
                [BRANCH, WHOLE].iter().all(|name| left.iter().any(|line| line.contains(&written(name))))
            };
            if by_git.0 && !has_both(&by_git.2) && !(ours.0 && ours.1) {
                failed.push(format!("{what}: Git's push goes, ours: {}\nthe folder: {:?}", ours.3, ours.2));
            }
            if ours.0 != ours.1 {
                failed.push(format!("{what}: ours says {}, and it arrived: {}", ours.3, ours.1));
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// A new branch while one with the other spelling is only packed. Where the disk has one file for both names, Git's new file
/// would answer for the packed one as well. Here the packed branch keeps its commit.
#[test]
fn a_new_branch_hides_no_packed_one() {
    common::prepare();
    let engine = common::native(Vec::new());
    let bench = Sandbox::new("typed_beside");
    let mut failed = Vec::new();
    for setting in SETTINGS {
        for (at, [first, second]) in [[WHOLE, BRANCH], [BRANCH, WHOLE]].into_iter().enumerate() {
            for who in ["git", "ours"] {
                let repo = place(&bench, &format!("beside-{who}-{at}"), setting).repo;
                assert!(literally(&repo, &["branch", first]));
                assert!(literally(&repo, &["pack-refs", "--all"]));
                run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "two"]);
                let name = format!("refs/heads/{first}");
                let before = id_of(&repo, &name);
                let (is_done, told) = if who == "git" {
                    (git(&repo, &["switch", "--quiet", "--create", second]), String::new())
                } else {
                    let answer = engine.create_branch(&engine.open(&repo).unwrap(), second);
                    (answer.is_ok(), format!("{answer:?}"))
                };
                let kept = id_of(&repo, &name) == before;
                let what = format!("core.precomposeunicode {setting}, {} beside the packed one", written(second));
                eprintln!("EVIDENCE|typed_beside|{what}: {who} {is_done}, kept {kept}|{:?}|{told}", stored(&repo));
                if who == "ours" && !kept {
                    failed.push(format!("{what}: the packed branch has another commit now: {told}"));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}
