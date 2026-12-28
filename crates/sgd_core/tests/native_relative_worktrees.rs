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

/// `main` with a worktree `whole`, and the setting on as a person writes it. Nothing says yet that there are relative paths.
fn with_the_setting(name: &str, config: impl Fn(String) -> String) -> (Sandbox, PathBuf) {
    let sandbox = Sandbox::new(name);
    let main = sandbox.init("main");
    sandbox.write(&main, "a", "one\n");
    sandbox.commit(&main, "one");
    run(&main, &["worktree", "add", "--quiet", "-b", "whole", "../whole"]);
    std::fs::create_dir_all(sandbox.path(&["deep/er"])).unwrap();
    let file = main.join(".git/config");
    let text = config(std::fs::read_to_string(&file).unwrap()) + "[worktree]\n\tuseRelativePaths = true\n";
    std::fs::write(&file, text).unwrap();
    (sandbox, main)
}

/// The settings, both files of each worktree with their modes, and the branches of a repository below `root`.
fn written(root: &Path, git_folder: &Path) -> Vec<String> {
    let real = slashed(root);
    let shown = |file: &Path| {
        let text =
            String::from_utf8_lossy(&std::fs::read(file).unwrap_or_default()).replace('\\', "/").replace(&real, "D");
        #[cfg(unix)]
        let text = {
            use std::os::unix::fs::PermissionsExt;
            format!("{:o} {text}", file.metadata().map_or(0, |file| file.permissions().mode()))
        };
        text
    };
    let mut lines = vec![shown(&git_folder.join("config"))];
    let entries = std::fs::read_dir(git_folder.join("worktrees")).unwrap();
    let mut found: Vec<PathBuf> = entries.map(|one| one.unwrap().path()).collect();
    found.sort();
    for one in found {
        let text = std::fs::read(one.join("gitdir")).unwrap_or_default();
        let dot_git = one.canonicalize().unwrap().join(String::from_utf8_lossy(&text).trim_end());
        let id = one.file_name().unwrap().display();
        lines.push(format!("{id} | {} | {}", shown(&one.join("gitdir")), shown(&dot_git)));
    }
    lines.push(run(git_folder, &["for-each-ref", "--format=%(refname)"]));
    lines
}

/// Git and the engine read every worktree of the repository, and find nothing changed in it.
fn all_are_read(git: &Git, from: &Path, what: &str) {
    let (ours, gits) = listed(git, from);
    assert_eq!(ours, gits, "{what}");
    for line in gits.iter().filter(|line| !line.ends_with("missing") && !line.contains(" - ")) {
        let folder = PathBuf::from(line.split(' ').next().unwrap());
        // (Git goes into a folder on a share only when it is told that it is safe: said for this command, in no file)
        let safe: &[&str] = if line.starts_with("//") { &["-c", "safe.directory=*"] } else { &[] };
        let (works, said) = asked(&folder, &[safe, &["status", "--porcelain", "--untracked-files=no"]].concat());
        assert!(works && said.is_empty(), "{what}: {line}: {said}");
        assert!(git.status(&git.open(&folder).unwrap()).unwrap().changes.iter().all(|one| one.is_untracked), "{what}");
    }
}

