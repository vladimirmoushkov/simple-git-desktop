//! A partial clone (`git clone --filter=…`) lacks files, or folders, of its history. Git downloads what an action needs; the engine
//! doesn't yet. Each action that ends for that reason says so in one sentence with what helps, and has changed nothing. In a
//! clone that is whole a missing object is damage, and is not called anything else.

mod common;

use common::{Sandbox, command, run};
use sgd_core::{Cancel, CherryPickOptions, DiffKind, DiffRequest, Git, RepositoryLocation};
use std::path::{Path, PathBuf};

const FILTERS: [&str; 2] = ["blob:none", "tree:0"];

/// All of a folder but the two files that Git writes before it looks whether a merge or a pull goes on.
fn files(folder: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let (mut found, mut open) = (Vec::new(), vec![folder.to_path_buf()]);
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let (path, is_folder) = (entry.path(), entry.file_type().unwrap().is_dir());
            if is_folder {
                open.push(path.clone());
            }
            if path.ends_with(".git/ORIG_HEAD") || path.ends_with(".git/FETCH_HEAD") {
                continue;
            }
            let bytes = (!is_folder).then(|| std::fs::read(&path).unwrap());
            found.push((path, bytes));
        }
    }
    found.sort();
    found
}

/// `main` with three commits that change two files, `topic` beside the last one, and a stash that was made here (`stashed`).
fn server(sandbox: &Sandbox) -> PathBuf {
    let server = sandbox.init("server");
    for (key, value) in [("uploadpack.allowFilter", "true"), ("uploadpack.allowAnySHA1InWant", "true")] {
        run(&server, &["config", key, value]);
    }
    let edit = |word: &str| {
        for path in ["top.txt", "deep/a.txt"] {
            sandbox.write(&server, path, &format!("{word}\n"));
        }
    };
    let mut stash = String::new();
    for word in ["one", "two", "three"] {
        edit(word);
        sandbox.commit(&server, word);
        if word == "two" {
            edit("in a stash");
            stash = run(&server, &["stash", "create", "from elsewhere"]);
            run(&server, &["reset", "--quiet", "--hard"]);
        }
    }
    run(&server, &["branch", "stashed", stash.trim()]);
    run(&server, &["branch", "old", "HEAD~1"]);
    run(&server, &["switch", "--quiet", "-c", "topic"]);
    sandbox.write(&server, "topic.txt", "topic\n");
    sandbox.write(&server, "deep/a.txt", "topic\n");
    sandbox.commit(&server, "topic");
    run(&server, &["switch", "--quiet", "-c", "back", "main"]);
    edit("one");
    sandbox.commit(&server, "back");
    run(&server, &["switch", "--quiet", "main"]);
    server
}

fn address(server: &Path) -> String {
    let path = server.to_string_lossy().replace('\\', "/");
    format!("file://{}{path}", if path.starts_with('/') { "" } else { "/" })
}

fn clone(sandbox: &Sandbox, server: &Path, name: &str, options: &[&str]) -> PathBuf {
    let to = sandbox.path(&[name]);
    let from = address(server);
    run(&sandbox.root, &[&["clone", "--quiet"], options, &[from.as_str(), to.to_str().unwrap()]].concat());
    for branch in ["old", "stashed"] {
        run(&to, &["branch", "--quiet", "--no-track", branch, &format!("origin/{branch}")]);
    }
    to
}

fn id(repo: &Path, name: &str) -> String {
    run(repo, &["rev-parse", name]).trim().to_string()
}

fn request(repo: &Path, commit: &str) -> DiffRequest {
    DiffRequest {
        directory: repo.to_path_buf(),
        path: "top.txt".into(),
        old_path: None,
        kind: DiffKind::Commit,
        commit: Some(id(repo, commit)),
        parent: Some(id(repo, &format!("{commit}~1"))),
        ignore_whitespace: false,
        full_context: false,
    }
}

type Prepare = fn(&Path);
type Act = fn(&Git, &RepositoryLocation, &Path) -> anyhow::Result<()>;

fn nothing(_: &Path) {}

fn with_the_stash(repo: &Path) {
    run(repo, &["stash", "store", "-m", "from elsewhere", "stashed"]);
}

