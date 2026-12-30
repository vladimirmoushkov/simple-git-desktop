//! Every write of the engine, each with a repository in which it works: for the tests that call them all.

use std::path::{Path, PathBuf};

use sgd_core::*;

use crate::common::{self, run};
use crate::formats::{self, Fixture, Kind};

/// One repository with what the calls need, and its checkouts as `Git::open` would give them.
pub struct Scene {
    pub fixture: Fixture,
    pub repo: RepositoryLocation,
    pub side: RepositoryLocation,
    pub stopped: RepositoryLocation,
}

/// Git's answer from the objects as they are recorded, whatever is read in their place.
pub fn recorded(checkout: &Path, args: &[&str]) -> String {
    let variables = [("GIT_NO_REPLACE_OBJECTS", "1"), ("GIT_GRAFT_FILE", "no-grafts")];
    common::run_with(&variables, checkout, args)
}

pub fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn location(checkout: &Path) -> RepositoryLocation {
    common::native([]).open(checkout).unwrap()
}

/// Before the first repository is made: submodules are cloned from folders.
fn prepare() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        common::prepare();
        let config = PathBuf::from(std::env::var_os("HOME").expect("the test home")).join(".gitconfig");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str("[protocol \"file\"]\n\tallow = always\n");
        std::fs::write(&config, text).unwrap();
    });
}

impl Scene {
    pub fn new(kind: Kind, name: &str) -> Scene {
        prepare();
        let fixture = formats::make(kind, name);
        // the remote, as far as `origin/main` knows it
        let origin = fixture.sandbox.path(&["origin.git"]);
        formats::init(kind, &origin, &["--bare"]);
        run(&fixture.repo, &["push", "--quiet", &slashed(&origin), "origin/main:refs/heads/main"]);
        // a branch that can be deleted
        run(&fixture.repo, &["branch", "gone", "main"]);
        let (repo, side, stopped) = (location(&fixture.repo), location(&fixture.side), location(&fixture.stopped));
        Scene { fixture, repo, side, stopped }
    }

    /// The scene that is in `folder` already, made by another process.
    #[allow(dead_code)]
    pub fn there(kind: Kind, folder: &Path) -> Scene {
        prepare();
        let at = |name: &str| folder.join(name);
        let fixture = Fixture {
            kind,
            sandbox: common::Sandbox { root: folder.to_path_buf() },
            repo: at("repo"),
            side: at("side"),
            stopped: at("stopped"),
            detached: at("detached"),
        };
        let repo = location(&fixture.repo);
        // (a checkout that was moved or removed is not there any more)
        let checkout = |folder: &Path| if folder.exists() { location(folder) } else { repo.clone() };
        let (side, stopped) = (checkout(&fixture.side), checkout(&fixture.stopped));
        Scene { fixture, repo, side, stopped }
    }

    pub fn id(&self, revision: &str) -> String {
        recorded(&self.fixture.repo, &["rev-parse", "--verify", revision]).trim().to_string()
    }

    pub fn worktree(&self, path: &Path) -> Worktree {
        Worktree {
            path: path.to_path_buf(),
            head: Some(self.id("refs/heads/side")),
            branch: Some("side".to_string()),
            is_main: false,
            is_bare: false,
            is_detached: false,
            is_locked: false,
            lock_reason: None,
            is_prunable: false,
            prune_reason: None,
            removal_pending: false,
        }
    }

    pub fn stash(&self, index: usize) -> StashEntry {
        let name = format!("stash@{{{index}}}");
        let parents = recorded(&self.fixture.repo, &["rev-parse", &format!("{name}^@")]);
        StashEntry {
            index,
            id: self.id(&name),
            subject: "On main: the second stash".to_string(),
            message: "the second stash".to_string(),
            branch: Some("main".to_string()),
            is_work_in_progress: false,
            created: 1_600_100_000,
            parents: parents.lines().map(String::from).collect(),
        }
    }

