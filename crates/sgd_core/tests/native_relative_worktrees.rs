//! Worktrees whose registration names their folder by a path from the registration itself, as Git writes it with
//! `worktree.useRelativePaths` or `git worktree add --relative-paths` (Git 2.48 and later), beside Git.
mod common;

use std::path::{Path, PathBuf};

use common::{Sandbox, command, run};
use sgd_core::native_write::{rename_branch, set_failpoint};
use sgd_core::{Cancel, Git, RepositoryLocation, Worktree};

/// `main` with the worktrees `linked` (branch `there`, by relative paths) and `plain` (branch `plain`, by whole ones).
struct Scene {
    sandbox: Sandbox,
    main: PathBuf,
    linked: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Scene {
        let sandbox = Sandbox::new(name);
        let main = sandbox.init("main");
        sandbox.write(&main, "a", "one\n");
        sandbox.commit(&main, "one");
        run(&main, &["worktree", "add", "--quiet", "--relative-paths", "-b", "there", "../linked"]);
        run(&main, &["worktree", "add", "--quiet", "-b", "plain", "../plain"]);
        let scene = Scene { linked: sandbox.path(&["linked"]), sandbox, main };
        assert_eq!(scene.registration("linked"), "../../../../linked/.git\n");
        assert_eq!(std::fs::read_to_string(scene.linked.join(".git")).unwrap(), FROM_LINKED);
        scene
    }

    fn registration(&self, id: &str) -> String {
        std::fs::read_to_string(self.gitdir(id)).unwrap()
    }

    fn gitdir(&self, id: &str) -> PathBuf {
        self.main.join(".git/worktrees").join(id).join("gitdir")
    }

    /// What a write can have changed, with the scene's own folder as `D`: the registrations, the `.git` file of each folder,
    /// the settings, and Git's list with its word on what a prune would clean away.
    fn looks(&self) -> Vec<String> {
        let read = |path: PathBuf| format!("{:?}", std::fs::read_to_string(path).ok());
        let mut looks = vec![read(self.main.join(".git/config"))];
        for id in ["linked", "plain"] {
            looks.push(read(self.gitdir(id)));
            looks.push(read(self.main.join(".git/worktrees").join(id).join("locked")));
        }
        looks.extend(PLACES.map(|place| read(self.sandbox.path(&[place, ".git"]))));
        let list = run(&self.main, &["worktree", "list", "--porcelain"]);
        looks.push(list.lines().filter(|line| !line.starts_with("HEAD ")).collect::<Vec<_>>().join("\n"));
        looks.push(asked(&self.main, &["worktree", "prune", "--dry-run", "--verbose", "--expire=now"]).1);
        looks.iter().map(|text| self.told(text)).collect()
    }

    fn told(&self, text: &str) -> String {
        text.replace('\\', "/").replace(&slashed(&self.sandbox.root), "D")
    }
}

const FROM_LINKED: &str = "gitdir: ../main/.git/worktrees/linked\n";
const PLACES: [&str; 5] = ["linked", "plain", "moved", "deep/er/moved", "deep/linked"];

fn slashed(path: &Path) -> String {
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf()).to_string_lossy().replace('\\', "/");
    real.trim_start_matches("//?/").to_string()
}

fn asked(repo: &Path, args: &[&str]) -> (bool, String) {
    let output = command().current_dir(repo).args(args).output().unwrap();
    let said = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8_lossy(&said).into_owned())
}

/// Path, branch and "missing" of each worktree, by the engine and by Git.
fn listed(git: &Git, from: &Path) -> (Vec<String>, Vec<String>) {
    let here = git.open(from).unwrap();
    let line =
        |path: String, branch: &str, is_gone: bool| format!("{path} {branch} {}", if is_gone { "missing" } else { "" });
    let ours = git.worktrees(&here).unwrap();
    let ours = ours.iter().map(|one| {
        line(one.path.to_string_lossy().replace('\\', "/"), one.branch.as_deref().unwrap_or("-"), one.is_prunable)
    });
    let text = run(from, &["worktree", "list", "--porcelain"]);
    let gits = text.trim_end().split("\n\n").map(|one| {
        let find = |key: &str| one.lines().find_map(|line| line.strip_prefix(key));
        let branch = find("branch refs/heads/").unwrap_or("-");
        line(find("worktree ").unwrap().to_string(), branch, find("prunable").is_some())
    });
    (ours.collect(), gits.collect())
}