struct Action {
    name: &'static str,
    /// The filters that keep back what it needs.
    refused_in: &'static [&'static str],
    /// It says that nothing was changed. (A read has no need to, and a pull has fetched by then.)
    says_unchanged: bool,
    /// What Git does before it.
    prepare: Prepare,
    act: Act,
}

const fn action(
    name: &'static str,
    refused_in: &'static [&'static str],
    says_unchanged: bool,
    prepare: Prepare,
    act: Act,
) -> Action {
    Action { name, refused_in, says_unchanged, prepare, act }
}

const ACTIONS: &[Action] = &[
    action("switch", &FILTERS, true, nothing, |git, here, _| git.switch(here, "old", None, &Cancel::new())),
    action("switch to a remote's branch", &FILTERS, true, nothing, |git, here, _| {
        git.switch(here, "topic", None, &Cancel::new())
    }),
    action("look ahead of a switch", &FILTERS, true, nothing, |git, here, _| {
        git.check_switch_before_stash(here, "old", None, &Cancel::new()).map(drop)
    }),
    action(
        "merge",
        &FILTERS,
        true,
        |repo| drop(run(repo, &["branch", "--quiet", "--no-track", "side", "origin/topic"])),
        |git, here, repo| git.merge_branch(here, "main", &id(repo, "HEAD"), "side", None, &Cancel::new()),
    ),
    action("cherry-pick", &FILTERS, true, nothing, |git, here, repo| {
        git.cherry_pick(here, &[id(repo, "origin/topic")], &CherryPickOptions::default(), None, &Cancel::new())
            .map(drop)
    }),
    action(
        "pull",
        &FILTERS,
        false,
        |repo| drop(run(repo, &["config", "branch.main.merge", "refs/heads/back"])),
        |git, here, _| git.pull(here, None),
    ),
    action("undo", &["tree:0"], true, nothing, |git, here, repo| {
        git.undo_commit(here, "main", &id(repo, "HEAD")).map(drop)
    }),
    action("squash", &[], true, nothing, |git, here, repo| {
        let commits = ["HEAD", "HEAD~1"].map(|name| id(repo, name));
        git.squash_commits(here, "main", &commits[0], &commits, "both", None)
    }),
    action("apply a stash", &FILTERS, true, with_the_stash, |git, here, _| {
        let stash = git.stashes(here)?.remove(0);
        git.apply_stash(here, &stash, false, &Cancel::new()).map(drop)
    }),
    action("add a worktree", &FILTERS, true, nothing, |git, here, repo| {
        let beside = repo.with_file_name(format!("{} beside", repo.file_name().unwrap().to_string_lossy()));
        git.add_worktree(here, &beside, "new", Some("old"), None, &Cancel::new())
    }),
    action("the files of a commit", &["tree:0"], false, nothing, |git, here, repo| {
        git.commit_files(here, &id(repo, "HEAD"), None).map(drop)
    }),
    action("the diff of a commit", &FILTERS, false, nothing, |git, here, repo| {
        git.patch(here, &request(repo, "HEAD")).map(drop)
    }),
    action("export the diff of a commit", &FILTERS, false, nothing, |git, here, repo| {
        git.export_patch(here, &request(repo, "HEAD"), &mut Vec::new(), None)
    }),
    action("compare", &["tree:0"], false, nothing, |git, here, repo| {
        git.list_changed_files(here, &id(repo, "HEAD~2"), &id(repo, "HEAD"), &Cancel::new()).map(drop)
    }),
    action("the files of a stash", &[], false, with_the_stash, |git, here, _| {
        git.stash_changes(here, &git.stashes(here)?.remove(0)).map(drop)
    }),
];

