//! No write of the engine reaches a repository with SHA-256 object names, one with its references in a reftable, or one with
//! objects that Git reads in the place of others, unless `write_guard` lists it as proven.
//!
//! 1. Every public method of `Git` is in one of the lists below, so a new one has to be put into one.
//! 2. Every write is called in a repository of each kind, with arguments that work in the same SHA-1 repository, and is
//!    refused by name with nothing changed, or is proven ([`PROVEN_WITH_SHA256`]) and works.
//! 3. Every read is called in both and changes nothing, so a write among the reads is found.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::run;
use formats::{Fixture, Kind};
use sgd_core::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Makes a new repository, which is always SHA-1; a clone of a SHA-256 one is refused (`native_other_formats`).
const NEW_REPOSITORY: &[&str] =
    &["initialize", "clone_repository", "clone_repository_noticing", "clone_repository_with_progress"];

/// Has no repository: the program, sign-ins, settings of the `Git` value.
const NO_REPOSITORY: &[&str] = &[
    "find",
    "with_executable",
    "with_environment",
    "native",
    "is_native",
    "executable",
    "cli_attempts",
    "cli_attempts_total",
    "set_read_options",
    "read_options",
    "version",
    "last_route",
    "native_handles_opened",
    "processes_started",
    "locations",
    "comparison_children",
    "credential_manager_version",
    "list_github_accounts",
    "sign_in_to_github",
    "forget_github_account",
    "set_network_timeouts",
    "set_server_work_limit",
    "set_credential_store",
    "set_session_credential",
    "clear_session_credentials",
    "approve_windows_sign_in",
    "forget_windows_sign_in",
    "approved_windows_sign_ins",
    "set_approved_windows_sign_ins",
    "forget_trusted_certificate",
    "set_trusted_certificate_fingerprints",
    "set_ssh_passphrase",
    "trust_certificate",
    "rejected_sign_ins",
    "forget_rejection",
    "save_sign_in",
    "forget_saved_sign_in",
    "trust_certificate_fingerprint",
    "can_save_sign_ins",
    "save_session_sign_in",
    "saved_github_accounts",
    "trust_host_key",
    "read_version",
    "validate_executable",
    "set_speed_up",
    "is_missing_upstream",
    "stash_diff_request",
    "answer_ssh_question_with",
    "set_signing_passphrase",
    "set_signing_question",
    "set_ssh_question_helper",
    "signing_passphrases",
];

/// Starts a Git program, which the built-in engine has none of.
const ONLY_WITH_GIT: &[&str] = &["run_git", "stop_file_monitor"];

/// One repository with what the calls need, and its checkouts as `Git::open` would give them.
struct Scene {
    fixture: Fixture,
    repo: RepositoryLocation,
    side: RepositoryLocation,
    stopped: RepositoryLocation,
}