fn worktree(git: &Git, here: &RepositoryLocation, branch: &str) -> Worktree {
    let all = git.worktrees(here).unwrap();
    all.iter().find(|one| one.branch.as_deref() == Some(branch)).unwrap_or_else(|| panic!("{branch}: {all:?}")).clone()
}

#[test]
fn it_is_listed_with_its_place_from_every_worktree() {
    let git = common::native([]);
    let scene = Scene::new("relative_list");
    let plain = scene.sandbox.path(&["plain"]);
    for from in [&scene.main, &scene.linked, &plain] {
        let (ours, gits) = listed(&git, from);
        assert_eq!(ours, gits, "from {from:?}");
        assert_eq!(gits.len(), 3);
        // the list of the branches, with where each is checked out
        let here = git.open(from).unwrap();
        let mut ours: Vec<String> = git
            .branches(&here)
            .unwrap()
            .iter()
            .map(|one| {
                let place = one.worktree_path.as_ref().map(|path| path.to_string_lossy().replace('\\', "/"));
                format!("{} {}", one.name, place.unwrap_or_default())
            })
            .collect();
        ours.sort();
        assert_eq!(ours.join("\n"), run(from, &["branch", "--format=%(refname:short) %(worktreepath)"]).trim_end());
    }
}

#[test]
fn every_form_of_the_path_is_read_as_git_reads_it() {
    let git = common::native([]);
    let scene = Scene::new("relative_forms");
    std::fs::create_dir_all(scene.sandbox.path(&["deep"])).unwrap();
    let mut forms = vec![
        "../../../../linked/.git\n",
        "../../../../linked/.git",
        "../../../../linked/.git\r\n",
        "./../../../../linked/.git\n",
        "../../../../nowhere/../linked/.git\n",
        "../../../../deep/../linked/.git\n",
        "../../../../linked\n",
        "../../../../gone/.git\n",
        "linked/.git\n",
        "",
    ];
    if cfg!(unix) {
        #[cfg(unix)]
        for (to, name) in [(&scene.linked, "link"), (&scene.sandbox.root, "deep/up")] {
            std::os::unix::fs::symlink(to, scene.sandbox.path(&[name])).unwrap();
        }
        forms.extend(["../../../../link/.git\n", "../../../../deep/up/linked/.git\n"]);
    }
    for form in forms {
        std::fs::write(scene.gitdir("linked"), form).unwrap();
        let (ours, gits) = listed(&git, &scene.main);
        assert_eq!(ours, gits, "{form:?}");
    }
    // a line without a path is a place that isn't there
    std::fs::write(scene.gitdir("linked"), "\n").unwrap();
    assert!(asked(&scene.main, &["worktree", "list"]).1.contains("prunable"));
    assert!(worktree(&git, &git.open(&scene.main).unwrap(), "there").is_prunable);
}

/// The folders moved together keep their places to each other, and a repository without the extension is read alike.
#[test]
fn a_repository_that_was_moved_with_its_worktrees_and_one_without_the_extension() {
    let git = common::native([]);
    let scene = Scene::new("relative_moved");
    run(&scene.main, &["config", "--unset", "extensions.relativeWorktrees"]);
    run(&scene.main, &["config", "core.repositoryFormatVersion", "0"]);
    let (ours, gits) = listed(&git, &scene.main);
    assert_eq!(ours, gits);

    let new = scene.sandbox.path(&["new"]);
    std::fs::create_dir(&new).unwrap();
    for name in ["main", "linked"] {
        std::fs::rename(scene.sandbox.path(&[name]), new.join(name)).unwrap();
    }
    for from in ["main", "linked"] {
        let (ours, gits) = listed(&git, &new.join(from));
        assert_eq!(ours, gits, "{from}");
        assert!(gits.iter().any(|line| line.contains("/new/linked there ") && !line.ends_with("missing")), "{gits:?}");
    }
}