#[test]
fn what_needs_an_object_that_is_not_here_says_that_the_clone_is_partial() {
    let sandbox = Sandbox::new("partial_clone");
    let server = server(&sandbox);
    let git = common::native([]);
    let mut wrong = Vec::new();
    for filter in FILTERS {
        for (number, Action { name, refused_in, says_unchanged, prepare, act }) in ACTIONS.iter().enumerate() {
            let tag = filter.replace(':', "");
            let repo = clone(&sandbox, &server, &format!("{tag} {number}"), &[&format!("--filter={filter}")]);
            let here = git.open(&repo).unwrap();
            prepare(&repo);
            let before = files(&repo);
            let result = act(&git, &here, &repo);
            let what = format!("{filter}, {name}");
            let Err(error) = result else {
                if refused_in.contains(&filter) {
                    wrong.push(format!("{what}: done"));
                }
                continue;
            };
            let said = format!("{error:#}");
            let helps = "a partial clone, and a file or folder that this needs was not downloaded yet";
            let command = "`git fetch --refetch --no-filter origin` downloads everything";
            if !refused_in.contains(&filter) || !said.contains(helps) || !said.contains(command) {
                wrong.push(format!("{what}: {said}"));
            }
            if said.to_lowercase().contains("nothing was changed") != *says_unchanged {
                wrong.push(format!("{what}: whether something was changed: {said}"));
            }
            let now = files(&repo);
            if now != before {
                let changed: Vec<_> = now.iter().filter(|one| !before.contains(one)).map(|one| &one.0).collect();
                wrong.push(format!(
                    "{what}: something was changed: {changed:?} ({} before, {} now)",
                    before.len(),
                    now.len()
                ));
            }
            // what it says does help
            let args = ["fetch", "--quiet", "--refetch", "--no-filter", "origin"];
            assert!(command_of(&repo, &args), "{what}: {args:?}");
            if let Err(error) = act(&git, &git.open(&repo).unwrap(), &repo) {
                wrong.push(format!("{what}, after the download: {error:#}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// With `--sparse` too, the files outside the checkout were never downloaded. Whole folders (`git sparse-checkout set deep`) need
/// none of them for work inside. A commit or a stash beside a file that is left out of its folder does: Git takes the name of that
/// file from the server's folder, and here it says what is missing.
#[test]
fn work_in_a_sparse_checkout_needs_the_files_that_are_left_out_of_its_folders() {
    let sandbox = Sandbox::new("partial_sparse");
    let server = server(&sandbox);
    let git = common::native([]);
    let sparse = |name: &str, set: &[&str], file: &str| {
        let repo = clone(&sandbox, &server, name, &["--filter=blob:none", "--no-checkout"]);
        run(&repo, &[&["sparse-checkout", "set"], set].concat());
        run(&repo, &["switch", "--quiet", "topic"]);
        std::fs::write(repo.join(file), "changed\n").unwrap();
        run(&repo, &["add", file]);
        assert!(!repo.join("deep").exists() && run(&repo, &["status", "--porcelain"]) == format!("M  {file}\n"));
        repo
    };
    let commit: Act = |git, here, _| git.commit(here, "ours", None, None, &Cancel::new());
    let stash: Act = |git, here, _| git.stash(here, None, true, &Cancel::new()).map(drop);
    for (name, act) in [("commit", commit), ("stash", stash)] {
        let repo = sparse(&format!("whole folders, {name}"), &["--cone"], "top.txt");
        act(&git, &git.open(&repo).unwrap(), &repo).unwrap();
        assert_eq!(run(&repo, &["status", "--porcelain"]), "", "{name}");

        let repo = sparse(&format!("one file, {name}"), &["--no-cone", "/topic.txt"], "topic.txt");
        assert!(!repo.join("top.txt").exists());
        let before = files(&repo);
        let said = act(&git, &git.open(&repo).unwrap(), &repo).unwrap_err().to_string();
        assert!(said.contains("is a partial clone") && said.contains("Nothing was changed"), "{name}: {said}");
        assert!(files(&repo) == before, "{name}: nothing was changed");
        assert!(command_of(&repo, &["fetch", "--quiet", "--refetch", "--no-filter", "origin"]));
        act(&git, &git.open(&repo).unwrap(), &repo).unwrap();
        assert_eq!(run(&repo, &["status", "--porcelain"]), "", "{name}");
    }
}

/// The first of two is picked. The second is not, and nobody says that nothing was changed.
#[test]
fn a_pick_of_several_commits_stops_at_the_one_that_is_not_all_here() {
    let sandbox = Sandbox::new("partial_picks");
    let server = server(&sandbox);
    sandbox.write(&server, "new.txt", "new\n");
    sandbox.commit(&server, "new");
    let git = common::native([]);
    let repo = clone(&sandbox, &server, "clone", &["--filter=blob:none"]);
    run(&repo, &["switch", "--quiet", "-c", "work", "HEAD~1"]);
    let here = git.open(&repo).unwrap();
    let commits = [id(&repo, "main"), id(&repo, "origin/topic")];
    let picked = git.cherry_pick(&here, &commits, &CherryPickOptions::default(), None, &Cancel::new()).unwrap();
    let said = &picked.message;
    assert!(said.contains("is a partial clone") && said.contains("--no-filter origin`"), "{said}");
    assert!(said.contains("The commits before it are picked"), "{said}");
    assert!(!said.to_lowercase().contains("nothing was changed"), "{said}");
    assert_eq!(run(&repo, &["log", "--format=%s", "-2"]), "new\nthree\n");
    assert_eq!(run(&repo, &["status", "--porcelain"]), "");
    assert!(command_of(&repo, &["fetch", "--quiet", "--refetch", "--no-filter", "origin"]));
    let ended = git.continue_cherry_pick(&here, None, &Cancel::new()).unwrap();
    assert!(ended.stop.is_none(), "{}", ended.message);
    assert_eq!(run(&repo, &["show", "HEAD:deep/a.txt"]), "topic\n");
}

fn command_of(repo: &Path, args: &[&str]) -> bool {
    command().current_dir(repo).args(args).output().unwrap().status.success()
}

/// Each of the three settings is enough, as for Git.
#[test]
fn a_partial_clone_is_known_by_each_of_its_settings() {
    let sandbox = Sandbox::new("partial_settings");
    let server = server(&sandbox);
    let git = common::native([]);
    let repo = clone(&sandbox, &server, "clone", &["--filter=blob:none"]);
    for key in ["remote.origin.promisor", "remote.origin.partialclonefilter"] {
        run(&repo, &["config", "unset", key]);
    }
    let said = |settings: &[(&str, &str)]| {
        for (key, value) in settings {
            run(&repo, &["config", "set", key, value]);
        }
        let error = git.switch(&git.open(&repo).unwrap(), "old", None, &Cancel::new()).unwrap_err().to_string();
        for (key, _) in settings {
            run(&repo, &["config", "unset", key]);
        }
        error.contains("is a partial clone")
    };
    assert!(!said(&[]));
    assert!(!said(&[("remote.origin.promisor", "false")]));
    assert!(said(&[("remote.origin.promisor", "true")]));
    assert!(said(&[("remote.origin.partialclonefilter", "blob:none")]));
    // (as an old Git wrote it, in a repository of version 0)
    assert!(said(&[("core.repositoryformatversion", "0"), ("extensions.partialClone", "origin")]));
}

/// Nobody would download it again: it is damage, and is told as before.
#[test]
fn an_object_that_is_lost_in_a_whole_clone_is_not_called_a_partial_clone() {
    let sandbox = Sandbox::new("partial_damaged");
    let server = server(&sandbox);
    let git = common::native([]);
    for (at, lost, act) in
        [("file", "old:top.txt", "switch"), ("folder", "old:", "undo"), ("worktree", "old:top.txt", "add a worktree")]
    {
        let repo = clone(&sandbox, &server, at, &[]);
        let (packs, apart) = (repo.join(".git/objects/pack"), sandbox.path(&[&format!("{at} packs")]));
        std::fs::rename(&packs, &apart).unwrap();
        for entry in std::fs::read_dir(&apart).unwrap().flatten() {
            if entry.path().extension().is_some_and(|ending| ending == "pack") {
                let pack = std::fs::File::open(entry.path()).unwrap();
                let done = command().current_dir(&repo).args(["unpack-objects", "-q"]).stdin(pack).output().unwrap();
                assert!(done.status.success(), "{done:?}");
            }
        }
        let name = id(&repo, lost);
        let file = repo.join(".git/objects").join(&name[..2]).join(&name[2..]);
        let kept = file.with_extension("lost");
        std::fs::rename(&file, &kept).unwrap();
        assert!(!file.exists() && !command_of(&repo, &["cat-file", "-e", &name]), "{at}: the object is gone");
        let before = files(&repo);
        let error = (ACTIONS.iter().find(|one| one.name == act).unwrap().act)(&git, &git.open(&repo).unwrap(), &repo)
            .unwrap_err();
        let said = format!("{error:#}");
        println!("{at}: {said}");
        assert!(!said.contains("partial clone") && !said.contains("--refetch"), "{at}: {said}");
        assert!(said.contains("not in the repository") || said.contains("object not found"), "{at}: {said}");
        assert!(files(&repo) == before, "{at}: nothing was changed");
    }
}