/// Git's answer from the objects as they are recorded, whatever is read in their place.
fn recorded(checkout: &Path, args: &[&str]) -> String {
    let variables = [("GIT_NO_REPLACE_OBJECTS", "1"), ("GIT_GRAFT_FILE", "no-grafts")];
    common::run_with(&variables, checkout, args)
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn location(checkout: &Path) -> RepositoryLocation {
    common::native([]).open(checkout).unwrap()
}

impl Scene {
    fn new(kind: Kind, name: &str) -> Scene {
        // before the first repository is made: submodules are cloned from folders
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            common::prepare();
            let config = PathBuf::from(std::env::var_os("HOME").expect("the test home")).join(".gitconfig");
            let mut text = std::fs::read_to_string(&config).unwrap();
            text.push_str("[protocol \"file\"]\n\tallow = always\n");
            std::fs::write(&config, text).unwrap();
        });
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

    fn id(&self, revision: &str) -> String {
        recorded(&self.fixture.repo, &["rev-parse", "--verify", revision]).trim().to_string()
    }

    fn worktree(&self, path: &Path) -> Worktree {
        Worktree {
            path: path.to_path_buf(),
            head: Some(run(path, &["rev-parse", "HEAD"]).trim().to_string()),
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

    fn stash(&self, index: usize) -> StashEntry {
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
    fn with_submodule(&self) {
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

    fn library(&self) -> Vec<String> {
        vec!["library".to_string()]
    }
}

fn change(path: &str, index_code: char, worktree_code: char) -> Change {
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

fn request(place: &RepositoryLocation, kind: DiffKind, path: &str) -> DiffRequest {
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

type Call = fn(&Git, &Scene) -> anyhow::Result<()>;

struct Row {
    name: &'static str,
    /// What the call needs besides [`Scene::new`], made by Git.
    before: fn(&Scene),
    call: Call,
}

fn row(name: &'static str, call: Call) -> Row {
    Row { name, before: |_| {}, call }
}

fn after(before: fn(&Scene), name: &'static str, call: Call) -> Row {
    Row { name, before, call }
}

fn done<T>(result: anyhow::Result<T>) -> anyhow::Result<()> {
    result.map(|_| ())
}

fn resolved(scene: &Scene) {
    scene.fixture.sandbox.write(&scene.fixture.stopped, "shared.txt", "resolved\n");
    run(&scene.fixture.stopped, &["add", "shared.txt"]);
}

/// A merge in `side` that stopped on a conflict.
fn merging(scene: &Scene) {
    let output = formats::git_output(&scene.fixture.side, 9, None, &["merge", "--quiet", "main"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
}

/// A merge of ours in `side` that died before `MERGE_HEAD` was there. Where the engine merges nothing, the start of a note.
fn interrupted(scene: &Scene) {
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
fn switched_halfway(scene: &Scene) {
    let (git, side) = (common::native(dated()), &scene.side);
    sgd_core::native_write::set_failpoint(Some(Box::new(|step| (step == "worktree:index").then_some(false))));
    let _ = git.switch(side, "feature/größe", None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
}

fn locked_side(scene: &Scene) {
    run(&scene.fixture.repo, &["worktree", "lock", &slashed(&scene.fixture.side)]);
}

fn moved_submodule(scene: &Scene) {
    scene.with_submodule();
    run(&scene.fixture.repo.join("library"), &["pull", "--quiet"]);
}

fn left_submodule(scene: &Scene) {
    scene.with_submodule();
    run(&scene.fixture.repo, &["submodule", "deinit", "--quiet", "--force", "library"]);
}

fn other_address(scene: &Scene) {
    scene.with_submodule();
    let file = scene.fixture.repo.join(".gitmodules");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("/library\n", "/./library\n")).unwrap();
}

fn rewrite(scene: &Scene) -> RemoteRewrite {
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
fn absolute_remote(scene: &Scene) {
    let address = slashed(&scene.fixture.sandbox.path(&["origin.git"]));
    run(&scene.fixture.repo, &["remote", "set-url", "origin", &address]);
}

/// The remote's branch is one commit away: a rewrite is for a small difference.
fn one_behind(scene: &Scene) {
    absolute_remote(scene);
    run(&scene.fixture.repo, &["push", "--quiet", "origin", "+main~1:refs/heads/main"]);
}

fn clean(scene: &Scene) {
    absolute_remote(scene);
    run(&scene.fixture.repo, &["reset", "--quiet", "--hard"]);
    std::fs::remove_file(scene.fixture.repo.join("new file ü.txt")).unwrap();
}

fn writes() -> Vec<Row> {
    vec![
        row("stage", |git, on| git.stage(&on.repo, &[change("src/code.txt", '.', 'M')])),
        row("stage_cancellable", |git, on| {
            git.stage_cancellable(&on.repo, &[change("src/code.txt", '.', 'M')], &Cancel::new())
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
        row("commit", |git, on| git.commit(&on.repo, "a commit", None, None, &Cancel::new())),
        row("commit_as_seen", |git, on| {
            git.commit_as_seen(&on.repo, "a commit", None, &gits().status(&on.repo)?, None, &Cancel::new())
        }),
        row("switch", |git, on| git.switch(&on.side, "feature/größe", None, &Cancel::new())),
        row("switch_noticing", |git, on| done(git.switch_noticing(&on.side, "feature/größe", None, &Cancel::new()))),
        row("bring_large_files_for_switch", |git, on| {
            done(git.bring_large_files_for_switch(&on.side, "feature/größe", None, &Cancel::new()))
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
            done(git.cherry_pick(&on.side, &commits, &CherryPickOptions::default(), None, &Cancel::new()))
        }),
        after(resolved, "continue_cherry_pick", |git, on| {
            done(git.continue_cherry_pick(&on.stopped, None, &Cancel::new()))
        }),
        after(resolved, "continue_cherry_pick_as_seen", |git, on| {
            let seen = gits().read_cherry_pick_state(&on.stopped)?.expect("a stopped pick");
            done(git.continue_cherry_pick_as_seen(&on.stopped, &seen, None, &Cancel::new()))
        }),
        row("skip_cherry_pick", |git, on| done(git.skip_cherry_pick(&on.stopped, None, &Cancel::new()))),
        row("skip_cherry_pick_as_seen", |git, on| {
            let seen = gits().read_cherry_pick_state(&on.stopped)?.expect("a stopped pick");
            done(git.skip_cherry_pick_as_seen(&on.stopped, &seen, None, &Cancel::new()))
        }),
        row("abort_cherry_pick_as_seen", |git, on| {
            let seen = gits().read_cherry_pick_state(&on.stopped)?.expect("a stopped pick");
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
        row("apply_stash", |git, on| done(git.apply_stash(&on.side, &on.stash(0), false, &Cancel::new()))),
        row("apply_stash_with_progress", |git, on| {
            done(git.apply_stash_with_progress(&on.side, &on.stash(0), false, None, &Cancel::new()))
        }),
        row("drop_stash", |git, on| git.drop_stash(&on.repo, &on.stash(1), &Cancel::new())),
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
        row("remove_worktree_with", |git, on| git.remove_worktree_with(&on.repo, &on.worktree(&on.fixture.side), 1)),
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
        after(one_behind, "rewrite_remote", |git, on| {
            git.rewrite_remote(&on.repo, &rewrite(on), None, &Cancel::new(), None)
        }),
        row("save_remote", |git, on| {
            let remote = Remote {
                name: "second".to_string(),
                url: "https://example.com/second.git".to_string(),
                account: String::new(),
            };
            git.save_remote(&on.repo, &remote, true)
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
        after(Scene::with_submodule, "remove_submodule", |git, on| done(git.remove_submodule(&on.repo, "library", 0))),
        row("apply_speed_up", |git, on| done(git.apply_speed_up(&on.repo, &Cancel::new()))),
        row("remove_speed_up", |git, on| git.remove_speed_up(&on.repo, &Cancel::new())),
        row("turn_off_git_speed_ups", |git, on| git.turn_off_git_speed_ups(&on.repo, &Cancel::new())),
    ]
}

/// These work with SHA-256 names; that they do as Git does is shown in `native_sha256_writes`.
const PROVEN_WITH_SHA256: &[&str] = &[
    "fetch",
    "fetch_with_progress",
    "fetch_noticing",
    "pull",
    "pull_with_progress",
    "pull_noticing",
    "push",
    "push_with_progress",
    "rewrite_remote",
    "squash_commits",
    "squash_commits_with",
    "stage",
    "stage_cancellable",
    "unstage",
    "unstage_cancellable",
    "apply_lines",
    "commit",
    "commit_as_seen",
    "undo_commit",
    "undo_commit_agreed",
    "undo_commit_with_placement",
    "switch",
    "switch_noticing",
    "bring_large_files_for_switch",
    "create_branch",
    "delete_branch",
    "stash",
    "apply_stash",
    "apply_stash_with_progress",
    "drop_stash",
    "take_conflict_side",
    "take_conflict_side_noticing",
    "abort_merge",
    "abort_merge_as_seen",
    "merge_branch",
    "merge_branch_noticing",
    "finish_interrupted_merge",
    "forget_interrupted_merge",
    "leave_stopped_switch",
    "cherry_pick",
    "continue_cherry_pick",
    "continue_cherry_pick_as_seen",
    "skip_cherry_pick",
    "skip_cherry_pick_as_seen",
    "abort_cherry_pick",
    "abort_cherry_pick_as_seen",
    "abort_cherry_pick_noticing",
];

/// Of these, the ones that find nothing to do in the scene, which has no large files. (`native_lfs_download` has them.)
const NOTHING_TO_WRITE_HERE: &[&str] = &["bring_large_files_for_switch"];

/// The built-in engine does not have these for any repository, so they cannot succeed with SHA-1.
const NOT_IN_THE_ENGINE: &[&str] = &["apply_speed_up", "remove_speed_up"];

/// These say that before they come to the write lock.
const REFUSED_FOR_EVERY_REPOSITORY: &[&str] = &["apply_speed_up", "remove_speed_up"];

fn reads() -> Vec<Row> {
    vec![
        row("open", |git, on| done(git.open(&on.fixture.repo))),
        row("release_objects", |git, on| {
            git.release_objects(&on.repo.common_directory.join("objects"));
            Ok(())
        }),
        row("close_repository", |git, on| {
            git.close_repository(&on.repo);
            Ok(())
        }),
        row("read_branch_details", |git, on| done(git.read_branch_details(&on.repo, &Cancel::new()))),
        row("read_cherry_pick_state", |git, on| done(git.read_cherry_pick_state(&on.stopped))),
        row("staged_lost_with_pick", |git, on| {
            let seen = gits().read_cherry_pick_state(&on.stopped)?.expect("a stopped pick");
            done(git.staged_lost_with_pick(&on.stopped, &seen))
        }),
        row("read_cherry_pick_for_show", |git, on| done(git.read_cherry_pick_for_show(&on.stopped))),
        row("interrupted_merge", |git, on| done(git.interrupted_merge(&on.side))),
        row("stopped_switch", |git, on| done(git.stopped_switch(&on.side, &Cancel::new()))),
        row("read_merge_message", |git, on| done(git.read_merge_message(&on.stopped))),
        row("merge_to_abort", |git, on| done(git.merge_to_abort(&on.side))),
        row("count_lost_with_merge", |git, on| done(git.count_lost_with_merge(&on.side))),
        row("list_missing_commits", |git, on| {
            done(git.list_missing_commits(&on.repo, Some(&on.id("main")), &on.id("side"), &Cancel::new()))
        }),
        row("list_branch_tips", |git, on| done(git.list_branch_tips(&on.repo))),
        row("patch", |git, on| done(git.patch(&on.repo, &request(&on.repo, DiffKind::Worktree, "src/code.txt")))),
        row("export_diff", |git, on| {
            git.export_diff(&request(&on.repo, DiffKind::Worktree, "src/code.txt"), &mut Vec::new(), None)
        }),
        row("export_patch", |git, on| {
            git.export_patch(&on.repo, &request(&on.repo, DiffKind::Index, "notes.txt"), &mut Vec::new(), None)
        }),
        row("side_text", |git, on| {
            done(git.side_text(&on.repo, &request(&on.repo, DiffKind::Worktree, "src/code.txt"), true))
        }),
        row("history_page", |git, on| done(git.history_page(&on.repo, &on.id("main"), 0, 50))),
        row("history_command", |git, on| done(git.history_command(&on.repo, &on.id("main"), 0, 50))),
        row("history_search_page", |git, on| done(git.history_search_page(&on.repo, &on.id("main"), "merge", 0, 50))),
        row("commit_files", |git, on| done(git.commit_files(&on.repo, &on.id("main"), None))),
        row("commit_files_command", |git, on| done(git.commit_files_command(&on.repo, &on.id("main"), None))),
        row("read_inventory", |git, on| done(git.read_inventory(&on.repo, None))),
        row("try_read_inventory", |git, on| {
            let _ = git.try_read_inventory(&on.repo, &git.read_repository_stamp(&on.repo));
            Ok(())
        }),
        row("line_staging_blocker", |git, on| done(git.line_staging_blocker(&on.repo, "src/code.txt"))),
        row("paths_ignored", |git, on| {
            let _ = git.paths_ignored(&on.repo, &["new file ü.txt"]);
            Ok(())
        }),
        row("write_blocked", |git, on| {
            let _ = git.write_blocked(&on.repo, sgd_core::WriteKind::Stage);
            Ok(())
        }),
        row("list_remotes", |git, on| done(git.list_remotes(&on.repo))),
        row("unusable_remotes", |git, on| done(git.unusable_remotes(&on.repo))),
        row("get_remote_page", |git, on| done(git.get_remote_page(&on.repo, Some("main")))),
        row("get_remote_page_for", |git, on| done(git.get_remote_page_for(&on.repo, "origin"))),
        row("status", |git, on| done(git.status(&on.repo))),
        row("status_since", |git, on| {
            done(git.status_since(&on.repo, &WatchJournal { since: 0, now: 1, paths: None }))
        }),
        row("status_or_refusal", |git, on| done(git.status_or_refusal(&on.repo))),
        row("status_since_or_refusal", |git, on| {
            done(git.status_since_or_refusal(&on.repo, &WatchJournal { since: 0, now: 1, paths: None }))
        }),
        row("status_command", |git, on| done(git.status_command(&on.repo))),
        row("status_recursive", |git, on| done(git.status_recursive(&on.repo))),
        row("resolve_tip", |git, on| done(git.resolve_tip(&on.repo))),
        row("worktrees", |git, on| done(git.worktrees(&on.repo))),
        row("branches", |git, on| done(git.branches(&on.repo))),
        row("identity", |git, on| done(git.identity(&on.repo))),
        row("worktree_removal_pending", |git, on| {
            git.worktree_removal_pending(&on.repo, &on.worktree(&on.fixture.side));
            Ok(())
        }),
        row("read_pending_tip", |git, on| done(git.read_pending_tip(&on.repo, &on.id("main"), false, &Cancel::new()))),
        row("count_commits", |git, on| done(git.count_commits(&on.repo, &on.id("main")))),
        row("count_commits_cancellable", |git, on| {
            done(git.count_commits_cancellable(&on.repo, &on.id("main"), &Cancel::new()))
        }),
        row("read_messages", |git, on| done(git.read_messages(&on.repo, &[on.id("main")], &Cancel::new()))),
        row("prepare_remote_rewrite", |git, on| {
            done(git.prepare_remote_rewrite(&on.repo, "main", &on.id("main"), &Cancel::new()))
        }),
        row("configured_identity", |git, on| done(git.configured_identity(Some(&on.repo)))),
        row("configured_author", |git, on| done(git.configured_author(Some(&on.repo)))),
        row("get_remote", |git, on| done(git.get_remote(&on.repo, "origin"))),
        row("history_arguments", |git, on| done(git.history_arguments(&on.repo, &on.id("main"), None))),
        row("read_speed_up", |git, on| done(git.read_speed_up(&on.repo, &Cancel::new()))),
        row("read_native_refresh", |git, on| done(git.read_native_refresh(&on.repo))),
        row("read_repository_stamp", |git, on| {
            git.read_repository_stamp(&on.repo);
            Ok(())
        }),
        row("read_stash_stamp", |git, on| {
            git.read_stash_stamp(&on.repo);
            Ok(())
        }),
        row("stashes", |git, on| done(git.stashes(&on.repo))),
        row("stash_changes", |git, on| done(git.stash_changes(&on.repo, &on.stash(1)))),
        row("write_in_progress", |git, on| {
            assert!(!git.write_in_progress(&on.repo));
            Ok(())
        }),
        row("writes_waiting_behind", |git, on| {
            assert_eq!(git.writes_waiting_behind(&on.repo, SPEED_UP_WRITE), 0);
            Ok(())
        }),
        row("find_superproject", |git, on| {
            let _ = git.find_superproject(&on.fixture.repo);
            Ok(())
        }),
        row("read_sync_tips", |git, on| done(git.read_sync_tips(&on.repo))),
        row("list_incoming_commits", |git, on| done(git.list_incoming_commits(&on.repo, 10))),
        row("list_incoming_commits_cancellable", |git, on| {
            done(git.list_incoming_commits_cancellable(&on.repo, 10, &Cancel::new()))
        }),
        row("list_outgoing_commits", |git, on| done(git.list_outgoing_commits(&on.repo, 10))),
        row("list_outgoing_commits_cancellable", |git, on| {
            done(git.list_outgoing_commits_cancellable(&on.repo, 10, &Cancel::new()))
        }),
        row("list_unpublished_commits", |git, on| done(git.list_unpublished_commits(&on.repo, 10))),
        row("list_unpublished_commits_cancellable", |git, on| {
            done(git.list_unpublished_commits_cancellable(&on.repo, 10, &Cancel::new()))
        }),
        row("read_last_fetch_time", |_, on| {
            let _ = Git::read_last_fetch_time(&on.repo);
            Ok(())
        }),
        row("is_on_upstream", |git, on| done(git.is_on_upstream(&on.repo, &on.id("main")))),
        row("is_on_upstream_cancellable", |git, on| {
            done(git.is_on_upstream_cancellable(&on.repo, &on.id("main"), &Cancel::new()))
        }),
        row("list_unpushed_commits", |git, on| done(git.list_unpushed_commits(&on.repo, 10))),
        row("list_unpushed_commits_cancellable", |git, on| {
            done(git.list_unpushed_commits_cancellable(&on.repo, 10, &Cancel::new()))
        }),
        row("check_remote", |git, on| git.check_remote(&on.repo, "origin", &Cancel::new(), None)),
    ]
}

/// The reads of submodules, in a repository that has one.
fn submodule_reads() -> Vec<Row> {
    let calls: [(&'static str, Call); 12] = [
        ("list_submodules", |git, on| {
            let _ = git.list_submodules(&on.repo);
            Ok(())
        }),
        ("list_submodules_of", |git, on| {
            let _ = git.list_submodules_of(&on.fixture.repo);
            Ok(())
        }),
        ("read_submodule_declarations", |git, on| done(git.read_submodule_declarations(&on.repo, &Cancel::new()))),
        ("count_lost_with_submodule", |git, on| done(git.count_lost_with_submodule(&on.repo, "library"))),
        ("lost_with_submodule", |git, on| done(git.lost_with_submodule(&on.repo, "library"))),
        ("count_changes_inside", |git, on| done(git.count_changes_inside(&submodule(on), 10, &Cancel::new()))),
        ("has_changes_inside", |git, on| done(git.has_changes_inside(&submodule(on), &Cancel::new()))),
        ("compare_submodule_commits", |git, on| {
            let (from, to) = submodule_commits(on);
            done(git.compare_submodule_commits(&submodule(on).directory, &from, &to, 10, &Cancel::new()))
        }),
        ("count_submodule_distance", |git, on| {
            let (from, to) = submodule_commits(on);
            done(git.count_submodule_distance(&submodule(on).directory, &from, &to, &Cancel::new()))
        }),
        ("count_unreferenced_commits", |git, on| {
            let checkout = submodule(on);
            let head = submodule_commits(on).1;
            let entry = SubmoduleEntry {
                path: checkout.path,
                recorded: head.clone(),
                directory: checkout.directory,
                git_directory: Some(checkout.git_directory),
                head: Some(head),
                branch: Some("main".to_string()),
                stamp: None,
            };
            done(git.count_unreferenced_commits(&entry, &Cancel::new()))
        }),
        ("list_submodule_checkouts", |git, on| {
            let _ = git.list_submodule_checkouts(&on.repo);
            Ok(())
        }),
        ("can_leave_submodule_content", |git, on| {
            git.can_leave_submodule_content(&on.repo);
            Ok(())
        }),
    ];
    calls.into_iter().map(|(name, call)| row(name, call)).collect()
}

fn submodule(scene: &Scene) -> SubmoduleCheckout {
    SubmoduleCheckout {
        path: "library".to_string(),
        directory: scene.fixture.repo.join("library"),
        git_directory: scene.repo.common_directory.join("modules").join("library"),
        stamp: String::new(),
    }
}

fn submodule_commits(scene: &Scene) -> (String, String) {
    let id = |revision: &str| run(&scene.fixture.repo.join("library"), &["rev-parse", revision]).trim().to_string();
    (id("HEAD~1"), id("HEAD"))
}

/// The public methods of `Git`, from the sources.
fn methods() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let mut inside = false;
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                if line.starts_with("impl") {
                    inside = line.trim_end_matches(['{', ' ']).ends_with(" Git") && !line.contains(" for ");
                } else if line == "}" {
                    inside = false;
                } else if inside && let Some(rest) = line.strip_prefix("    pub fn ") {
                    let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                    found.insert(name);
                }
            }
        }
    }
    found
}

#[test]
fn every_public_method_is_a_write_a_read_or_neither() {
    let (writes, reads, inside) = (writes(), reads(), submodule_reads());
    let mut listed: Vec<&str> = writes.iter().chain(&reads).chain(&inside).map(|row| row.name).collect();
    listed.extend([NEW_REPOSITORY, NO_REPOSITORY, ONLY_WITH_GIT].concat());
    let count = listed.len();
    let listed: BTreeSet<String> = listed.into_iter().map(String::from).collect();
    assert_eq!(listed.len(), count, "a method is listed twice");
    let methods = methods();
    assert!(methods.len() > 150, "the sources were not read: {}", methods.len());
    let missing: Vec<_> = methods.difference(&listed).collect();
    assert!(missing.is_empty(), "say in this file whether these write to a repository: {missing:?}");
    let gone: Vec<_> = listed.difference(&methods).collect();
    assert!(gone.is_empty(), "these are no methods of Git any more: {gone:?}");
}

/// The writes of `native_write` do not take the lock themselves: only `Git` may call them, never the app.
#[test]
fn the_app_writes_through_git_only() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut folders: Vec<PathBuf> =
        ["sgd_workspace", "sgd_app", "sgd_model"].iter().map(|name| crates.join(name).join("src")).collect();
    let mut read = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") && !path.ends_with("tests.rs") {
                read += 1;
                for line in std::fs::read_to_string(&path).unwrap().lines() {
                    let other = line.replace("native_write::set_failpoint", "");
                    assert!(!other.contains("native_write::"), "{}: {line}", path.display());
                }
            }
        }
    }
    assert!(read > 50, "the sources of the app were not read");
}

/// The paths that differ, without the bytes.
fn differences(before: &Scene, taken: &std::collections::BTreeMap<PathBuf, Kept>) -> Vec<PathBuf> {
    let now = formats::snapshot(&before.fixture.sandbox.root);
    let mut paths: Vec<PathBuf> =
        taken.iter().filter(|(path, kept)| now.get(*path) != Some(kept)).map(|p| p.0.clone()).collect();
    paths.extend(now.keys().filter(|path| !taken.contains_key(*path)).cloned());
    paths
}

type Kept = (std::time::SystemTime, Option<Vec<u8>>);

#[test]
fn every_write_works_or_is_refused_by_name_in_a_sha256_repository_and_works_in_a_sha1_one() {
    let mut wrong = refused_with(Kind::FilesSha256, "SHA-256");
    for Row { name, before, call } in writes() {
        let scene = Scene::new(Kind::FilesSha1, "guard");
        before(&scene);
        match call(&common::native([]), &scene) {
            Ok(()) => {}
            Err(error)
                if NOT_IN_THE_ENGINE.contains(&name)
                    && unsupported(&error).is_some_and(|refusal| !refusal.requirement.contains("SHA-256")) => {}
            Err(error) => wrong.push(format!("{name}: the call does not work with SHA-1 either: {error:#}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// (The same calls work with files: the test above.)
#[test]
fn every_write_is_refused_by_name_in_a_repository_with_a_reftable() {
    let mut wrong = refused_with(Kind::ReftableSha1, "reftable");
    // of two things a write is not proven for it names the first
    wrong.extend(refused_with(Kind::ReftableSha256, "SHA-256"));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What is wrong with the refusals of a repository of this kind; `word` is in each.
fn refused_with(kind: Kind, word: &str) -> Vec<String> {
    let mut wrong = Vec::new();
    for Row { name, before, call } in writes() {
        let scene = Scene::new(kind, "guard");
        before(&scene);
        let taken = formats::snapshot(&scene.fixture.sandbox.root);
        let proven = PROVEN_WITH_SHA256.contains(&name);
        if proven && kind == Kind::FilesSha256 {
            if let Err(error) = call(&common::native([]), &scene) {
                wrong.push(format!("{name}: {error:#}"));
            }
            if differences(&scene, &taken).is_empty() != NOTHING_TO_WRITE_HERE.contains(&name) {
                wrong.push(format!(
                    "{name}: nothing was written, or something by a call that has nothing to write here"
                ));
            }
            continue;
        }
        let word = if proven && kind == Kind::ReftableSha256 { "reftable" } else { word };
        match call(&common::native([]), &scene) {
            Ok(()) => wrong.push(format!("{name}: not refused, {kind:?}")),
            Err(error) => {
                let named = unsupported(&error).is_some_and(|refusal| {
                    REFUSED_FOR_EVERY_REPOSITORY.contains(&name)
                        || refusal.requirement.contains(word)
                            && refusal.requirement.contains("the built-in engine does not")
                });
                if !named {
                    wrong.push(format!("{name}: refused for another reason, {kind:?}: {error:#}"));
                }
            }
        }
        let changed = differences(&scene, &taken);
        if !changed.is_empty() {
            wrong.push(format!("{name}: refused after it changed {changed:?}, {kind:?}"));
        }
    }
    wrong
}

#[test]
fn no_read_changes_a_repository() {
    let mut wrong = Vec::new();
    let mut errors = Vec::new();
    for kind in [Kind::FilesSha1, Kind::FilesSha256, Kind::ReftableSha1, Kind::ReftableSha256] {
        let mut failed = Vec::new();
        for with_submodule in [false, true] {
            let rows = if with_submodule { submodule_reads() } else { reads() };
            let scene = Scene::new(kind, "reads");
            if with_submodule {
                moved_submodule(&scene);
            } else {
                absolute_remote(&scene);
                merging(&scene);
            }
            let git = common::native([]);
            for Row { name, call, .. } in rows {
                let taken = formats::snapshot(&scene.fixture.sandbox.root);
                if let Err(error) = call(&git, &scene) {
                    failed.push(format!("{name}: {error:#}"));
                }
                let changed = differences(&scene, &taken);
                if !changed.is_empty() {
                    wrong.push(format!("{name}, {kind:?}: changed {changed:?}"));
                }
            }
        }
        println!("{kind:?}: {} reads gave an error:\n{}", failed.len(), failed.join("\n"));
        errors.push(failed.iter().map(|text| text.split(':').next().unwrap().to_string()).collect::<Vec<_>>());
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // what was not read was not tried either: only what the engine has for no repository may fail
    for other in &errors[1..] {
        assert_eq!(other, &errors[0], "reads that fail in another format (left) and with SHA-1 and files (right)");
    }
}

/// Another repository can be put into the folder after it was opened: the format is read again under the lock.
#[test]
fn a_repository_that_was_replaced_since_it_was_opened_is_refused() {
    for (kind, word) in [(Kind::FilesSha256, "SHA-256"), (Kind::ReftableSha1, "reftable")] {
        let old = Scene::new(Kind::FilesSha1, "replaced_old");
        let new = Scene::new(kind, "replaced_new");
        let git = common::native([]);
        let opened = git.open(&old.fixture.repo).unwrap();
        let side = old.worktree(&old.fixture.side);
        std::fs::rename(&old.fixture.repo, old.fixture.sandbox.path(&["away"])).unwrap();
        std::fs::rename(&new.fixture.repo, &old.fixture.repo).unwrap();
        let taken = formats::snapshot(&old.fixture.sandbox.root);
        let error = git.lock_worktree(&opened, &side, None).expect_err("the repository is another one");
        assert!(unsupported(&error).is_some_and(|refusal| refusal.requirement.contains(word)), "{error}");
        assert_eq!(differences(&old, &taken), Vec::<PathBuf>::new());
        if kind == Kind::FilesSha256 {
            // what is proven works with the names of the repository that is there now
            git.stage(&opened, &[change("src/code.txt", '.', 'M')]).unwrap();
            assert_eq!(run(&old.fixture.repo, &["diff", "--name-only", "--", "src"]), "");
            formats::verify(&old.fixture.repo);
        }
    }
}

/// A submodule takes the format of its source; one the engine does not write is not put into the superproject.
#[test]
fn a_sha256_repository_is_not_added_as_a_submodule() {
    let scene = Scene::new(Kind::FilesSha1, "add_submodule");
    clean(&scene);
    let library = scene.fixture.sandbox.path(&["library"]);
    formats::init(Kind::FilesSha256, &library, &[]);
    scene.fixture.sandbox.write(&library, "library.txt", "one\n");
    scene.fixture.sandbox.commit(&library, "one");
    let status = run(&scene.fixture.repo, &["status", "--porcelain"]);
    let config = std::fs::read(scene.repo.common_directory.join("config")).unwrap();
    let error = common::native([])
        .add_submodule(&scene.repo, &slashed(&library), "library", None, None, &Cancel::new())
        .expect_err("refused");
    assert!(error.to_string().contains("SHA-256"), "{error}");
    assert_eq!(status, run(&scene.fixture.repo, &["status", "--porcelain"]));
    assert_eq!(config, std::fs::read(scene.repo.common_directory.join("config")).unwrap());
    assert!(!scene.fixture.repo.join("library").exists() && !scene.fixture.repo.join(".gitmodules").exists());
    assert!(!scene.repo.common_directory.join("modules").join("library").exists());
}

/// What the app disables is what the guard refuses, by the same list.
#[test]
fn a_blocked_write_is_one_the_guard_refuses() {
    for (kind, blocked) in [
        (Kind::FilesSha1, None),
        (Kind::FilesSha256, Some(sgd_core::NOT_YET_WITH_SHA256)),
        (Kind::ReftableSha1, Some(sgd_core::READ_ONLY_REFTABLE)),
    ] {
        let scene = Scene::new(kind, "blocked");
        let git = common::native([]);
        let locked = git.lock_worktree(&scene.repo, &scene.worktree(&scene.fixture.side), None);
        assert_eq!(locked.is_err(), blocked.is_some());
        assert_eq!(git.write_blocked(&scene.repo, sgd_core::WriteKind::LockWorktree), blocked);
        let blocked = blocked.filter(|_| kind != Kind::FilesSha256);
        assert_eq!(git.stage(&scene.repo, &[change("src/code.txt", '.', 'M')]).is_err(), blocked.is_some());
        for write in [sgd_core::WriteKind::Stage, sgd_core::WriteKind::Unstage, sgd_core::WriteKind::Commit] {
            assert_eq!(git.write_blocked(&scene.repo, write), blocked);
        }
    }
}

const TEMPORARY_BRANCH: &str = "refs/heads/sgd-renaming-4294967294-1";

/// What writes that died leave in the Git folders of `repo` and `side`: a private index, the owner files of a switch,
/// a branch under the temporary name of a rename and, with `locks`, lock files. All of it is hours old.
fn leftovers(scene: &Scene, locks: bool) -> Vec<PathBuf> {
    let tip = scene.id("gone");
    let message = "Branch: renamed refs/heads/before to refs/heads/after";
    run(&scene.fixture.repo, &["update-ref", "--create-reflog", "-m", message, TEMPORARY_BRANCH, &tip]);
    let mut names = vec!["index.sgd-4294967294-1", "sgd-switch-owner", "sgd-switch-owner.4294967294.stale"];
    if locks {
        names.extend(["index.lock", "HEAD.lock", "config.lock"]);
    }
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 3600);
    let mut made = Vec::new();
    for folder in [&scene.repo.git_directory, &scene.side.git_directory] {
        for name in &names {
            let path = folder.join(name);
            std::fs::write(&path, "left behind\n").unwrap();
            std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(old).unwrap();
            made.push(path);
        }
    }
    made
}

/// Nothing is put in order by what does not write: opening, reading and the refused writes leave the files of a dead write
/// where they are. A write does remove them, so they are the real thing, and it removes the same with both formats.
#[test]
fn what_a_dead_write_left_stays_in_a_sha256_repository() {
    let mut wrong = Vec::new();
    for locks in [false, true] {
        let scene = Scene::new(Kind::FilesSha256, "leftovers");
        absolute_remote(&scene);
        leftovers(&scene, locks);
        let taken = formats::snapshot(&scene.fixture.sandbox.root);
        let git = common::native([]);
        for place in [&scene.fixture.repo, &scene.fixture.side, &scene.fixture.stopped] {
            git.open(place).unwrap();
        }
        assert!(
            sgd_core::native_write::interrupted_rename(&scene.repo).unwrap().is_some(),
            "the rename is not recognised"
        );
        for Row { name, call, .. } in reads() {
            let _ = call(&git, &scene);
            let changed = differences(&scene, &taken);
            if !changed.is_empty() {
                wrong.push(format!("{name}, locks {locks}: changed {changed:?}"));
            }
        }
        // these need nothing but the scene
        let ready = ["add_worktree", "lock_worktree", "save_remote"];
        let rows: Vec<Row> = writes().into_iter().filter(|row| ready.contains(&row.name)).collect();
        assert_eq!(rows.len(), ready.len());
        for Row { name, call, .. } in rows {
            let error = call(&git, &scene).expect_err(name);
            if !unsupported(&error).is_some_and(|refusal| refusal.requirement.contains("SHA-256")) {
                wrong.push(format!("{name}, locks {locks}: refused for another reason: {error:#}"));
            }
            let changed = differences(&scene, &taken);
            if !changed.is_empty() {
                wrong.push(format!("{name}, locks {locks}: changed {changed:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    let kept = [Kind::FilesSha1, Kind::FilesSha256].map(|kind| {
        let scene = Scene::new(kind, "leftovers");
        let made = leftovers(&scene, false);
        common::native([]).stage(&scene.repo, &[change("src/code.txt", '.', 'M')]).unwrap();
        assert!(!made[0].exists(), "{kind:?}: a write did not remove {}", made[0].display());
        formats::verify(&scene.fixture.repo);
        let files: Vec<bool> = made.iter().map(|path| path.exists()).collect();
        (files, scene.fixture.neutral(&formats::refs(&scene.fixture.repo)))
    });
    assert_eq!(kept[0], kept[1], "what a write leaves with SHA-1 and with SHA-256 names");

    let scene = Scene::new(Kind::FilesSha1, "leftovers");
    let made = leftovers(&scene, false);
    let git = common::native([]);
    git.stage(&scene.repo, &[change("src/code.txt", '.', 'M')]).unwrap();
    git.switch(&scene.side, "feature/größe", None, &Cancel::new()).unwrap();
    let side = made.iter().filter(|path| path.starts_with(&scene.side.git_directory));
    let kept: Vec<_> = side.chain(&made[..1]).filter(|path| path.exists()).collect();
    assert!(kept.is_empty(), "a write with SHA-1 did not remove {kept:?}");
}

/// What `git replace` (or a graft) puts in the place of something the writes read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Replaced {
    Commits,
    Trees,
    Files,
    Parents,
    Ancestor,
    Grafts,
}

/// The commits a write starts from: the branches, the stashes and the commit of the stopped cherry-pick.
const TIPS: [&str; 7] = ["main", "side", "gone", "feature/größe", "refs/remotes/origin/main", "stash@{0}", "stash@{1}"];

fn replace(scene: &Scene, what: Replaced) {
    let repo = &scene.fixture.repo;
    let ask = |args: &[&str]| formats::git_at(20, repo, args).trim().to_string();
    let set = |old: &str, new: &str| {
        if old != new {
            run(repo, &["replace", "--force", old, new]);
        }
    };
    let root = ask(&["rev-list", "--max-parents=0", "main"]).lines().next().unwrap().to_string();
    let mut tips: Vec<String> = TIPS.iter().map(|tip| ask(&["rev-parse", tip])).collect();
    tips.sort();
    tips.dedup();
    let other_file = common::run_input(repo, "the content that is read instead\n", &["hash-object", "-w", "--stdin"]);
    let entry = format!("100644 blob {}\tinstead.txt\n", other_file.trim());
    let other_tree = common::run_input(repo, &entry, &["mktree"]).trim().to_string();
    let read: Vec<(String, String, String)> = tips
        .iter()
        .map(|tip| {
            (tip.clone(), ask(&["rev-parse", &format!("{tip}^{{tree}}")]), ask(&["rev-parse", &format!("{tip}^@")]))
        })
        .collect();
    let commit = |tree: &str, parents: &str| {
        let mut args = vec!["commit-tree", tree, "-m", "another commit"];
        parents.lines().for_each(|parent| args.extend(["-p", parent]));
        ask(&args)
    };
    match what {
        Replaced::Commits => read.iter().for_each(|(tip, _, parents)| set(tip, &commit(&other_tree, parents))),
        Replaced::Trees => read.iter().for_each(|(_, tree, _)| set(tree, &other_tree)),
        Replaced::Files => {
            for line in ask(&["ls-files", "--stage"]).lines() {
                let id = line.split(' ').nth(1).unwrap();
                if line.starts_with("100") {
                    set(id, other_file.trim());
                }
            }
        }
        Replaced::Parents => {
            for (tip, tree, _) in read.iter().filter(|(tip, ..)| *tip != root) {
                set(tip, &commit(tree, ""));
            }
        }
        Replaced::Ancestor => {
            for pair in [["main", "side"], ["side", "feature/größe"], ["main", "feature/größe"]] {
                let base = ask(&["merge-base", pair[0], pair[1]]);
                if !tips.contains(&base) {
                    set(&base, &commit(&other_tree, ""));
                }
            }
        }
        Replaced::Grafts => {
            let lines: Vec<String> = tips.iter().filter(|tip| **tip != root).map(|tip| format!("{tip}\n")).collect();
            let folder = scene.repo.common_directory.join("info");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("grafts"), lines.concat()).unwrap();
        }
    }
}

/// Every file of the sandbox that Git's own answers do not cover, and those answers.
fn left_behind(scene: &Scene, outcome: &anyhow::Result<()>) -> Vec<String> {
    let root = &scene.fixture.sandbox.root;
    let neutral = |text: String| text.replace(&slashed(root), "<root>");
    let mut left = vec![if outcome.is_ok() { "done".to_string() } else { "an error".to_string() }];
    for place in [&scene.fixture.repo, &scene.fixture.side, &scene.fixture.stopped] {
        if !place.exists() {
            left.push(format!("no {}", place.file_name().unwrap().to_string_lossy()));
            continue;
        }
        let plain = |args: &[&str]| {
            let output = formats::git_output(place, 50, None, &[&["--no-replace-objects"], args].concat());
            neutral(String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned())
        };
        left.extend(plain(&["ls-files", "--stage"]).lines().map(|line| format!("index {line}")));
        left.push(plain(&["log", "-1", "--format=HEAD %H tree %T parents %P %B"]));
        left.push(plain(&["symbolic-ref", "HEAD"]));
        left.extend(plain(&["reflog", "show", "--format=%H %gs"]).lines().map(|line| format!("log {line}")));
    }
    let repo = &scene.fixture.repo;
    left.extend(run(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]).lines().map(String::from));
    left.push(neutral(run(repo, &["worktree", "list", "--porcelain"])));
    left.push(neutral(run(repo, &["config", "--local", "--list"])));
    left.push(run(&root.join("origin.git"), &["for-each-ref"]));
    for (path, (_, bytes)) in formats::snapshot(root) {
        let name = slashed(path.strip_prefix(root).unwrap());
        if !name.contains(".git/") && !name.starts_with("origin.git") && !name.ends_with(".git") {
            left.push(format!("{name}: {:?}", bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())));
        }
    }
    // the address in `.gitmodules` is that of this sandbox, and so are the ids of what holds it
    if repo.join(".gitmodules").exists() {
        let head = recorded(repo, &["rev-parse", "HEAD"]);
        // (what replaces that commit holds its tree)
        let instead = format!("refs/replace/{} ", head.trim());
        for line in left.iter_mut().filter(|line| line.starts_with(&instead)) {
            *line = format!(
                "{instead}<{}>",
                recorded(repo, &["log", "-1", "--format=%P %s", &line[instead.len()..]]).trim()
            );
        }
        for revision in ["HEAD", "HEAD^{tree}", "HEAD:.gitmodules", ":.gitmodules"] {
            let id = recorded(repo, &["rev-parse", revision]);
            left.iter_mut().for_each(|line| *line = line.replace(id.trim(), &format!("<{revision}>")));
        }
    }
    left.iter_mut().for_each(|line| *line = line.replace(&slashed(root), "<root>"));
    left.sort();
    left
}

fn dated() -> Vec<(String, String)> {
    ["GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE"].map(|name| (name.to_string(), "1600200000 +0000".to_string())).to_vec()
}

/// Git without the system file, as the engine it is compared with (`common::native`): Git for Windows has `core.autocrlf` there.
fn gits() -> Git {
    let mut variables = dated();
    variables.push(("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()));
    let git = Git::with_environment(common::git_executable(), variables);
    git.locations().confirmed();
    git
}

/// Runs `check` for each item, a few at a time, and returns what they said.
fn in_turns<T: Send>(items: Vec<T>, check: impl Fn(T) -> Option<String> + Sync) -> Vec<String> {
    // one first: `common::prepare` changes the environment
    drop(Scene::new(Kind::FilesSha1, "first"));
    let items = std::sync::Mutex::new(items);
    let said = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                loop {
                    let Some(item) = items.lock().unwrap().pop() else { return };
                    let answer = check(item);
                    said.lock().unwrap().extend(answer);
                }
            });
        }
    });
    let mut said = said.into_inner().unwrap();
    said.sort();
    said
}

/// These read no object whose replacement could change the result.
const PROVEN_WITH_REPLACED: &[&str] = &[
    "create_branch",
    "move_worktree",
    "lock_worktree",
    "unlock_worktree",
    "save_remote",
    "sync_submodule_url",
    "turn_off_git_speed_ups",
];

/// The command route of the tests has no Abort for a merge, and makes no note of an interrupted one or of a
/// switch that stopped.
const NOT_BY_COMMANDS: &[&str] = &[
    "abort_merge",
    "abort_merge_as_seen",
    "finish_interrupted_merge",
    "forget_interrupted_merge",
    "leave_stopped_switch",
];

/// What differs between the write by the engine and by Git with `what` replaced. A refusal by name that changed nothing is
/// no difference when `may_refuse`.
fn twins_differ(row: &Row, what: Replaced, may_refuse: bool) -> Option<String> {
    let made = || {
        let scene = Scene::new(Kind::FilesSha1, "replaced");
        (row.before)(&scene);
        replace(&scene, what);
        scene
    };
    let ours = made();
    let before = formats::snapshot(&ours.fixture.sandbox.root);
    let outcome = (row.call)(&common::native(dated()), &ours);
    if let Err(error) = &outcome
        && may_refuse
        && unsupported(error).is_some()
    {
        let changed = differences(&ours, &before);
        return (!changed.is_empty()).then(|| format!("{} {what:?}: refused, but changed {changed:?}", row.name));
    }
    if NOT_BY_COMMANDS.contains(&row.name) {
        return Some(format!("{} {what:?}: has no twin", row.name));
    }
    let theirs = made();
    let answer = (row.call)(&gits(), &theirs);
    let (left, right) = (left_behind(&ours, &outcome), left_behind(&theirs, &answer));
    let only = |a: &[String], b: &[String]| a.iter().filter(|line| !b.contains(line)).cloned().collect::<Vec<_>>();
    (left != right).then(|| {
        format!(
            "{} {what:?}: ours {outcome:?} {:#?}\nGit {answer:?} {:#?}",
            row.name,
            only(&left, &right),
            only(&right, &left)
        )
    })
}

const REPLACED: [Replaced; 5] =
    [Replaced::Commits, Replaced::Trees, Replaced::Files, Replaced::Parents, Replaced::Ancestor];

/// libgit2 does not read what `git replace` put in the place of an object. Before the guard a merge, a cherry-pick, a
/// switch, an undo, a squash, a stash, the staging of lines and others reported success with another result than Git's.
#[test]
fn with_replaced_objects_a_write_does_as_git_or_is_refused_by_name() {
    let cases = writes().into_iter().flat_map(|row| REPLACED.map(|what| (row.name, what))).collect();
    let wrong = in_turns(cases, |(name, what)| {
        let row = writes().into_iter().find(|row| row.name == name).unwrap();
        if PROVEN_WITH_REPLACED.contains(&name) {
            return twins_differ(&row, what, false);
        }
        let scene = Scene::new(Kind::FilesSha1, "replaced");
        (row.before)(&scene);
        replace(&scene, what);
        // packed or not
        if what == Replaced::Trees {
            run(&scene.fixture.repo, &["pack-refs", "--all"]);
        }
        let before = formats::snapshot(&scene.fixture.sandbox.root);
        let error = (row.call)(&common::native(dated()), &scene).err();
        let changed = differences(&scene, &before);
        let named = error.as_ref().is_some_and(|error| {
            unsupported(error).is_some()
                && (format!("{error:#}").contains("git replace") || REFUSED_FOR_EVERY_REPOSITORY.contains(&name))
        });
        (!named || !changed.is_empty()).then(|| format!("{name} {what:?}: {error:?}, changed {changed:?}"))
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// libgit2 follows `info/grafts`. Dropping a stash whose commit was grafted succeeded where Git refuses it.
#[test]
fn with_grafted_commits_a_write_does_as_git_or_is_refused_by_name() {
    let wrong = in_turns(writes(), |row| twins_differ(&row, Replaced::Grafts, true));
    // (the engine aborts the merge; there is nothing to compare it with)
    let wrong: Vec<_> = wrong.into_iter().filter(|said| !said.ends_with("has no twin")).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Other names for the replacements, or none of them, come from the environment. Nothing that reads objects goes on then.
#[test]
fn with_replacements_named_by_the_environment_a_write_is_refused() {
    let variables = [("GIT_REPLACE_REF_BASE", "refs/other/"), ("GIT_NO_REPLACE_OBJECTS", "1"), ("GIT_GRAFT_FILE", "x")];
    let cases = writes().into_iter().flat_map(|row| variables.map(|variable| (row.name, variable))).collect();
    let wrong = in_turns(cases, |(name, (variable, value))| {
        if PROVEN_WITH_REPLACED.contains(&name) {
            return None;
        }
        let row = writes().into_iter().find(|row| row.name == name).unwrap();
        let scene = Scene::new(Kind::FilesSha1, "variable");
        (row.before)(&scene);
        let before = formats::snapshot(&scene.fixture.sandbox.root);
        let error = (row.call)(&common::native([(variable.to_string(), value.to_string())]), &scene).err();
        let changed = differences(&scene, &before);
        let named = error.as_ref().is_some_and(|error| unsupported(error).is_some());
        (!named || !changed.is_empty()).then(|| format!("{name} {variable}: {error:?}, changed {changed:?}"))
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The repository of a submodule has replacements of its own: its files are not moved by commits Git reads otherwise.
#[test]
fn a_submodule_with_replaced_objects_is_left_alone() {
    let names = [
        "initialize_submodules",
        "check_out_recorded_submodules",
        "check_out_latest_submodule",
        "sync_submodule_url",
        "remove_submodule",
    ];
    // the tree of the submodule's commit, or of one that only its remote has: a removal brings no object and works then
    let cases = names.into_iter().flat_map(|name| [(name, true), (name, false)]);
    for (name, is_here) in cases {
        let scene = Scene::new(Kind::FilesSha1, "inside");
        let row = writes().into_iter().find(|row| row.name == name).unwrap();
        (row.before)(&scene);
        let modules = scene.repo.common_directory.join("modules").join("library");
        let other = common::run_input(&scene.fixture.repo, "", &["mktree"]);
        let from = if is_here { scene.fixture.repo.join("library") } else { scene.fixture.sandbox.path(&["library"]) };
        let tree = recorded(&from, &["rev-parse", "HEAD^{tree}"]);
        let folder = modules.join("refs").join("replace");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(tree.trim()), other).unwrap();
        // (removing one takes its locks before it looks, which changes the time of a folder)
        let kept = || {
            let files = formats::snapshot(&scene.fixture.sandbox.root).into_iter();
            files.map(|(path, (time, bytes))| (path, bytes.is_some().then_some(time), bytes)).collect::<Vec<_>>()
        };
        let before = kept();
        let done = (row.call)(&common::native([]), &scene);
        if name == "remove_submodule" && !is_here {
            done.unwrap_or_else(|error| panic!("{name}: {error:#}"));
            continue;
        }
        let error = done.expect_err(name);
        assert!(format!("{error:#}").contains("replace"), "{name}: {error:#}");
        assert!(kept() == before, "{name}: something changed");
    }
}

/// What the app disables follows the repository: at its opening, and at the next status after `git replace`.
#[test]
fn a_write_is_blocked_once_an_object_is_replaced() {
    for (what, write, reason) in [
        (Replaced::Trees, WriteKind::Commit, NOT_YET_WITH_REPLACED),
        (Replaced::Grafts, WriteKind::DropStash, NOT_YET_WITH_GRAFTS),
    ] {
        let scene = Scene::new(Kind::FilesSha1, "blocked");
        let git = common::native([]);
        let location = git.open(&scene.fixture.repo).unwrap();
        assert_eq!(git.write_blocked(&location, write), None);
        replace(&scene, what);
        // the status itself does not follow them yet either
        let _ = git.status(&location);
        assert_eq!(git.write_blocked(&location, write), Some(reason));
        assert_eq!(git.write_blocked(&location, WriteKind::CreateBranch), None);
        let again = common::native([]);
        let location = again.open(&scene.fixture.repo).unwrap();
        assert_eq!(again.write_blocked(&location, write), Some(reason));
    }
}