/// Status, stage, commit, a new branch and a fetch in the worktree and in the main one, each checked by Git.
#[test]
fn the_everyday_actions_work_in_both() {
    let git = common::native([]);
    let scene = Scene::new("relative_everyday");
    let server = scene.sandbox.path(&["server"]);
    run(&scene.sandbox.root, &["clone", "--quiet", "--bare", &slashed(&scene.main), &slashed(&server)]);
    run(&scene.main, &["remote", "add", "origin", &slashed(&server)]);
    for (at, repo) in [&scene.linked, &scene.main].into_iter().enumerate() {
        let here = git.open(repo).unwrap();
        std::fs::write(repo.join("a"), "two\n").unwrap();
        let changes = git.status(&here).unwrap().changes;
        assert_eq!(changes.len(), 1);
        git.stage(&here, &changes).unwrap();
        git.commit(&here, "two", None, None, &Cancel::new()).unwrap();
        assert_eq!(run(repo, &["log", "-1", "--format=%s"]), "two\n");
        git.fetch_noticing(&here, None, &Cancel::new(), None).unwrap();
        git.create_branch(&here, &format!("new-{at}")).unwrap();
        assert_eq!(run(repo, &["status", "--porcelain", "--branch"]), format!("## new-{at}\n"));
    }
    run(&scene.main, &["fsck", "--strict"]);
    assert_eq!(scene.registration("linked"), "../../../../linked/.git\n");
}

/// What Git refuses because the branch is checked out there is refused here, with the place of the folder in the words.
#[test]
fn its_branch_is_in_use_and_the_words_name_its_place() {
    let git = common::native([]);
    let scene = Scene::new("relative_in_use");
    let place = slashed(&scene.linked);
    let here = git.open(&scene.main).unwrap();
    run(&scene.sandbox.path(&["plain"]), &["commit", "--quiet", "--allow-empty", "-m", "two"]);
    let server = scene.sandbox.path(&["server"]);
    run(&scene.sandbox.root, &["clone", "--quiet", "--bare", &slashed(&scene.main), "server"]);
    run(&scene.main, &["remote", "add", "origin", &slashed(&server)]);
    run(&scene.main, &["config", "remote.origin.fetch", "+refs/heads/plain:refs/heads/there"]);
    let before = scene.looks();
    for (what, args, ours) in [
        ("switch", &["switch", "there"][..], git.switch_noticing(&here, "there", None, &Cancel::new()).map(drop)),
        ("delete", &["branch", "-d", "there"], git.delete_branch(&here, "there")),
        (
            "add",
            &["worktree", "add", "../second", "there"],
            git.add_worktree(&here, &scene.sandbox.path(&["second"]), "there", None, None, &Cancel::new()),
        ),
        ("fetch", &["fetch", "origin"], git.fetch(&here, &Cancel::new(), None)),
    ] {
        let (worked, said) = asked(&scene.main, args);
        assert!(!worked && said.contains(&place), "{what}: {said}");
        let said = format!("{:#}", ours.expect_err(what)).replace('\\', "/");
        assert!(said.contains(&place) && !said.contains("../"), "{what}: {said}");
        assert_eq!(scene.looks(), before, "{what}");
    }
    // a new name for it, which the worktree gets as well
    rename_branch(&git, &here, "there", "elsewhere", &Cancel::new()).unwrap();
    assert_eq!(run(&scene.linked, &["status", "--porcelain", "--branch"]), "## elsewhere\n");
}

type Ours = fn(&Git, &RepositoryLocation, &Scene) -> anyhow::Result<()>;

#[test]
fn lock_unlock_remove_and_move_end_as_with_git() {
    let git = common::native([]);
    fn there(git: &Git, here: &RepositoryLocation) -> Worktree {
        worktree(git, here, "there")
    }
    let rows: [(&str, &[&[&str]], Ours); 7] = [
        ("lock", &[&["worktree", "lock", "--reason", "why", "../linked"]], |git, here, _| {
            git.lock_worktree(here, &there(git, here), Some("why"))
        }),
        (
            "lock and unlock",
            &[&["worktree", "lock", "../linked"], &["worktree", "unlock", "../linked"]],
            |git, here, _| {
                git.lock_worktree(here, &there(git, here), None)?;
                git.unlock_worktree(here, &there(git, here))
            },
        ),
        ("remove", &[&["worktree", "remove", "../linked"]], |git, here, _| {
            git.remove_worktree(here, &there(git, here))
        }),
        ("move beside", &[&["worktree", "move", "../linked", "../moved"]], |git, here, scene| {
            git.move_worktree(here, &there(git, here), &scene.sandbox.path(&["moved"]))
        }),
        ("move to another depth", &[&["worktree", "move", "../linked", "../deep/er/moved"]], |git, here, scene| {
            git.move_worktree(here, &there(git, here), &scene.sandbox.path(&["deep/er/moved"]))
        }),
        ("move into a folder", &[&["worktree", "move", "../linked", "../deep"]], |git, here, scene| {
            git.move_worktree(here, &there(git, here), &scene.sandbox.path(&["deep"]))
        }),
        ("move the other one", &[&["worktree", "move", "../plain", "../moved"]], |git, here, scene| {
            git.move_worktree(here, &worktree(git, here, "plain"), &scene.sandbox.path(&["moved"]))
        }),
    ];
    for (what, args, ours) in rows {
        let [gits, engine] = ["relative_by_git", "relative_by_us"].map(|name| {
            let scene = Scene::new(name);
            std::fs::create_dir_all(scene.sandbox.path(&["deep/er"])).unwrap();
            std::fs::write(scene.linked.join("ignored-by-nobody"), "").unwrap();
            std::fs::remove_file(scene.linked.join("ignored-by-nobody")).unwrap();
            scene
        });
        args.iter().for_each(|args| drop(run(&gits.main, args)));
        ours(&git, &git.open(&engine.main).unwrap(), &engine).unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(engine.looks(), gits.looks(), "{what}");
        for place in PLACES.map(|place| engine.sandbox.path(&[place])).iter().filter(|place| place.exists()) {
            if place.join(".git").exists() {
                assert_eq!(run(place, &["status", "--porcelain"]), "", "{what}: {place:?}");
                let (ours, gits) = listed(&git, place);
                assert_eq!(ours, gits, "{what}");
            }
        }
    }
}