    /// The submodule `library` in `repo`, one commit behind its remote; `repo` has nothing else changed.
    pub fn with_submodule(&self) {
        let commit = |folder: &Path, step: u64, message: &str| {
            formats::git_at(step, folder, &["add", "--all"]);
            formats::git_at(step, folder, &["commit", "--quiet", "-m", message]);
        };
        let library = self.fixture.sandbox.path(&["library"]);
        formats::init(self.fixture.kind, &library, &[]);
        self.fixture.sandbox.write(&library, "library.txt", "one\n");
        commit(&library, 10, "one");
        let repo = &self.fixture.repo;
        run(repo, &["reset", "--quiet", "--hard"]);
        std::fs::remove_file(repo.join("new file ü.txt")).unwrap();
        run(repo, &["submodule", "add", "--quiet", &slashed(&library), "library"]);
        commit(repo, 11, "a submodule");
        self.fixture.sandbox.write(&library, "library.txt", "two\n");
        commit(&library, 12, "two");
    }

    pub fn library(&self) -> Vec<String> {
        vec!["library".to_string()]
    }
}

pub fn change(path: &str, index_code: char, worktree_code: char) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code,
        worktree_code,
        is_untracked: false,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

pub fn request(place: &RepositoryLocation, kind: DiffKind, path: &str) -> DiffRequest {
    DiffRequest {
        directory: place.worktree_path.clone().unwrap(),
        path: path.to_string(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

pub type Call = fn(&Git, &Scene) -> anyhow::Result<()>;

pub struct Row {
    pub name: &'static str,
    /// What the call needs besides [`Scene::new`], made by Git.
    pub before: fn(&Scene),
    pub call: Call,
}

pub fn row(name: &'static str, call: Call) -> Row {
    Row { name, before: |_| {}, call }
}

pub fn after(before: fn(&Scene), name: &'static str, call: Call) -> Row {
    Row { name, before, call }
}

pub fn done<T>(result: anyhow::Result<T>) -> anyhow::Result<()> {
    result.map(|_| ())
}

/// For a write that ends well and says what is left open: here that is not done.
pub fn all_done(result: anyhow::Result<Vec<String>>) -> anyhow::Result<()> {
    let notes = result?;
    anyhow::ensure!(notes.is_empty(), "{}", notes.join("\n"));
    Ok(())
}

/// A file that holds its Git LFS pointer, whose content is in the store.
pub fn pointer_here(scene: &Scene) {
    const OID: &str = "2c8b08da5ce60398e1f19af0e5dccc744df274b826abe585eaba68c525434806"; // of "one\n"
    let (sandbox, repo) = (&scene.fixture.sandbox, &scene.fixture.repo);
    sandbox.write(repo, ".gitattributes", "large.bin filter=lfs -text\n");
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{OID}\nsize 4\n");
    sandbox.write(repo, "large.bin", &pointer);
    run(repo, &["add", ".gitattributes", "large.bin"]);
    formats::git_at(13, repo, &["commit", "--quiet", "-m", "a large file"]);
    let folder = scene.repo.common_directory.join("lfs/objects/2c/8b");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(OID), "one\n").unwrap();
}

pub fn resolved(scene: &Scene) {
    scene.fixture.sandbox.write(&scene.fixture.stopped, "shared.txt", "resolved\n");
    run(&scene.fixture.stopped, &["add", "shared.txt"]);
}

/// A merge in `side` that stopped on a conflict.
pub fn merging(scene: &Scene) {
    let output = formats::git_output(&scene.fixture.side, 9, None, &["merge", "--quiet", "main"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
}

/// A merge of ours in `side` that died before `MERGE_HEAD` was there. Where the engine merges nothing, the start of a note.
pub fn interrupted(scene: &Scene) {
    let (git, side) = (common::native(dated()), &scene.fixture.side);
    sgd_core::native_write::set_failpoint(Some(Box::new(|step| (step == "merge:index-saved").then_some(true))));
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.merge_branch(&git.open(side).unwrap(), "side", &scene.id("side"), "main", None, &Cancel::new())
    }));
    sgd_core::native_write::set_failpoint(None);
    let folder = run(side, &["rev-parse", "--absolute-git-dir"]);
    let note = Path::new(folder.trim()).join("sgd-merging");
    if !note.exists() {
        std::fs::write(note, "sgd-merging 1\n").unwrap();
    }
}

/// A switch of ours in `side` that stopped after it wrote the files.
pub fn switched_halfway(scene: &Scene) {
    let (git, side) = (common::native(dated()), &scene.side);
    sgd_core::native_write::set_failpoint(Some(Box::new(|step| (step == "worktree:index").then_some(false))));
    let _ = git.switch(side, "feature/größe", None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
}

pub fn locked_side(scene: &Scene) {
    run(&scene.fixture.repo, &["worktree", "lock", &slashed(&scene.fixture.side)]);
}

/// The worktree `half`, whose making by an engine was killed at its end.
pub fn half_made(scene: &Scene) {
    let (repo, folder) = (&scene.fixture.repo, slashed(&scene.fixture.sandbox.path(&["half"])));
    run(repo, &["worktree", "add", "--quiet", "-b", "half", &folder, "main"]);
    let mut maker = common::command().arg("--version").stdout(std::process::Stdio::null()).spawn().unwrap();
    maker.wait().unwrap();
    let host = native_write::lock_owner::host_name().unwrap();
    // (with a start time, as the app writes it: the system may have given the number to another process by now)
    let owner =
        format!("sgd-owner 1\nhost {host}\npid {}\nstart 1\nnonce {}\n", maker.id(), "0123456789abcdef".repeat(2));
    let admin = scene.repo.common_directory.join("worktrees").join("half");
    std::fs::write(admin.join("sgd-making"), format!("{owner}folder {folder}\nbranch refs/heads/half\n")).unwrap();
    std::fs::write(admin.join("locked"), "initializing\n").unwrap();
    std::fs::remove_file(admin.join("index")).unwrap();
}

pub fn moved_submodule(scene: &Scene) {
    scene.with_submodule();
    run(&scene.fixture.repo.join("library"), &["pull", "--quiet"]);
}

pub fn left_submodule(scene: &Scene) {
    scene.with_submodule();
    run(&scene.fixture.repo, &["submodule", "deinit", "--quiet", "--force", "library"]);
}

pub fn other_address(scene: &Scene) {
    scene.with_submodule();
    let file = scene.fixture.repo.join(".gitmodules");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("/library\n", "/./library\n")).unwrap();
}

pub fn rewrite(scene: &Scene) -> RemoteRewrite {
    RemoteRewrite {
        branch: "main".to_string(),
        local_commit: scene.id("main"),
        remote: "origin".to_string(),
        remote_ref: "refs/heads/main".to_string(),
        expected_remote_commit: scene.id("refs/remotes/origin/main"),
        push_url: slashed(&scene.fixture.sandbox.path(&["origin.git"])),
    }
}

/// The real address of the remote in the configuration (the fixture has a relative one).
pub fn absolute_remote(scene: &Scene) {
    let address = slashed(&scene.fixture.sandbox.path(&["origin.git"]));
    run(&scene.fixture.repo, &["remote", "set-url", "origin", &address]);
}

/// The remote's branch is one commit away: a rewrite is for a small difference.
pub fn one_behind(scene: &Scene) {
    absolute_remote(scene);
    run(&scene.fixture.repo, &["push", "--quiet", "origin", "+main~1:refs/heads/main"]);
}

pub fn clean(scene: &Scene) {
    absolute_remote(scene);
    run(&scene.fixture.repo, &["reset", "--quiet", "--hard"]);
    std::fs::remove_file(scene.fixture.repo.join("new file ü.txt")).unwrap();
}

/// Git's untracked cache is on. (With its file monitor on, the Git that looks at the scene would start one that stays: both are
/// on in `native_turn_off_speed_ups`.)
pub fn gits_speed_up(scene: &Scene) {
    run(&scene.fixture.repo, &["config", "core.untrackedCache", "true"]);
}

pub fn writes() -> Vec<Row> {
    vec![
        row("stage", |git, on| git.stage(&on.repo, &[change("src/code.txt", '.', 'M')])),
        row("stage_cancellable", |git, on| {
            git.stage_cancellable(&on.repo, &[change("src/code.txt", '.', 'M')], &Cancel::new())
        }),
        row("stage_agreed", |git, on| {
            git.stage_agreed(&on.repo, &[change("src/code.txt", '.', 'M')], None, &Cancel::new())
        }),
        row("stage_with_progress", |git, on| {
            git.stage_with_progress(&on.repo, &[change("src/code.txt", '.', 'M')], None, None, &Cancel::new())
        }),
        row("unstage", |git, on| git.unstage(&on.repo, &[change("notes.txt", 'M', '.')])),
        row("unstage_cancellable", |git, on| {
            git.unstage_cancellable(&on.repo, &[change("notes.txt", 'M', '.')], &Cancel::new())
        }),
        row("apply_lines", |git, on| {
            let pick =
                LinePick { removed: Vec::new(), added: vec![PickedLine { number: 21, text: "not staged".into() }] };
            git.apply_lines(&on.repo, &request(&on.repo, DiffKind::Worktree, "src/code.txt"), &pick)
        }),
        row("take_conflict_side", |git, on| {
            git.take_conflict_side(&on.stopped, "shared.txt", ConflictSide::Ours, &Cancel::new())
        }),
        row("take_conflict_side_noticing", |git, on| {
            done(git.take_conflict_side_noticing(&on.stopped, "shared.txt", ConflictSide::Ours, &Cancel::new()))
        }),
        row("take_conflict_side_with_progress", |git, on| {
            let side = ConflictSide::Ours;
            done(git.take_conflict_side_with_progress(&on.stopped, "shared.txt", side, None, &Cancel::new()))
        }),
        after(pointer_here, "download_large_files", |git, on| {
            let done = git.download_large_files(&on.repo, None, &Cancel::new())?;
            assert_eq!(done.written, ["large.bin"]);
            Ok(())
        }),
        row("commit", |git, on| git.commit(&on.repo, "a commit", None, None, &Cancel::new())),
        row("commit_as_seen", |git, on| {
            git.commit_as_seen(&on.repo, "a commit", None, &seen_status(on), None, &Cancel::new()).map(|_| ())
        }),
        row("switch", |git, on| git.switch(&on.side, "feature/größe", None, &Cancel::new())),
        row("switch_noticing", |git, on| done(git.switch_noticing(&on.side, "feature/größe", None, &Cancel::new()))),
        row("bring_large_files_for_switch", |git, on| {
            done(git.bring_large_files_for_switch(&on.side, "feature/größe", None, &Cancel::new()))
        }),
        row("check_switch_before_stash", |git, on| {
            done(git.check_switch_before_stash(&on.side, "feature/größe", None, &Cancel::new()))
        }),
        row("create_branch", |git, on| git.create_branch(&on.repo, "new")),
        row("delete_branch", |git, on| git.delete_branch(&on.repo, "gone")),
        row("merge_branch", |git, on| {
            git.merge_branch(&on.side, "side", &on.id("side"), "feature/größe", None, &Cancel::new())
        }),
        row("merge_branch_noticing", |git, on| {
            done(git.merge_branch_noticing(&on.side, "side", &on.id("side"), "feature/größe", None, &Cancel::new()))
        }),
        row("undo_commit", |git, on| done(git.undo_commit(&on.side, "side", &on.id("side")))),
        row("undo_commit_with_placement", |git, on| {
            done(git.undo_commit_with_placement(&on.side, "side", &on.id("side")))
        }),
        row("undo_commit_agreed", |git, on| done(git.undo_commit_agreed(&on.side, "side", &on.id("side"), None))),
        row("squash_commits", |git, on| {
            let commits = [on.id("side"), on.id("side~1")];
            git.squash_commits(&on.side, "side", &on.id("side"), &commits, "one commit", None)
        }),
        row("squash_commits_with", |git, on| {
            let commits = [on.id("side"), on.id("side~1")];
            git.squash_commits_with(
                &on.side,
                "side",
                &on.id("side"),
                &commits,
                "one commit",
                None,
                None,
                &Cancel::new(),
            )
        }),
        row("cherry_pick", |git, on| {
            let commits = [on.id("feature/größe")];
            let picked = git.cherry_pick(&on.side, &commits, &CherryPickOptions::default(), None, &Cancel::new())?;
            anyhow::ensure!(picked.stop != Some(CherryPickStop::Empty), "the previous cherry-pick is now empty");
            Ok(())
        }),
        after(resolved, "continue_cherry_pick", |git, on| {
            done(git.continue_cherry_pick(&on.stopped, None, &Cancel::new()))
        }),
        after(resolved, "continue_cherry_pick_as_seen", |git, on| {
            let seen = seen_pick(on);
            done(git.continue_cherry_pick_as_seen(&on.stopped, &seen, None, &Cancel::new()))
        }),
        row("skip_cherry_pick", |git, on| done(git.skip_cherry_pick(&on.stopped, None, &Cancel::new()))),
        row("skip_cherry_pick_as_seen", |git, on| {
            let seen = seen_pick(on);
            done(git.skip_cherry_pick_as_seen(&on.stopped, &seen, None, &Cancel::new()))
        }),
        row("abort_cherry_pick_as_seen", |git, on| {
            let seen = seen_pick(on);
            done(git.abort_cherry_pick_as_seen(&on.stopped, &seen, None, &Cancel::new()))
        }),
        row("abort_cherry_pick", |git, on| git.abort_cherry_pick(&on.stopped, None, &Cancel::new())),
        row("abort_cherry_pick_noticing", |git, on| {
            done(git.abort_cherry_pick_noticing(&on.stopped, None, &Cancel::new()))
        }),
        after(merging, "abort_merge", |git, on| done(git.abort_merge(&on.side, &[], None, &Cancel::new()))),
        after(merging, "abort_merge_as_seen", |git, on| {
            let seen = git.merge_to_abort(&on.side)?;
            done(git.abort_merge_as_seen(&on.side, &seen, None, &Cancel::new()))
        }),
        after(interrupted, "finish_interrupted_merge", |git, on| {
            let seen = git.interrupted_merge(&on.side)?.expect("no note");
            git.finish_interrupted_merge(&on.side, &seen)
        }),
        after(interrupted, "forget_interrupted_merge", |git, on| {
            let seen = git.interrupted_merge(&on.side)?.expect("no note");
            git.forget_interrupted_merge(&on.side, &seen)
        }),
        after(switched_halfway, "leave_stopped_switch", |git, on| {
            done(git.leave_stopped_switch(&on.side, &Cancel::new()))
        }),
        row("stash", |git, on| done(git.stash(&on.repo, Some("a stash"), true, &Cancel::new()))),
        row("stash_with_progress", |git, on| {
            done(git.stash_with_progress(&on.repo, Some("a stash"), true, None, &Cancel::new()))
        }),
        row("apply_stash", |git, on| done(git.apply_stash(&on.side, &on.stash(0), false, &Cancel::new()))),
        row("apply_stash_with_progress", |git, on| {
            done(git.apply_stash_with_progress(&on.side, &on.stash(0), false, None, &Cancel::new()))
        }),
        row("drop_stash", |git, on| git.drop_stash(&on.repo, &on.stash(1), &Cancel::new())),
        row("discard", |git, on| done(discarded(git, on))),
        row("undo_discard", |git, on| {
            let done = discarded(git, on)?;
            all_done(git.undo_discard(&on.repo, &done, None, &Cancel::new()))
        }),
        row("add_worktree", |git, on| {
            let path = on.fixture.sandbox.path(&["added"]);
            git.add_worktree(&on.repo, &path, "added", Some("main"), None, &Cancel::new())
        }),
        row("move_worktree", |git, on| {
            git.move_worktree(&on.repo, &on.worktree(&on.fixture.side), &on.fixture.sandbox.path(&["moved"]))
        }),
        row("lock_worktree", |git, on| git.lock_worktree(&on.repo, &on.worktree(&on.fixture.side), Some("away"))),
        after(locked_side, "unlock_worktree", |git, on| git.unlock_worktree(&on.repo, &on.worktree(&on.fixture.side))),
        row("remove_worktree", |git, on| git.remove_worktree(&on.repo, &on.worktree(&on.fixture.side))),
        after(half_made, "remove_half_made_worktree", |git, on| {
            // (what an earlier one left is in the list too)
            for half in git.half_made_worktrees(&on.repo)? {
                let lost = git.lost_with_half_made_worktree(&on.repo, &half.id)?;
                git.remove_half_made_worktree(&on.repo, &half.id, &lost, false)?;
            }
            Ok(())
        }),
        row("remove_worktree_with", |git, on| git.remove_worktree_with(&on.repo, &on.worktree(&on.fixture.side), 1)),
        row("remove_worktree_with_cancel", |git, on| {
            git.remove_worktree_with_cancel(&on.repo, &on.worktree(&on.fixture.side), 1, &Cancel::new())
        }),
        after(absolute_remote, "fetch", |git, on| git.fetch(&on.repo, &Cancel::new(), None)),
        after(absolute_remote, "fetch_with_progress", |git, on| {
            git.fetch_with_progress(&on.repo, None, &Cancel::new(), None)
        }),
        after(absolute_remote, "fetch_noticing", |git, on| {
            done(git.fetch_noticing(&on.repo, None, &Cancel::new(), None))
        }),
        after(clean, "pull", |git, on| git.pull(&on.repo, None)),
        after(clean, "pull_with_progress", |git, on| git.pull_with_progress(&on.repo, None, &Cancel::new(), None)),
        after(clean, "pull_noticing", |git, on| done(git.pull_noticing(&on.repo, None, &Cancel::new(), None))),
        after(absolute_remote, "push", |git, on| git.push(&on.repo, "main", None, None)),
        after(absolute_remote, "push_with_progress", |git, on| {
            git.push_with_progress(&on.repo, "main", None, None, &Cancel::new(), None)
        }),
        after(absolute_remote, "push_noticing", |git, on| {
            all_done(git.push_noticing(&on.repo, "main", None, None, &Cancel::new(), None))
        }),
        after(absolute_remote, "push_to_noticing", |git, on| {
            let under_its_own_name = PushTarget::Named { remote: "origin", follow: true };
            all_done(git.push_to_noticing(&on.repo, "main", under_its_own_name, None, &Cancel::new(), None))
        }),
        after(one_behind, "rewrite_remote", |git, on| {
            git.rewrite_remote(&on.repo, &rewrite(on), None, &Cancel::new(), None)
        }),
        after(one_behind, "rewrite_remote_noticing", |git, on| {
            all_done(git.rewrite_remote_noticing(&on.repo, &rewrite(on), None, &Cancel::new(), None))
        }),
        row("save_remote", |git, on| {
            let remote = Remote {
                name: "second".to_string(),
                url: "https://example.com/second.git".to_string(),
                account: String::new(),
            };
            git.save_remote(&on.repo, &remote, true)
        }),
        row("set_repository_sign_in", |git, on| {
            keeps_nothing(git);
            has_https_remote(git, on)?;
            git.set_repository_sign_in(&on.repo, "second", true)
        }),
        row("forget_repository_sign_in", |git, on| {
            keeps_nothing(git);
            has_https_remote(git, on)?;
            git.forget_repository_sign_in(&on.repo, "second")
        }),
        after(left_submodule, "initialize_submodules", |git, on| {
            done(git.initialize_submodules(&on.repo, &on.library(), None, &Cancel::new()))
        }),
        after(moved_submodule, "check_out_recorded_submodules", |git, on| {
            done(git.check_out_recorded_submodules(&on.repo, &on.library(), None, &Cancel::new()))
        }),
        after(Scene::with_submodule, "check_out_latest_submodule", |git, on| {
            done(git.check_out_latest_submodule(&on.repo, "library", None, &Cancel::new()))
        }),
        after(other_address, "sync_submodule_url", |git, on| git.sync_submodule_url(&on.repo, "library")),
        after(Scene::with_submodule, "add_submodule", |git, on| {
            let address = slashed(&on.fixture.sandbox.path(&["library"]));
            done(git.add_submodule(&on.repo, &address, "second", None, None, &Cancel::new()))
        }),
        after(Scene::with_submodule, "remove_submodule", |git, on| {
            done(git.remove_submodule(&on.repo, "library", &Default::default()))
        }),
        row("apply_speed_up", |git, on| done(git.apply_speed_up(&on.repo, &Cancel::new()))),
        row("remove_speed_up", |git, on| git.remove_speed_up(&on.repo, &Cancel::new())),
        after(gits_speed_up, "turn_off_git_speed_ups", |git, on| git.turn_off_git_speed_ups(&on.repo, &Cancel::new())),
    ]
}

pub fn dated() -> Vec<(String, String)> {
    ["GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE"].map(|name| (name.to_string(), "1600200000 +0000".to_string())).to_vec()
}

/// The changed file of the Unstaged list, discarded with a copy.
fn discarded(git: &Git, on: &Scene) -> anyhow::Result<sgd_core::Discarded> {
    let files = [change("src/code.txt", '.', 'M')];
    let seen = git.discard_preview(&on.repo, &files, sgd_core::DiscardList::Unstaged)?;
    let keep = sgd_core::Keep::AsStash("Discarded: src/code.txt".to_string());
    git.discard(&on.repo, &seen, &keep, None, &Cancel::new())
}

/// The status a person looked at: Git's, which reads the repositories that the engine refuses, too.
fn seen_status(on: &Scene) -> RepositoryStatus {
    common::oracle::workspace_status(&on.fixture.repo).expect("the status")
}

/// The cherry-pick in progress as the app shows it: in a repository that the engine does not read, too.
pub fn seen_pick(on: &Scene) -> CherryPickState {
    let shown = common::native([]).read_cherry_pick_for_show(&on.stopped);
    shown.expect("the state files").expect("a stopped pick")
}

fn https_remote() -> Remote {
    let url = "https://example.com/second.git".to_string();
    Remote { name: "second".to_string(), url, account: String::new() }
}

/// The remote that a sign-in is for. (Asked again after a stop, it can be there already.)
fn has_https_remote(git: &Git, on: &Scene) -> anyhow::Result<()> {
    let settings = std::fs::read_to_string(on.repo.common_directory.join("config"))?;
    match settings.contains("[remote \"second\"]") {
        true => Ok(()),
        false => git.save_remote(&on.repo, &https_remote(), true),
    }
}

/// A store in the place of the system's: no row may reach that one.
#[derive(Debug)]
struct NoStore;

impl sgd_core::CredentialStore for NoStore {
    fn find(&self, _service: &str) -> Result<Option<sgd_core::StoredCredential>, String> {
        Ok(None)
    }

    fn names(&self, _prefix: &str) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    fn read(&self, _service: &str, _username: &str) -> Result<Option<sgd_core::StoredCredential>, String> {
        Ok(None)
    }
}

fn keeps_nothing(git: &Git) {
    git.set_credential_store(std::sync::Arc::new(NoStore));
}