#[derive(Clone, Copy)]
enum Act {
    /// A new worktree with the branch `new` from this start.
    Add(&'static str),
    Move(&'static str),
    /// A person has moved this folder, and says where it is now. (`git worktree repair`)
    Follow(&'static str),
}

/// A new worktree and a moved one, by whole paths before or by relative ones, wherever they are: the files that name
/// each other and the settings of the repository are those that Git writes, byte for byte.
#[test]
fn with_the_setting_on_the_files_are_those_of_git() {
    let git = common::native([]);
    type Before = fn(&Sandbox, &Path);
    fn nothing(_: &Sandbox, _: &Path) {}
    fn relative(sandbox: &Sandbox, main: &Path) {
        run(main, &["worktree", "add", "--quiet", "-b", "other", &slashed(&sandbox.path(&["other"]))]);
        assert_eq!(
            std::fs::read_to_string(main.join(".git/worktrees/other/gitdir")).unwrap(),
            "../../../../other/.git\n"
        );
    }
    /// (`git worktree repair` looks after all worktrees, ours after the one that it is asked for)
    fn relative_alone(sandbox: &Sandbox, main: &Path) {
        relative(sandbox, main);
        run(main, &["worktree", "remove", "../whole"]);
    }
    fn shared(_: &Sandbox, main: &Path) {
        run(main, &["config", "core.sharedRepository", "group"]);
    }
    fn far(_: &Sandbox, main: &Path) {
        run(main, &["update-ref", "refs/remotes/origin/far", "main"]);
        run(main, &["config", "remote.origin.url", "../nowhere"]);
        run(main, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    }
    fn without_a_value(_: &Sandbox, main: &Path) {
        let file = main.join(".git/config");
        let text = std::fs::read_to_string(&file).unwrap().replace("useRelativePaths = true", "useRelativePaths");
        std::fs::write(&file, text).unwrap();
    }
    #[cfg(unix)]
    fn linked(sandbox: &Sandbox, _: &Path) {
        std::fs::create_dir_all(sandbox.path(&["far/away"])).unwrap();
        for (to, name) in [("far/away", "link"), ("main", "far/away/same")] {
            std::os::unix::fs::symlink(sandbox.path(&[to]), sandbox.path(&[name])).unwrap();
        }
    }
    #[cfg(unix)]
    fn private(sandbox: &Sandbox, _: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(sandbox.path(&["whole/.git"]), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    use Act::{Add, Follow, Move};
    // (from which folder, and to where)
    let rows: Vec<(&str, Before, &str, Act, &str)> = vec![
        ("add beside", nothing, "main", Add("main"), "new"),
        ("add from another worktree", nothing, "whole", Add("main"), "new"),
        ("add the second", relative, "main", Add("main"), "new"),
        ("add one that follows a remote branch", far, "main", Add("origin/far"), "new"),
        ("add deeper", nothing, "main", Add("main"), "deep/er/some/new"),
        ("add in the main one", nothing, "main", Add("main"), "main/in"),
        ("add in a shared repository", shared, "main", Add("main"), "new"),
        ("add, no value", without_a_value, "main", Add("main"), "new"),
        ("move a whole one", nothing, "main", Move("whole"), "moved"),
        ("move a relative one", relative, "main", Move("other"), "moved"),
        ("move from the one that is moved", relative, "other", Move("other"), "moved"),
        ("move to another depth", relative, "main", Move("other"), "deep/er/moved"),
        ("move into the main one", relative, "main", Move("other"), "main/in"),
        ("move into a folder", relative, "main", Move("whole"), "deep"),
        ("move in a shared repository", shared, "main", Move("whole"), "moved"),
        ("move, no value", without_a_value, "main", Move("whole"), "moved"),
        ("follow a whole one", nothing, "main", Follow("whole"), "moved"),
        ("follow a relative one", relative_alone, "main", Follow("other"), "deep/er/moved"),
    ];
    #[cfg(unix)]
    let rows = rows.into_iter().chain([
        ("add through a link", linked as Before, "main", Add("main"), "link/new"),
        ("add behind a link and up", linked, "main", Add("main"), "link/../new"),
        ("add in a repository behind a link", linked, "link/same", Add("main"), "new"),
        ("add in a repository behind a link, behind it and up", linked, "link/same", Add("main"), "link/same/../new"),
        ("move through a link", linked, "main", Move("whole"), "link/moved"),
        ("move behind a link and up", linked, "main", Move("whole"), "link/../moved"),
        ("move in a repository behind a link", linked, "link/same", Move("whole"), "link/same/in"),
        ("move one whose file is private", private, "main", Move("whole"), "moved"),
    ]);
    for (what, before, from, act, to) in rows {
        let [(gits, main), (engines, ours)] = ["relative_on_git", "relative_on_us"].map(|name| {
            let (sandbox, main) = with_the_setting(name, |text| text);
            before(&sandbox, &main);
            (sandbox, main)
        });
        // (Git fails there only because its own process stands in the folder: with nobody in it, the engine moves it)
        #[cfg(windows)]
        if matches!(act, Move(one) if one == from) {
            refuse_while_a_program_is_in_it(&git, &gits, &engines, from, to);
            continue;
        }
        // (as text: a `..` behind a link stays as it is written)
        let at = |sandbox: &Sandbox, name: &str| format!("{}/{name}", slashed(&sandbox.root));
        if let Follow(one) = act {
            for sandbox in [&gits, &engines] {
                std::fs::rename(at(sandbox, one), at(sandbox, to)).unwrap();
            }
        }
        let (gits_from, gits_to) = (PathBuf::from(at(&gits, from)), at(&gits, to));
        match act {
            Add(start) => run(&gits_from, &["worktree", "add", "--quiet", "-b", "new", &gits_to, start]),
            Move(one) => run(&gits_from, &["worktree", "move", &at(&gits, one), &gits_to]),
            Follow(_) => run(&gits_from, &["worktree", "repair", &gits_to]),
        };
        let here = git.open(Path::new(&at(&engines, from))).unwrap();
        let to = PathBuf::from(at(&engines, to));
        match act {
            Add(start) => git.add_worktree(&here, &to, "new", Some(start), None, &Cancel::new()),
            Move(one) | Follow(one) => git.move_worktree(&here, &worktree(&git, &here, one), &to),
        }
        .unwrap_or_else(|error| panic!("{what}: {error:#}"));
        assert_eq!(written(&engines.root, &ours.join(".git")), written(&gits.root, &main.join(".git")), "{what}");
        all_are_read(&git, &ours, what);
    }
}

/// On Windows the folder that a program is in (its current folder) can not be moved, and Git is in it when it is asked from
/// there. Both refuse, with nothing changed: the engine, which is in no folder, while another program is in this one.
#[cfg(windows)]
fn refuse_while_a_program_is_in_it(git: &Git, gits: &Sandbox, engines: &Sandbox, one: &str, to: &str) {
    use std::io::{BufRead, Write};
    use std::process::Stdio;
    let looks = || [gits, engines].map(|sandbox| written(&sandbox.root, &sandbox.path(&["main/.git"])));
    let before = looks();
    let place = |sandbox: &Sandbox, name: &str| format!("{}/{name}", slashed(&sandbox.root));
    let (works, said) = asked(&gits.path(&[one]), &["worktree", "move", &place(gits, one), &place(gits, to)]);
    let gits_left = &looks()[0];
    println!("ROW from the one that is moved, Git: {said}\n  settings: {:?}", gits_left[0]);
    assert!(!works && said.contains("failed to move"), "{said}");
    assert_eq!(gits_left, &before[0]);

    let folder = engines.path(&[one]);
    let mut inside = command()
        .current_dir(&folder)
        .args(["cat-file", "--batch-check"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut asks, mut answers) =
        (inside.stdin.take().unwrap(), std::io::BufReader::new(inside.stdout.take().unwrap()));
    // (its answer says that it runs, and so is in there)
    asks.write_all(b"HEAD\n").unwrap();
    asks.flush().unwrap();
    let mut answer = String::new();
    answers.read_line(&mut answer).unwrap();
    assert!(answer.contains(" commit "), "{answer}");
    let here = git.open(&folder).unwrap();
    let to = engines.path(&[to]);
    let ended = git.move_worktree(&here, &worktree(git, &here, one), &to);
    let is_there = (folder.join("a").exists(), to.exists());
    let after = looks();
    drop(asks);
    inside.wait().unwrap();
    let error = format!("{:#}", ended.unwrap_err());
    println!("ROW from the one that is moved, the engine: {error}\n  settings: {:?}", after[1][0]);
    assert!(error.contains("failed to move") && error.contains(&*folder.to_string_lossy()), "{error}");
    assert_eq!(is_there, (true, false));
    assert_eq!(after, before);

    // when the program has gone, it is moved as Git moves it from another folder
    git.move_worktree(&here, &worktree(git, &here, one), &to).unwrap();
    run(&gits.path(&["main"]), &["worktree", "move", &place(gits, one), &place(gits, "moved")]);
    let [theirs, ours] = looks();
    assert_eq!(ours, theirs);
    all_are_read(git, &engines.path(&["main"]), "from the one that is moved");
}

/// The worktrees of a repository without a working folder: a new one beside it, one in it, and a move, each from another
/// worktree. (From the repository itself the app makes none.)
#[test]
fn a_bare_repository_gets_relative_worktrees_as_from_git() {
    let git = common::native([]);
    let [gits, engines] = ["relative_bare_git", "relative_bare_us"].map(|name| {
        let (sandbox, main) = with_the_setting(name, |text| text);
        run(&sandbox.root, &["clone", "--quiet", "--bare", &slashed(&main), "bare.git"]);
        run(&sandbox.path(&["bare.git"]), &["config", "worktree.useRelativePaths", "true"]);
        run(&sandbox.path(&["bare.git"]), &["worktree", "add", "--quiet", "-b", "first", "../first"]);
        sandbox
    });
    let looks = || [&engines, &gits].map(|sandbox| written(&sandbox.root, &sandbox.path(&["bare.git"])));
    let here = git.open(&engines.path(&["first"])).unwrap();
    for (branch, to) in [("in", "bare.git/in"), ("new", "new")] {
        run(&gits.path(&["first"]), &["worktree", "add", "--quiet", "-b", branch, &format!("../{to}"), "main"]);
        git.add_worktree(&here, &engines.path(&[to]), branch, Some("main"), None, &Cancel::new()).unwrap();
        let [ours, theirs] = looks();
        assert_eq!(ours, theirs, "{to}");
    }
    run(&gits.path(&["first"]), &["worktree", "move", "../new", "../deep/er/moved"]);
    git.move_worktree(&here, &worktree(&git, &here, "new"), &engines.path(&["deep/er/moved"])).unwrap();
    let [ours, theirs] = looks();
    assert_eq!(ours, theirs);
    all_are_read(&git, &engines.path(&["deep/er/moved"]), "bare");
}

/// The setting is the one of the worktree in which it is asked, as with Git.
#[test]
fn a_worktree_with_the_setting_for_itself_makes_relative_ones() {
    let git = common::native([]);
    let [gits, engines] = ["relative_own_git", "relative_own_us"].map(|name| {
        let (sandbox, main) = with_the_setting(name, |text| text);
        run(&main, &["config", "--remove-section", "worktree"]);
        run(&main, &["config", "extensions.worktreeConfig", "true"]);
        run(&sandbox.path(&["whole"]), &["config", "--worktree", "worktree.useRelativePaths", "true"]);
        sandbox
    });
    for (from, to, begins) in
        [("main", "one", "gitdir: /"), ("whole", "two", "gitdir: ../main/"), ("main", "three", "gitdir: /")]
    {
        run(&gits.path(&[from]), &["worktree", "add", "--quiet", "-b", to, &format!("../{to}"), "main"]);
        let here = git.open(&engines.path(&[from])).unwrap();
        git.add_worktree(&here, &engines.path(&[to]), to, Some("main"), None, &Cancel::new()).unwrap();
        let [ours, theirs] = [&engines, &gits].map(|sandbox| written(&sandbox.root, &sandbox.path(&["main/.git"])));
        assert_eq!(ours, theirs, "{to}");
        let text = std::fs::read_to_string(engines.path(&[to, ".git"])).unwrap();
        assert!(
            text.starts_with(begins) || cfg!(windows) && begins.ends_with('/') && text[9..].starts_with(":/"),
            "{text}"
        );
    }
    all_are_read(&git, &engines.path(&["main"]), "its own setting");
}

/// Before the first relative path Git writes `extensions.relativeWorktrees` and the version 1, with which other extensions
/// begin to count. What Git does not go on with is refused here with nothing written, and so is what the engine would
/// not open afterwards.
#[test]
fn a_repository_that_gets_version_1_is_one_that_can_be_opened_with_it() {
    let git = common::native([]);
    type Edit = Box<dyn Fn(String) -> String>;
    fn version(new: &'static str) -> Edit {
        Box::new(move |text| text.replace("repositoryformatversion = 0", new))
    }
    fn extension(line: &'static str) -> Edit {
        Box::new(move |text| format!("{text}[extensions]\n\t{line}\n"))
    }
    fn one(line: &'static str) -> Edit {
        Box::new(move |text| version("repositoryformatversion = 1")(extension(line)(text)))
    }
    // (whether it is done; Git ends in the same way where nothing else is said)
    let rows: [(&str, Edit, bool, &str); 24] = [
        ("version 0", Box::new(|text| text), true, ""),
        ("no version", version(""), true, ""),
        ("version 1", version("repositoryformatversion = 1"), true, ""),
        ("version 1 in another word", version("repositoryformatversion = 0x1"), true, ""),
        ("version 0 twice", version("repositoryformatversion = 0\n\trepositoryformatversion = 0"), false, ""),
        ("noop", extension("noop = 1"), true, ""),
        ("preciousObjects", extension("preciousObjects = true"), true, ""),
        ("worktreeConfig", extension("worktreeConfig = true"), true, ""),
        ("there already", one("relativeWorktrees = true"), true, ""),
        ("there without a value", one("relativeWorktrees"), true, ""),
        ("on in another word", one("relativeWorktrees = yes"), true, ""),
        ("off", one("relativeWorktrees = false"), true, ""),
        ("off twice", one("relativeWorktrees = false\n\trelativeWorktrees = false"), false, ""),
        ("no word", one("relativeWorktrees = perhaps"), false, ""),
        ("one that nobody knows", extension("someday = bar"), false, ""),
        ("one that nobody knows, without a value", extension("someday"), false, ""),
        ("one with a part in the middle", Box::new(|text| text + "[extensions \"a\"]\n\tb = 1\n"), false, ""),
        ("noop-v1", extension("noop-v1 = 1"), false, ""),
        ("objectFormat", extension("objectFormat = sha1"), false, ""),
        ("refStorage", extension("refStorage = files"), false, ""),
        ("relativeWorktrees in version 0", extension("relativeWorktrees = true"), false, ""),
        ("the same, off", extension("relativeWorktrees = false"), false, ""),
        ("partialClone", extension("partialClone = origin"), false, "Git goes on"),
        (
            "one that nobody knows, in another file",
            Box::new(|text| text + "[include]\n\tpath = more\n"),
            false,
            "Git goes on",
        ),
    ];
    for (what, edit, is_done, differs) in rows {
        for act in [Act::Add("main"), Act::Move("whole")] {
            let is_move = matches!(act, Act::Move(_));
            let what = format!("{what}, {}", if is_move { "move" } else { "add" });
            let [(gits, main), (engines, ours)] = ["relative_ext_git", "relative_ext_us"].map(|name| {
                let (sandbox, main) = with_the_setting(name, &edit);
                std::fs::write(main.join(".git/more"), "[extensions]\n\tsomeday = bar\n").unwrap();
                (sandbox, main)
            });
            let config = |repo: &Path| std::fs::read_to_string(repo.join(".git/config")).unwrap();
            let before = config(&ours);
            let (goes_on, said) = match is_move {
                true => asked(&main, &["worktree", "move", "../whole", "../moved"]),
                false => asked(&main, &["worktree", "add", "--quiet", "-b", "new", "../new", "main"]),
            };
            assert_eq!(goes_on, is_done || !differs.is_empty(), "{what}: {said}");
            // (where Git does not open it there is no list either, and the app says so when it opens it)
            let ended = git.open(&ours).and_then(|here| match is_move {
                true => {
                    let all = git.worktrees(&here)?;
                    let one = all.iter().find(|one| one.branch.as_deref() == Some("whole")).unwrap();
                    git.move_worktree(&here, one, &engines.path(&["moved"]))
                }
                false => git.add_worktree(&here, &engines.path(&["new"]), "new", Some("main"), None, &Cancel::new()),
            });
            println!(
                "ROW {what}: {}",
                ended.as_ref().map_or_else(|error| format!("{error:#}"), |()| "done".to_string())
            );
            assert_eq!(ended.is_ok(), is_done, "{what}: {ended:?}");
            if is_done {
                let looks = [(&engines, &ours), (&gits, &main)].map(|(of, repo)| written(&of.root, &repo.join(".git")));
                assert_eq!(looks[0], looks[1], "{what}");
                all_are_read(&git, &ours, &what);
                continue;
            }
            assert_eq!(config(&ours), before, "{what}: {ended:?}");
            assert!(!engines.path(&["new"]).exists() && engines.path(&["whole/.git"]).exists(), "{what}");
            assert!(!ours.join(".git/refs/heads/new").exists() && !ours.join(".git/config.lock").exists(), "{what}");
            let registered = std::fs::read_to_string(ours.join(".git/worktrees/whole/gitdir")).unwrap();
            assert_eq!(registered, slashed(&engines.path(&["whole"])) + "/.git\n", "{what}");
        }
    }
}

const STAYS: &str = "Left behind: the setting extensions.relativeWorktrees";

/// The extension is in the file before the first relative path is. It stays when a later step fails, as with Git, and
/// the error says so. Whatever stops the write, and wherever, Git and the engine read what is there.
#[test]
fn a_write_that_fails_or_is_stopped_leaves_what_git_and_the_engine_read() {
    let git = common::native([]);
    use Act::{Add, Move};
    // (the step, how often it is passed before, and whether the settings are in their place by then)
    let steps: [(&str, usize, bool, Act); 14] = [
        ("config:written", 0, false, Add("main")),
        ("add:links", 0, true, Add("main")),
        ("close:.git", 0, true, Add("main")),
        ("close:gitdir", 0, true, Add("main")),
        ("add:taken-over", 0, true, Add("main")),
        ("add:checkout", 0, true, Add("main")),
        ("add:index", 0, true, Add("main")),
        ("config:written", 0, false, Move("whole")),
        ("close:gitdir", 0, true, Move("whole")),
        ("close:.git", 0, true, Move("whole")),
        ("close:.git", 0, false, Move("other")),
        ("config:written", 0, false, Move("other")),
        ("close:gitdir", 0, true, Move("other")),
        ("close:.git", 1, true, Move("other")),
    ];
    for (step, passes, is_written, act) in steps {
        for (is_there, dies) in [(false, false), (false, true), (true, false)] {
            let (is_add, is_other) = (matches!(act, Add(_)), matches!(act, Move("other")));
            let is_last = !is_add && is_written && step == "close:.git";
            if is_there && step == "config:written" {
                continue;
            }
            let kind = if is_add {
                "add"
            } else if is_other {
                "move a relative one"
            } else {
                "move"
            };
            let what = format!("{kind}, {step} {passes}, the extension is there {is_there}, dies {dies}");
            let (sandbox, main) = with_the_setting("relative_fails", |text| text);
            // (a worktree with relative paths, and a repository that says nothing of them: another program can do that)
            run(&main, &["worktree", "add", "--quiet", "-b", "other", "../other"]);
            if !is_there {
                run(&main, &["config", "--remove-section", "extensions"]);
                run(&main, &["config", "core.repositoryformatversion", "0"]);
            }
            let here = git.open(&main).unwrap();
            let one = worktree(&git, &here, if is_other { "other" } else { "whole" });
            let before = written(&sandbox.root, &main.join(".git"));
            let hit = std::rc::Rc::new(std::cell::Cell::new(0));
            let seen = hit.clone();
            set_failpoint(Some(Box::new(move |name| {
                seen.set(seen.get() + usize::from(name == step));
                (name == step && seen.get() == passes + 1).then_some(dies)
            })));
            let to = sandbox.path(&[if is_add { "new" } else { "moved" }]);
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match act {
                Add(start) => git.add_worktree(&here, &to, "new", Some(start), None, &Cancel::new()),
                _ => git.move_worktree(&here, &one, &to),
            }));
            set_failpoint(None);
            assert!(hit.get() > passes, "{what}: no such step");
            assert_eq!(ended.is_err(), dies, "{what}: {ended:?}");
            let now = written(&sandbox.root, &main.join(".git"));
            let settings = std::fs::read_to_string(main.join(".git/config")).unwrap();
            let is_said = settings.contains("relativeWorktrees = true") && settings.contains("version = 1");
            assert_eq!(is_said, is_there || is_written, "{what}: {settings}");
            // (each file but the settings: nothing gets relative without the extension)
            let files = |lines: &[String]| -> Vec<String> {
                lines[1..].iter().flat_map(|line| line.split(" | ").map(String::from).collect::<Vec<_>>()).collect()
            };
            let is_new = |file: &String| file.contains("../") && !files(&before).contains(file);
            assert!(is_said || !files(&now).iter().any(is_new), "{what}: {now:?}");
            if let Ok(ended) = ended {
                let error = format!("{:#}", ended.unwrap_err());
                if is_last {
                    // it is moved and works: only the last file isn't as Git's, and that is said
                    assert!(error.contains("works there") && to.exists(), "{what}: {error}");
                } else {
                    assert_eq!(now[1..], before[1..], "{what}: {error}");
                }
                assert_eq!(error.contains(STAYS), is_written && !is_there && !is_last, "{what}: {error}");
            }
            assert_eq!(run(&main, &["fsck", "--connectivity-only"]), "", "{what}");
            all_are_read(&git, &main, &what);
            if !is_add && !dies && !is_last {
                git.move_worktree(&here, &worktree(&git, &here, &one.branch.unwrap()), &to).unwrap();
                let left = std::fs::read_to_string(to.join(".git")).unwrap();
                assert!(left.starts_with("gitdir: ../"), "{what}, the second try: {left}");
                all_are_read(&git, &main, &what);
            }
        }
    }
}

/// A failure on each side of the extension: Git leaves it in the file when it had written it, and no trace when it had not.
#[cfg(unix)]
#[test]
fn a_failure_leaves_the_settings_that_git_leaves() {
    use std::os::unix::fs::PermissionsExt;
    let git = common::native([]);
    let mode = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    for (what, is_move, to, stays) in [
        ("a hook says no to HEAD", false, "new", true),
        ("no folder can be made there", false, "shut/new", false),
        ("the folder can not be moved there", true, "shut/moved", false),
    ] {
        let [gits, engines] = ["relative_no_git", "relative_no_us"].map(|name| {
            let (sandbox, main) = with_the_setting(name, |text| text);
            if stays {
                let hook =
                    "#!/bin/sh\nread old new name\n[ \"$1\" = preparing ] && [ \"$name\" = HEAD ] && exit 1\nexit 0\n";
                common::write_hook(main.join(".git/hooks/reference-transaction"), hook).unwrap();
            }
            std::fs::create_dir(sandbox.path(&["shut"])).unwrap();
            mode(&sandbox.path(&["shut"]), 0o555);
            sandbox
        });
        if std::fs::write(gits.path(&["shut/probe"]), "").is_ok() {
            println!("ROW {what}: not run, this person may write everywhere");
            continue;
        }
        let main = gits.path(&["main"]);
        let (works, said) = match is_move {
            true => asked(&main, &["worktree", "move", "../whole", &format!("../{to}")]),
            false => asked(&main, &["worktree", "add", "-b", "new", &format!("../{to}"), "main"]),
        };
        assert!(!works, "{what}: {said}");
        let here = git.open(&engines.path(&["main"])).unwrap();
        let ended = match is_move {
            true => git.move_worktree(&here, &worktree(&git, &here, "whole"), &engines.path(&[to])),
            false => git.add_worktree(&here, &engines.path(&[to]), "new", Some("main"), None, &Cancel::new()),
        };
        let error = format!("{:#}", ended.unwrap_err());
        println!("ROW {what}: {error}");
        for sandbox in [&gits, &engines] {
            mode(&sandbox.path(&["shut"]), 0o755);
        }
        let [ours, theirs] =
            [&engines, &gits].map(|sandbox| std::fs::read_to_string(sandbox.path(&["main/.git/config"])).unwrap());
        assert_eq!(ours, theirs, "{what}");
        assert_eq!(
            (ours.contains("relativeWorktrees = true"), error.contains(STAYS)),
            (stays, stays),
            "{what}: {error}"
        );
        all_are_read(&git, &engines.path(&["main"]), what);
    }
}

/// The new place could not be registered and the folder not be moved back: both paths are whole, and lead to each other
/// after the same move is asked for again.
#[test]
fn a_folder_that_can_not_be_moved_back_works_with_whole_paths() {
    let git = common::native([]);
    for step in ["close:gitdir", "config:written"] {
        let (sandbox, main) = with_the_setting("relative_back", |text| text);
        let here = git.open(&main).unwrap();
        let before = written(&sandbox.root, &main.join(".git"));
        let one = worktree(&git, &here, "whole");
        set_failpoint(Some(Box::new(move |name| [step, "worktree-move:back"].contains(&name).then_some(false))));
        let ended = git.move_worktree(&here, &one, &sandbox.path(&["moved"]));
        set_failpoint(None);
        let error = format!("{:#}", ended.unwrap_err());
        assert!(error.contains("again finishes it") && error.contains(STAYS) == (step == "close:gitdir"), "{error}");
        let now = written(&sandbox.root, &main.join(".git"));
        assert_eq!(now[0] == before[0], step == "config:written", "{step}");
        assert_eq!(run(&sandbox.path(&["moved"]), &["status", "--porcelain"]), "", "{step}");
        git.move_worktree(&here, &worktree(&git, &here, "whole"), &sandbox.path(&["moved"])).unwrap();
        let registered = std::fs::read_to_string(main.join(".git/worktrees/whole/gitdir")).unwrap();
        assert_eq!(registered, "../../../../moved/.git\n", "{step}");
        all_are_read(&git, &main, step);
    }
}

/// Another program has the settings open: nothing is begun.
#[test]
fn with_the_settings_locked_nothing_is_written() {
    let git = common::native([]);
    let (sandbox, main) = with_the_setting("relative_locked", |text| text);
    let here = git.open(&main).unwrap();
    let before = written(&sandbox.root, &main.join(".git"));
    let lock = main.join(".git/config.lock");
    std::fs::write(&lock, "").unwrap();
    let moved = git.move_worktree(&here, &worktree(&git, &here, "whole"), &sandbox.path(&["moved"]));
    let added = git.add_worktree(&here, &sandbox.path(&["new"]), "new", Some("main"), None, &Cancel::new());
    for error in [moved.unwrap_err(), added.unwrap_err()] {
        assert!(format!("{error:#}").contains("config.lock"), "{error:#}");
    }
    assert!(lock.exists());
    assert_eq!(written(&sandbox.root, &main.join(".git")), before);
    assert!(!sandbox.path(&["new"]).exists() && !sandbox.path(&["moved"]).exists());
}

/// A word that says neither stops both, as with Git.
#[test]
fn a_setting_that_can_not_be_read_stops_a_new_worktree_and_a_move() {
    let git = common::native([]);
    let (sandbox, main) = with_the_setting("relative_unreadable", |text| text);
    run(&main, &["config", "worktree.useRelativePaths", "perhaps"]);
    let here = git.open(&main).unwrap();
    let before = written(&sandbox.root, &main.join(".git"));
    assert!(!asked(&main, &["worktree", "move", "../whole", "../moved"]).0);
    let moved = git.move_worktree(&here, &worktree(&git, &here, "whole"), &sandbox.path(&["moved"]));
    let added = git.add_worktree(&here, &sandbox.path(&["new"]), "new", Some("main"), None, &Cancel::new());
    for error in [moved.unwrap_err(), added.unwrap_err()] {
        assert!(format!("{error:#}").contains("bad boolean config value 'perhaps'"), "{error:#}");
    }
    assert_eq!(written(&sandbox.root, &main.join(".git")), before);
}

/// A folder whose name is no text is refused before the extension is written. (Git writes its bytes.)
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_no_text_is_refused_with_nothing_written() {
    use std::os::unix::ffi::OsStrExt;
    let git = common::native([]);
    let (sandbox, main) = with_the_setting("relative_bytes", |text| text);
    let here = git.open(&main).unwrap();
    let before = written(&sandbox.root, &main.join(".git"));
    let to = sandbox.root.join(std::ffi::OsStr::from_bytes(b"n\xff"));
    let moved = git.move_worktree(&here, &worktree(&git, &here, "whole"), &to);
    let added = git.add_worktree(&here, &to, "new", Some("main"), None, &Cancel::new());
    for error in [moved.unwrap_err(), added.unwrap_err()] {
        assert!(format!("{error:#}").contains("UTF-8"), "{error:#}");
    }
    assert_eq!(written(&sandbox.root, &main.join(".git")), before);
    assert!(!to.exists());
}

/// Runs `one` for each row in each place that no way leads to from the folder for temporary files: the other drives of
/// this machine, and its shares. (One that is not there is said and passed over.) Not on Windows a way leads everywhere,
/// and the place is another folder. A row that fails keeps no other from being seen: what failed is told at the end.
fn in_each_place(name: &str, rows: &[&str], one: impl Fn(&str, &str)) {
    let beside = Sandbox::new(&format!("relative_{name}"));
    let here = slashed(&std::env::temp_dir()).to_uppercase();
    let roots = match cfg!(windows) {
        true => ["C:/", "D:/", "//localhost/C$/", "//localhost/D$/"].map(String::from).to_vec(),
        false => vec![format!("{}/", slashed(&beside.root))],
    };
    let (mut seen, mut failed) = (0, Vec::new());
    for root in roots.iter().filter(|root| !here.starts_with(root.as_str())) {
        // (the folder is this test's own)
        let place = format!("{root}sgd-relative-{name}-{}", std::process::id());
        if let Err(error) = std::fs::create_dir(&place).and_then(|()| std::fs::remove_dir(&place)) {
            println!("PLACE {root}: not run, {error}");
            continue;
        }
        for row in rows {
            seen += 1;
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| one(row, &place)));
            set_failpoint(None);
            let _ = std::fs::remove_dir_all(&place);
            if let Err(why) = ended {
                let text = why.downcast_ref::<String>().cloned();
                let text = text.or_else(|| why.downcast_ref::<&str>().map(|text| text.to_string()));
                failed.push(format!("{root}, {row}: {}", text.unwrap_or_default()));
            }
        }
    }
    println!("ROWS {seen}, FAILED {}", failed.len());
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

/// The folder of a worktree, moved by a person. (From one drive to another that is a copy.)
fn carried(from: &str, to: &str) {
    if std::fs::rename(from, to).is_ok() {
        return;
    }
    std::fs::create_dir(to).unwrap();
    for file in [".git", "a"] {
        std::fs::copy(format!("{from}/{file}"), format!("{to}/{file}")).unwrap();
    }
    std::fs::remove_dir_all(from).unwrap();
}

/// There is no way from one drive to another, nor to a share. The paths are whole there, and the extension is in the
/// settings all the same: whichever way a worktree gets there or comes from there, both files and the settings are Git's.
#[test]
fn a_worktree_on_another_drive_or_a_share_has_the_files_of_git() {
    use Act::{Add, Follow, Move};
    let git = common::native([]);
    let rows = [
        "add",
        "add the second",
        "add to a clone",
        "move there",
        "move within it",
        "move back",
        "follow there",
        "follow within it",
        "follow back",
    ];
    in_each_place("files", &rows, |row, place| {
        let [gits, ours] = ["relative_away_git", "relative_away_us"].map(|name| {
            let (sandbox, mut main) = with_the_setting(name, |text| text);
            std::fs::create_dir(place).unwrap();
            let root = slashed(&sandbox.root);
            let [there, away] = ["new", "away"].map(|name| format!("{place}/{name}"));
            let [back, whole] = ["new", "whole"].map(|name| format!("{root}/{name}"));
            // (by whole paths, as before the setting: nothing says yet that there are relative ones)
            let made_there = || {
                let whole_paths = ["-c", "worktree.useRelativePaths=false", "worktree", "add", "--quiet"];
                run(&main, &[&whole_paths[..], &["-b", "away", &away]].concat());
                // (`git worktree repair` looks after all worktrees, ours after the one that it is asked for)
                run(&main, &["worktree", "remove", "../whole"]);
            };
            let (act, from, to) = match row {
                "add" => (Add("main"), "", &there),
                "add the second" => {
                    run(&main, &["worktree", "add", "--quiet", "-b", "first", &format!("{place}/first")]);
                    (Add("main"), "", &there)
                }
                "add to a clone" => {
                    run(&main, &["clone", "--quiet", ".", "../cloned"]);
                    main = sandbox.path(&["cloned"]);
                    run(&main, &["worktree", "add", "--quiet", "-b", "first", "../first"]);
                    run(&main, &["config", "worktree.useRelativePaths", "true"]);
                    (Add("origin/main"), "", &there)
                }
                "move there" => (Move("whole"), &*whole, &there),
                "move within it" | "move back" => {
                    made_there();
                    (Move("away"), &*away, if row == "move back" { &back } else { &there })
                }
                "follow there" => {
                    carried(&whole, &there);
                    (Follow("whole"), "", &there)
                }
                "follow within it" | "follow back" => {
                    made_there();
                    let to = if row == "follow back" { &back } else { &there };
                    carried(&away, to);
                    (Follow("away"), "", to)
                }
                _ => unreachable!("{row}"),
            };
            let before = written(&sandbox.root, &main.join(".git"));
            let (works, said) = if name.ends_with("git") {
                match act {
                    Add(start) => asked(&main, &["worktree", "add", "-b", "new", to, start]),
                    Move(_) => asked(&main, &["worktree", "move", from, to]),
                    Follow(_) => asked(&main, &["worktree", "repair", to]),
                }
            } else {
                let here = git.open(&main).unwrap();
                let ended = match act {
                    Add(start) => {
                        git.add_worktree(&here, Path::new(to), "new", Some(start), None, &Cancel::new()).map(drop)
                    }
                    Move(one) | Follow(one) => git.move_worktree(&here, &worktree(&git, &here, one), Path::new(to)),
                };
                (ended.is_ok(), ended.err().map(|error| format!("{error:#}")).unwrap_or_default())
            };
            let after = written(&sandbox.root, &main.join(".git"));
            println!(
                "ROW {place}, {row}, {name}: works {works}, {said:?}\n  settings: {:?}\n  files: {:?}",
                after[0],
                &after[1..]
            );
            if !works && after != before {
                println!("  REFUSED, and this has changed. The settings before: {:?}", before[0]);
            }
            all_are_read(&git, &main, row);
            std::fs::remove_dir_all(place).unwrap();
            // (where a way leads there, it goes through the folder of this side)
            let own = sandbox.root.file_name().unwrap().to_string_lossy().into_owned();
            (works, after.into_iter().map(|line| line.replace(&own, "SIDE")).collect::<Vec<_>>())
        });
        assert_eq!(ours, gits);
    });
}

/// What a stop leaves on the way to another drive or a share: the extension is in the settings before the first file there
/// names the repository, and every path is whole. Git and the engine read it at each step, and it can be asked for again.
#[test]
fn a_stop_on_the_way_to_another_drive_leaves_what_git_and_the_engine_read() {
    let git = common::native([]);
    let rows = [
        "add, config:written",
        "add, add:links",
        "add, close:.git",
        "add, close:gitdir",
        "add, add:checkout",
        "move, config:written",
        "move, close:gitdir",
    ];
    in_each_place("stops", &rows, |row, place| {
        let (act, step) = row.split_once(", ").unwrap();
        for dies in [false, true] {
            let (sandbox, main) = with_the_setting("relative_away_stops", |text| text);
            std::fs::create_dir(place).unwrap();
            let away = format!("{place}/away");
            let whole_paths = ["-c", "worktree.useRelativePaths=false", "worktree", "add", "--quiet"];
            run(&main, &[&whole_paths[..], &["-b", "away", &away]].concat());
            let here = git.open(&main).unwrap();
            let one = worktree(&git, &here, "away");
            let before = written(&sandbox.root, &main.join(".git"));
            let to = PathBuf::from(format!("{place}/new"));
            let asked_for = || match act {
                "add" => git.add_worktree(&here, &to, "new", Some("main"), None, &Cancel::new()).map(drop),
                _ => git.move_worktree(&here, &one, &to),
            };
            let hit = std::rc::Rc::new(std::cell::Cell::new(false));
            let (seen, wanted) = (hit.clone(), step.to_string());
            set_failpoint(Some(Box::new(move |name| (name == wanted && !seen.replace(true)).then_some(dies))));
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(asked_for));
            set_failpoint(None);
            assert!(hit.get(), "no such step");
            assert_eq!(ended.is_err(), dies, "{ended:?}");
            let now = written(&sandbox.root, &main.join(".git"));
            let is_said = now[0].contains("relativeWorktrees = true") && now[0].contains("version = 1");
            assert_eq!(is_said, step != "config:written", "{now:?}");
            assert!(!cfg!(windows) || !now.iter().any(|line| line.contains("../")), "{now:?}");
            all_are_read(&git, &main, row);
            if let Ok(ended) = ended {
                let error = format!("{:#}", ended.unwrap_err());
                println!("ROW {place}, {row}: {error}");
                assert_eq!(error.contains(STAYS), is_said, "{error}");
                assert_eq!(now[1..], before[1..], "{error}");
                asked_for().unwrap();
                all_are_read(&git, &main, row);
            }
            std::fs::remove_dir_all(place).unwrap();
        }
    });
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