#[test]
fn a_removal_with_changes_in_it_is_refused() {
    let git = common::native([]);
    let scene = Scene::new("relative_changed");
    std::fs::write(scene.linked.join("a"), "mine\n").unwrap();
    let here = git.open(&scene.main).unwrap();
    let before = scene.looks();
    assert!(!asked(&scene.main, &["worktree", "remove", "../linked"]).0);
    let error = git.remove_worktree(&here, &worktree(&git, &here, "there")).unwrap_err();
    assert!(format!("{error:#}").contains("contains modified or untracked files"), "{error:#}");
    assert_eq!(scene.looks(), before);
    assert_eq!(std::fs::read_to_string(scene.linked.join("a")).unwrap(), "mine\n");
}

/// A move that can't be done, or is stopped at one of its steps, leaves a worktree that Git and the engine read, and one
/// that is offered again: the same move then ends as Git's.
#[test]
fn a_move_that_fails_or_is_stopped_leaves_a_worktree_that_works() {
    let git = common::native([]);
    let done = Scene::new("relative_stop_git");
    std::fs::create_dir_all(done.sandbox.path(&["deep/er"])).unwrap();
    run(&done.main, &["worktree", "move", "../linked", "../deep/er/moved"]);

    // no folder to move it into: found before anything is written, as with Git
    let scene = Scene::new("relative_no_parent");
    let here = git.open(&scene.main).unwrap();
    let before = scene.looks();
    git.move_worktree(&here, &worktree(&git, &here, "there"), &scene.sandbox.path(&["none/moved"])).unwrap_err();
    assert_eq!(scene.looks(), before);

    for (step, dies) in [("close:.git", false), ("close:.git", true), ("close:gitdir", false), ("close:gitdir", true)] {
        let scene = Scene::new("relative_stop");
        let to = scene.sandbox.path(&["deep/er/moved"]);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        let here = git.open(&scene.main).unwrap();
        let before = scene.looks();
        let one = worktree(&git, &here, "there");
        let hit = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = hit.clone();
        set_failpoint(Some(Box::new(move |name| (name == step && !seen.replace(true)).then_some(dies))));
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| git.move_worktree(&here, &one, &to)));
        set_failpoint(None);
        let what = format!("{step}, {}", if dies { "ends the program" } else { "fails" });
        assert!(hit.get(), "{what}: no such step");
        assert_eq!(ended.is_err(), dies, "{what}: {ended:?}");
        if let Ok(ended) = ended {
            ended.unwrap_err();
            assert_eq!(scene.looks(), before, "{what}: it is as it was");
        }
        // (what the write was at has a name of its own, which nobody reads)
        let at = [scene.linked.clone(), to.clone()].into_iter().find(|folder| folder.exists()).unwrap();
        assert_eq!(asked(&at, &["status", "--porcelain", "--untracked-files=no"]), (true, String::new()), "{what}");
        let (ours, gits) = listed(&git, &scene.main);
        assert_eq!(ours, gits, "{what}");
        git.move_worktree(&here, &worktree(&git, &here, "there"), &to)
            .unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(scene.looks(), done.looks(), "{what}: the second try");
    }
}

/// A folder that a person moved: the place that they choose is taken when its `.git` file proves it, and both files then name
/// each other as after `git worktree repair`.
#[test]
fn a_folder_that_was_moved_by_hand_is_found_where_it_is_now() {
    let git = common::native([]);
    // (and one that is registered by a whole path)
    for (to, is_whole) in [("moved", false), ("deep/er/moved", false), ("moved", true)] {
        let [gits, engine] = ["relative_hand_git", "relative_hand_us"].map(|name| {
            let scene = Scene::new(name);
            std::fs::create_dir_all(scene.sandbox.path(&["deep/er"])).unwrap();
            if is_whole {
                std::fs::write(scene.gitdir("linked"), slashed(&scene.linked) + "/.git\n").unwrap();
            }
            std::fs::rename(&scene.linked, scene.sandbox.path(&[to])).unwrap();
            scene
        });
        run(&gits.main, &["worktree", "repair", &format!("../{to}")]);
        let here = git.open(&engine.main).unwrap();
        let (one, now) = (worktree(&git, &here, "there"), engine.sandbox.path(&[to]));
        assert!(one.is_prunable);

        // the worktree of another repository, laid out in the same way, is not taken for it
        let other = Scene::new("relative_hand_other");
        let before = [engine.looks(), other.looks()];
        assert_eq!(git.moved_worktree_folder(&here, &one, &other.linked).unwrap(), None);
        git.move_worktree(&here, &one, &other.linked).unwrap_err();
        assert_eq!([engine.looks(), other.looks()], before);

        assert_eq!(git.moved_worktree_folder(&here, &one, &now).unwrap(), Some(now.clone()));
        git.move_worktree(&here, &one, &now).unwrap_or_else(|error| panic!("{to}: {error:#}"));
        assert_eq!(engine.looks(), gits.looks(), "{to}");
        assert_eq!(run(&now, &["status", "--porcelain"]), "");
    }
}

/// With the setting on Git writes relative paths. That is refused, for a new worktree and for a move.
#[test]
fn with_the_setting_on_nothing_is_added_or_moved() {
    let git = common::native([]);
    for (text, says) in [
        ("[worktree]\n\tuseRelativePaths = true\n", "worktree.useRelativePaths is on"),
        ("[worktree]\n\tuseRelativePaths\n", "worktree.useRelativePaths is on"),
        (
            "[worktree]\n\tuseRelativePaths = perhaps\n",
            "bad boolean config value 'perhaps' for 'worktree.useRelativePaths'",
        ),
    ] {
        let scene = Scene::new("relative_setting");
        let config = scene.main.join(".git/config");
        let settings = std::fs::read_to_string(&config).unwrap();
        let before = scene.looks();
        std::fs::write(&config, settings.clone() + text).unwrap();
        let here = git.open(&scene.main).unwrap();
        let moved = git.move_worktree(&here, &worktree(&git, &here, "there"), &scene.sandbox.path(&["moved"]));
        let added = git.add_worktree(&here, &scene.sandbox.path(&["new"]), "new", Some("main"), None, &Cancel::new());
        for error in [moved.unwrap_err(), added.unwrap_err()] {
            assert!(format!("{error:#}").to_lowercase().contains(&says.to_lowercase()), "{text}: {error:#}");
        }
        assert_eq!(std::fs::read_to_string(&config).unwrap(), settings.clone() + text);
        // (Git gives no list with a word that it doesn't know)
        std::fs::write(&config, settings).unwrap();
        assert_eq!(scene.looks(), before, "{text}");
        assert!(!asked(&scene.main, &["rev-parse", "--verify", "--quiet", "refs/heads/new"]).0);
        assert!(!scene.sandbox.path(&["new"]).exists());
    }
}

/// The refresh reads the list again only when this value is another one.
#[test]
fn the_stamp_tells_when_the_folder_goes_and_comes_back() {
    let git = common::native([]);
    let scene = Scene::new("relative_stamp");
    let here = git.open(&scene.main).unwrap();
    let stamp = || git.read_repository_stamp(&here).worktrees;
    let before = stamp();
    std::fs::rename(&scene.linked, scene.sandbox.path(&["away"])).unwrap();
    let gone = stamp();
    assert_ne!(gone, before);
    assert!(worktree(&git, &here, "there").is_prunable);
    std::fs::rename(scene.sandbox.path(&["away"]), &scene.linked).unwrap();
    assert_eq!(stamp(), before);
}
