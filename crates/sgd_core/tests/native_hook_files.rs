//! The hooks that Git 2.56 runs besides the well-known ones: what a hook file is told in the engine and what Git tells it,
//! for a push, unstaging, stashes, a merge and a pull that bring nothing, and a new submodule.
//!
//! References and `post-checkout` are compared word for word. `post-index-change` is run once for each index the engine
//! writes; Git writes it several times in some commands and runs the hook each time.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use support::*;

const EVENTS: [&str; 4] = ["post-index-change", "reference-transaction", "post-checkout", "pre-push"];

/// The hooks in `folder`. Each writes what it is told to `log`; one whose words (arguments and input, in one line) hold the
/// text of the file `refuse` says no with exit code 3.
fn write_hooks(folder: &Path, log: &Path, refuse: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    for event in EVENTS {
        let input = if event == "reference-transaction" { "$(cat)" } else { "" };
        let text = format!(
            "#!/bin/sh\ninput=\"{input}\"\nsaid=$(echo \"{event} $*\" $input)\necho \"$said\" >> '{}'\n\
             if [ -f '{}' ]; then\n  word=$(cat '{}')\n  case \"$said\" in *\"$word\"*) echo told-no; exit 3;; esac\nfi\n\
             exit 0\n",
            log.display(),
            refuse.display(),
            refuse.display()
        );
        common::write_hook(folder.join(event), text).unwrap();
    }
}

struct Told {
    sandbox: Sandbox,
    log: PathBuf,
    refuse: PathBuf,
}

/// How a side ended, and what its hooks were told.
struct Side {
    work: PathBuf,
    error: Option<String>,
    code: Option<i32>,
    told: Vec<String>,
}

impl Side {
    fn of(&self, event: &str) -> Vec<&str> {
        self.told.iter().filter(|line| line.starts_with(event)).map(String::as_str).collect()
    }
}

type Prepare = fn(&Path);
type Act = fn(&Git, &RepositoryLocation, &Path) -> anyhow::Result<()>;

impl Told {
    fn new(name: &str) -> Told {
        common::require_git_at_least(2, 56);
        let sandbox = Sandbox::new(name);
        let (log, refuse) = (sandbox.path("log"), sandbox.path("refuse"));
        write_hooks(&sandbox.path("hooks"), &log, &refuse);
        Told { sandbox, log, refuse }
    }

    /// Two commits on `main`, `old` at the first, a bare repository as `origin` and another one for a submodule.
    fn repository(&self, name: &str) -> PathBuf {
        let root = self.sandbox.path(name);
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        for folder in ["work", "sub"] {
            git_ok(&root, &["init", "-q", "--initial-branch=main", folder]);
            for (key, value) in [("user.name", "T"), ("user.email", "t@example.com"), ("core.autocrlf", "false")] {
                git_ok(&root.join(folder), &["config", key, value]);
            }
        }
        git_ok(&root, &["init", "-q", "--bare", "--initial-branch=main", "up"]);
        for (n, file) in ["a", "b"].iter().enumerate() {
            write(&work, file, "1\n");
            git_ok(&work, &["add", file]);
            git_dated_ok(&work, T0 + n as i64, &["commit", "-q", "-m", file]);
        }
        git_ok(&work, &["branch", "old", "HEAD~1"]);
        git_ok(&work, &["remote", "add", "origin", "../up"]);
        write(&root.join("sub"), "s", "s\n");
        git_ok(&root.join("sub"), &["add", "s"]);
        git_dated_ok(&root.join("sub"), T0, &["commit", "-q", "-m", "s"]);
        work
    }

    /// The same operation by Git and by the engine, each in a repository of its own that `prepare` has made ready without
    /// hooks. `refuse`: the words a hook says no to.
    fn both(&self, name: &str, prepare: fn(&Path), command: &[&str], act: Act, refuse: Option<&str>) -> (Side, Side) {
        let side = |ours: bool| {
            let work = self.repository(&format!("{name}-{}", if ours { "engine" } else { "git" }));
            prepare(&work);
            git_ok(&work, &["config", "core.hooksPath", &self.sandbox.path("hooks").display().to_string()]);
            let _ = std::fs::remove_file(&self.log);
            if let Some(words) = refuse {
                std::fs::write(&self.refuse, words).unwrap();
            }
            let (error, code) = if ours {
                match act(&native(), &location(&work), &work) {
                    Ok(()) => (None, None),
                    Err(error) => {
                        let code = error.downcast_ref::<sgd_core::GitError>().map(|error| error.exit_code);
                        (Some(format!("{error:#}")), code)
                    }
                }
            } else {
                let out = git_try(&work, command);
                (if out.ok() { None } else { Some(out.text()) }, None)
            };
            let _ = std::fs::remove_file(&self.refuse);
            let told = std::fs::read_to_string(&self.log).unwrap_or_default();
            // (the hooks stay out of what the test asks Git afterwards)
            git_ok(&work, &["config", "core.hooksPath", "/nowhere"]);
            Side { work, error, code, told: told.lines().map(String::from).collect() }
        };
        (side(false), side(true))
    }

    /// Both sides end well and tell their hooks the same.
    fn same(&self, name: &str, prepare: fn(&Path), command: &[&str], act: Act) {
        let (git, engine) = self.both(name, prepare, command, act, None);
        assert_eq!((&git.error, &engine.error), (&None, &None), "{name}");
        assert_eq!(git.told, engine.told, "{name}");
        assert!(!git.told.is_empty(), "{name}: Git told no hook anything");
    }

    /// Both sides tell the same of references, and the engine runs `post-index-change` once with `arguments`, one of Git's.
    fn same_references(&self, name: &str, prepare: fn(&Path), command: &[&str], act: Act, arguments: &str) {
        let (git, engine) = self.both(name, prepare, command, act, None);
        assert_eq!((&git.error, &engine.error), (&None, &None), "{name}");
        assert_eq!(git.of("reference-transaction"), engine.of("reference-transaction"), "{name}");
        let expected = format!("post-index-change {arguments}");
        assert_eq!(engine.of("post-index-change"), [expected.as_str()], "{name}");
        assert!(git.of("post-index-change").contains(&expected.as_str()), "{name}: {:?}", git.told);
    }
}

fn nothing(_: &Path) {}

fn edited(work: &Path) {
    write(work, "a", "2\n");
}

fn staged(work: &Path) {
    write(work, "a", "2\n");
    git_ok(work, &["add", "a"]);
}

fn stashed(work: &Path) {
    write(work, "a", "2\n");
    git_dated_ok(work, T0 + 50, &["stash", "-q"]);
}

fn staged_in_a_stash(work: &Path) {
    write(work, "a", "2\n");
    git_ok(work, &["add", "a"]);
    git_dated_ok(work, T0 + 50, &["stash", "-q"]);
}

fn staged_in_a_stash_and_detached(work: &Path) {
    staged_in_a_stash(work);
    git_ok(work, &["switch", "-q", "--detach"]);
}

fn two_stashes(work: &Path) {
    stashed(work);
    write(work, "b", "2\n");
    git_dated_ok(work, T0 + 60, &["stash", "-q"]);
}

fn pushed(work: &Path) {
    git_ok(work, &["push", "-q", "-u", "origin", "main"]);
}

fn push(git: &Git, location: &RepositoryLocation, _: &Path) -> anyhow::Result<()> {
    git.push(location, "main", Some("origin"), None)
}

fn unstage(git: &Git, location: &RepositoryLocation, _: &Path) -> anyhow::Result<()> {
    git.unstage(location, &git.status(location)?.changes)
}

fn merge_old(git: &Git, location: &RepositoryLocation, work: &Path) -> anyhow::Result<()> {
    let head = git_ok(work, &["rev-parse", "HEAD"]).trim().to_string();
    sgd_core::native_write::merge_branch(git, location, "main", &head, "old", None, &Cancel::new())
}

fn apply(git: &Git, location: &RepositoryLocation, _: &Path) -> anyhow::Result<()> {
    git.apply_stash(location, &git.stashes(location)?.remove(0), false, &Cancel::new()).map(drop)
}

fn pop(git: &Git, location: &RepositoryLocation, _: &Path) -> anyhow::Result<()> {
    git.apply_stash(location, &git.stashes(location)?.remove(0), true, &Cancel::new()).map(drop)
}

fn drop_first(git: &Git, location: &RepositoryLocation, _: &Path) -> anyhow::Result<()> {
    git.drop_stash(location, &git.stashes(location)?.remove(0), &Cancel::new())
}

const APPLY: [&str; 4] = ["stash", "apply", "-q", "--index"];
const POP: [&str; 4] = ["stash", "pop", "-q", "--index"];
const PUSH: [&str; 5] = ["push", "-q", "-u", "origin", "main"];

#[test]
fn a_push_tells_of_the_remote_tracking_branch() {
    let t = Told::new("hookfiles_push");
    t.same("push", nothing, &PUSH, push);
    t.same("push-again", pushed, &["push", "-q", "origin", "main"], push);
}

#[test]
fn a_hook_that_refuses_the_remote_tracking_branch_does_not_undo_the_push() {
    let t = Told::new("hookfiles_push_no");
    let (git, engine) = t.both("push", nothing, &PUSH, push, Some("prepared"));
    assert_eq!(git.told, engine.told);
    assert!(engine.told.last().unwrap().starts_with("reference-transaction aborted"), "{:?}", engine.told);
    assert!(git.error.is_some());
    let said = engine.error.clone().unwrap();
    assert!(said.contains("told-no") && said.contains("The remote has the push"), "{said}");
    assert_eq!(engine.code, Some(128));
    for side in [&git, &engine] {
        assert!(git_ok(&side.work, &["ls-remote", "origin"]).contains("refs/heads/main"));
        assert_eq!(git_ok(&side.work, &["for-each-ref", "refs/remotes"]), "");
        assert_eq!(git_ok(&side.work, &["config", "branch.main.remote"]).trim(), "origin");
    }
}

/// The place of the branch is there and cannot be read, and a second refspec fits too: the push is done, the file stays as it
/// is and nothing else is written. Git tells the hook of a beginning without an end; the engine tells it nothing.
#[test]
fn a_remote_tracking_branch_that_cannot_be_read_stays_and_the_hook_is_not_told() {
    const FILE: &str = ".git/refs/remotes/origin/main";
    fn broken(work: &Path, text: &str) {
        pushed(work);
        git_ok(work, &["config", "--add", "remote.origin.fetch", "+refs/heads/*:refs/remotes/copy/*"]);
        git_dated_ok(work, T0 + 50, &["commit", "-q", "--allow-empty", "-m", "more"]);
        std::fs::write(work.join(FILE), text).unwrap();
    }
    let t = Told::new("hookfiles_push_unreadable");
    let cases: [(&str, &str, Prepare); 2] =
        [("empty", "", |work| broken(work, "")), ("garbage", "garbage\n", |work| broken(work, "garbage\n"))];
    for (name, text, prepare) in cases {
        let (git, engine) = t.both(name, prepare, &["push", "-q", "origin", "main"], push, None);
        assert_eq!((&git.error, &engine.error), (&None, &None), "{name}");
        let told = git.of("reference-transaction");
        assert!(told.len() == 1 && told[0].contains("preparing"), "the premise about Git, {name}: {told:?}");
        assert_eq!(engine.of("reference-transaction"), Vec::<&str>::new(), "{name}");
        for side in [&git, &engine] {
            assert_eq!(std::fs::read_to_string(side.work.join(FILE)).unwrap(), text, "{name}");
            assert!(!side.work.join(".git/refs/remotes/copy").exists(), "{name}");
            let there = git_ok(&side.work, &["ls-remote", "origin", "refs/heads/main"]);
            assert!(there.starts_with(git_ok(&side.work, &["rev-parse", "HEAD"]).trim()), "{name}: {there}");
        }
    }
}

/// The branch and an annotated tag that goes with it both have a place here, and the branch has a second one that Git
/// leaves alone.
fn several_places(work: &Path) {
    git_ok(work, &["config", "--add", "remote.origin.fetch", "+refs/heads/*:refs/remotes/copy/*"]);
    git_ok(work, &["config", "--add", "remote.origin.fetch", "+refs/tags/*:refs/tagged/*"]);
    git_ok(work, &["config", "push.followTags", "true"]);
    git_dated_ok(work, T0 + 40, &["tag", "-a", "-m", "v", "v1"]);
}

#[test]
fn a_push_with_several_places_tells_of_each_until_the_hook_refuses() {
    let t = Told::new("hookfiles_push_several");
    let places =
        |side: &Side| git_ok(&side.work, &["for-each-ref", "--format=%(refname)", "refs/remotes", "refs/tagged"]);
    let (git, engine) = t.both("all", several_places, &PUSH, push, None);
    assert_eq!((&git.error, &engine.error), (&None, &None));
    assert_eq!(git.told, engine.told);
    assert_eq!(places(&git), "refs/remotes/origin/main\nrefs/tagged/v1\n");
    assert_eq!(places(&git), places(&engine));
    let (git, engine) = t.both("no", several_places, &PUSH, push, Some("prepared"));
    assert_eq!(git.told, engine.told);
    assert!(git.error.is_some() && engine.error.clone().unwrap().contains("told-no"), "{:?}", engine.error);
    assert_eq!((places(&git).as_str(), places(&engine).as_str()), ("", ""));
    for side in [&git, &engine] {
        let there = git_ok(&side.work, &["ls-remote", "origin"]);
        assert!(there.contains("refs/heads/main") && there.contains("refs/tags/v1"), "{there}");
    }
}

#[test]
fn a_push_by_a_rule_for_push_addresses_gives_the_hook_the_address_it_makes() {
    let t = Told::new("hookfiles_push_instead");
    let rule = |work: &Path| {
        git_ok(work, &["config", "remote.origin.url", "short:up"]);
        git_ok(work, &["config", "url.nowhere/.insteadOf", "short:"]);
        git_ok(work, &["config", "url.../.pushInsteadOf", "short:"]);
    };
    let (git, engine) = t.both("push", rule, &PUSH, push, None);
    assert_eq!((&git.error, &engine.error), (&None, &None));
    assert_eq!(git.told, engine.told);
    assert_eq!(engine.of("pre-push"), ["pre-push origin ../up"]);
}

#[test]
fn a_rewrite_of_the_remote_branch_tells_of_the_remote_tracking_branch() {
    let t = Told::new("hookfiles_rewrite");
    let amended = |work: &Path| {
        pushed(work);
        git_dated_ok(work, T0 + 30, &["commit", "-q", "--amend", "-m", "again"]);
    };
    let rewrite: Act = |git, location, work| {
        let id = |name: &str| git_ok(work, &["rev-parse", name]).trim().to_string();
        let rewrite = sgd_core::RemoteRewrite {
            branch: "main".into(),
            local_commit: id("main"),
            remote: "origin".into(),
            remote_ref: "refs/heads/main".into(),
            expected_remote_commit: id("origin/main"),
            push_url: "../up".into(),
        };
        git.rewrite_remote(location, &rewrite, None, &Cancel::new(), None)
    };
    t.same("rewrite", amended, &["push", "-q", "--force-with-lease", "origin", "main"], rewrite);
}

#[test]
fn unstaging_ends_with_post_checkout() {
    let t = Told::new("hookfiles_unstage");
    t.same("unstage", staged, &["restore", "--staged", "a"], unstage);
    let (git, engine) = t.both("no", staged, &["restore", "--staged", "a"], unstage, Some("post-checkout"));
    assert_eq!(git.told, engine.told);
    assert_eq!(engine.code, Some(3));
    assert!(engine.error.clone().unwrap().contains("told-no"), "{:?}", engine.error);
    for side in [&git, &engine] {
        assert_eq!(git_ok(&side.work, &["status", "--porcelain"]), " M a\n");
    }
}

#[test]
fn a_merge_or_pull_with_nothing_to_bring_tells_of_orig_head() {
    let t = Told::new("hookfiles_nothing_new");
    t.same("merge", nothing, &["merge", "old"], merge_old);
    let (git, engine) = t.both("no", nothing, &["merge", "old"], merge_old, Some("prepared"));
    assert_eq!(git.told, engine.told);
    assert!(git.error.is_some() && engine.error.clone().unwrap().contains("told-no"), "{:?}", engine.error);
    for side in [&git, &engine] {
        assert!(!side.work.join(".git/ORIG_HEAD").exists());
    }
    let pull: Act = |git, location, _| git.pull(location, None);
    let (git, engine) = t.both("pull", pushed, &["pull", "-q"], pull, None);
    assert_eq!((&git.error, &engine.error), (&None, &None));
    let of_the_merge = |side: &Side| -> Vec<String> {
        side.told.iter().filter(|line| line.contains("ORIG_HEAD") || line.contains("AUTO_MERGE")).cloned().collect()
    };
    assert_eq!(of_the_merge(&git), of_the_merge(&engine));
    assert_eq!(of_the_merge(&git).len(), 7);
}

#[test]
fn a_stash_that_comes_back_tells_of_its_references_and_the_index() {
    let t = Told::new("hookfiles_apply");
    t.same_references("apply", stashed, &APPLY, apply, "1 0");
    t.same_references("pop", stashed, &POP, pop, "1 0");
    t.same_references("pop-of-two", two_stashes, &POP, pop, "1 0");
    t.same_references("staged", staged_in_a_stash, &APPLY, apply, "1 0");
    t.same_references("detached", staged_in_a_stash_and_detached, &APPLY, apply, "1 0");
}

#[test]
fn dropping_a_stash_tells_of_the_last_one_only() {
    let t = Told::new("hookfiles_drop");
    t.same("last", stashed, &["stash", "drop", "-q"], drop_first);
    let (git, engine) = t.both("of-two", two_stashes, &["stash", "drop", "-q"], drop_first, None);
    assert_eq!((&git.error, &engine.error), (&None, &None));
    assert_eq!((git.told.len(), engine.told.len()), (0, 0), "{:?} {:?}", git.told, engine.told);
}

#[test]
fn a_hook_that_refuses_a_reference_of_a_stash_keeps_the_files_and_the_entry() {
    let t = Told::new("hookfiles_apply_no");
    let entries = |side: &Side| git_ok(&side.work, &["stash", "list"]).lines().count();
    let status = |side: &Side| git_ok(&side.work, &["status", "--porcelain"]);
    // AUTO_MERGE: Git stops as well, with the files of the stash written; the engine stops before them
    let (git, engine) = t.both("auto-merge", stashed, &APPLY, apply, Some("prepared"));
    assert_eq!(git.of("reference-transaction"), engine.of("reference-transaction"));
    assert!(git.error.is_some() && engine.error.clone().unwrap().contains("told-no"), "{:?}", engine.error);
    assert_eq!((status(&engine).as_str(), entries(&engine)), ("", 1));
    // the reset before a staged state comes back: refused, and the apply goes on
    for word in ["ORIG_HEAD", "refs/heads/main"] {
        let (git, engine) = t.both(&word.replace('/', "-"), staged_in_a_stash, &APPLY, apply, Some(word));
        assert_eq!((&git.error, &engine.error), (&None, &None), "{word}");
        assert_eq!(git.of("reference-transaction"), engine.of("reference-transaction"), "{word}");
        assert_eq!((status(&git), status(&engine)), ("M  a\n".into(), "M  a\n".into()), "{word}");
    }
    // the entry of a pop: the files are there, and the entry stays (Git has emptied the list by then)
    let (git, engine) = t.both("entry", stashed, &POP, pop, Some("refs/stash"));
    assert!(git.error.is_some() && engine.error.clone().unwrap().contains("told-no"), "{:?}", engine.error);
    assert_eq!((status(&engine).as_str(), entries(&engine)), (" M a\n", 1));
}

#[test]
fn making_a_stash_and_adding_a_submodule_tell_of_the_index() {
    let t = Told::new("hookfiles_index");
    // (the engine refuses to make a stash by name when there is a `reference-transaction` hook)
    std::fs::remove_file(t.sandbox.path("hooks").join("reference-transaction")).unwrap();
    let stash: Act = |git, location, _| git.stash(location, None, true, &Cancel::new()).map(drop);
    t.same_references("stash", edited, &["stash", "push", "-q", "-u"], stash, "1 0");
    let add: Act =
        |git, location, _| git.add_submodule(location, "../sub", "lib", None, None, &Cancel::new()).map(drop);
    // (a submodule from a folder needs it in the person's own configuration)
    let mut own = std::fs::File::options().append(true).open(&environment().global).unwrap();
    std::io::Write::write_all(&mut own, b"[protocol \"file\"]\n\tallow = always\n").unwrap();
    let command = ["submodule", "--quiet", "add", "../sub", "lib"];
    t.same_references("submodule", nothing, &command, add, "0 0");
}

/// Git's own answer to the question whether removing a worktree tells `post-index-change`: only when it has to refresh the
/// index of that worktree, which the engine never writes. With nothing to refresh neither says anything.
#[test]
fn removing_a_worktree_tells_nothing() {
    let t = Told::new("hookfiles_worktree");
    let linked = |work: &Path| {
        git_ok(work, &["worktree", "add", "-q", "../wt", "old"]);
        let wt = work.join("../wt");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(86_400);
        std::fs::File::options().write(true).open(wt.join("a")).unwrap().set_modified(old).unwrap();
        git_ok(&wt, &["update-index", "-q", "--refresh"]);
    };
    let remove: Act = |git, location, _| {
        let worktree = git.worktrees(location)?.into_iter().find(|worktree| !worktree.is_main).unwrap();
        git.remove_worktree(location, &worktree)
    };
    let (git, engine) = t.both("remove", linked, &["worktree", "remove", "../wt"], remove, None);
    assert_eq!((&git.error, &engine.error), (&None, &None));
    assert_eq!((git.told.len(), engine.told.len()), (0, 0), "{:?} {:?}", git.told, engine.told);
}

/// Once the reference is gone the hook hears `committed`, also when the file of its log cannot be deleted; a repository that
/// cannot be opened, whose hooks nobody can know, keeps its stash.
#[test]
fn a_drop_that_fails_tells_the_hook_what_became_of_the_reference() {
    let t = Told::new("hookfiles_drop_fails");
    let without_log: Act = |git, location, work| {
        set_failpoint(Some(Box::new(|at| (at == "stash:remove-log").then_some(false))));
        let dropped = drop_first(git, location, work);
        set_failpoint(None);
        dropped
    };
    let (git, engine) = t.both("log", stashed, &["stash", "drop", "-q"], without_log, None);
    assert_eq!(git.told, engine.told);
    assert!(engine.told.last().unwrap().starts_with("reference-transaction committed"), "{:?}", engine.told);
    assert!(engine.error.clone().unwrap().contains("cannot delete the stash list"), "{:?}", engine.error);
    let unopened: Act = |git, location, work| {
        set_failpoint(Some(Box::new(|at| (at == "stash:open").then_some(false))));
        let dropped = drop_first(git, location, work);
        set_failpoint(None);
        dropped
    };
    let (_, engine) = t.both("open", stashed, &["stash", "drop", "-q"], unopened, None);
    let said = engine.error.clone().unwrap();
    assert!(said.contains("cannot open the repository") && said.contains("work"), "{said}");
    assert_eq!(engine.told.len(), 0, "{:?}", engine.told);
    assert_eq!(git_ok(&engine.work, &["stash", "list"]).lines().count(), 1);
}

/// The reset of the abort and the changes that come back each write the index.
#[test]
fn an_aborted_merge_with_an_autostash_tells_of_the_index_twice() {
    let t = Told::new("hookfiles_abort");
    // (the engine refuses to abort by name when there is a `reference-transaction` hook)
    std::fs::remove_file(t.sandbox.path("hooks").join("reference-transaction")).unwrap();
    let stopped = |work: &Path| {
        git_ok(work, &["switch", "-q", "-c", "side"]);
        write(work, "a", "side\n");
        git_dated_ok(work, T0 + 10, &["commit", "-q", "-a", "-m", "side"]);
        git_ok(work, &["switch", "-q", "main"]);
        write(work, "a", "main\n");
        git_dated_ok(work, T0 + 20, &["commit", "-q", "-a", "-m", "main"]);
        write(work, "b", "mine\n");
        assert!(!git_try(work, &["merge", "-q", "--autostash", "side"]).ok());
        assert!(work.join(".git/MERGE_AUTOSTASH").exists());
    };
    let abort: Act = |git, location, _| {
        let lost = git.count_lost_with_merge(location)?;
        git.abort_merge(location, &lost, None, &Cancel::new()).map(drop)
    };
    let (git, engine) = t.both("abort", stopped, &["merge", "--abort"], abort, None);
    assert_eq!((&git.error, &engine.error), (&None, &None));
    assert_eq!(engine.told, ["post-index-change 1 0", "post-index-change 1 0"]);
    let with_files: Vec<&String> = git.told.iter().filter(|line| line.as_str() == "post-index-change 1 0").collect();
    assert_eq!(with_files.len(), 2, "{:?}", git.told);
    for side in [&git, &engine] {
        assert_eq!(git_ok(&side.work, &["status", "--porcelain"]), " M b\n");
    }
}

/// `post-checkout` of a new worktree is the hook of the checkout it is made from, by a relative `core.hooksPath` and by the
/// condition of an `includeIf`, and runs in the new folder. A file of the branch that is checked out does not run.
#[test]
fn a_new_worktree_runs_the_hook_of_the_checkout_it_is_made_from() {
    let t = Told::new("hookfiles_added");
    let program = |folder: &Path, who: &str| {
        std::fs::create_dir_all(folder).unwrap();
        let text = format!("#!/bin/sh\necho \"{who} in $(basename \"$(pwd)\")\" >> '{}'\n", t.log.display());
        common::write_hook(folder.join("post-checkout"), text).unwrap();
    };
    let elsewhere = t.sandbox.path("elsewhere");
    program(&elsewhere, "elsewhere");
    let included = t.sandbox.path("included");
    std::fs::write(&included, format!("[core]\n\thooksPath = \"{}\"\n", forward(&elsewhere))).unwrap();
    let path = |text: &str| ("core.hooksPath".to_string(), text.to_string());
    let when = |condition: &str| (format!("includeIf.gitdir:{condition}.path"), forward(&included));
    // (the setting; whether the branch, and the checkout it is made from, have the program; what runs)
    let cases = [
        ("branch only", path(".githooks"), (true, false), ""),
        ("source only", path(".githooks"), (false, true), "source in linked\n"),
        ("both", path(".githooks"), (true, true), "source in linked\n"),
        ("if new", when("**/worktrees/linked"), (true, true), ""),
        ("if source", when("**/work/.git"), (true, true), "elsewhere in linked\n"),
    ];
    let add = |work: &Path| {
        let there = work.with_file_name("linked");
        native().add_worktree(&location(work), &there, "side", None, None, &Cancel::new())
    };
    let prepared = |name: &str, (key, value): &(String, String), (in_branch, in_source): (bool, bool)| {
        let work = t.repository(name);
        git_ok(&work, &["checkout", "-q", "-b", "side"]);
        if in_branch {
            program(&work.join(".githooks"), "branch");
            git_ok(&work, &["add", ".githooks"]);
            git_ok(&work, &["update-index", "--chmod=+x", ".githooks/post-checkout"]);
        }
        git_dated_ok(&work, T0 + 60, &["commit", "-q", "--allow-empty", "-m", "side"]);
        git_ok(&work, &["checkout", "-q", "main"]);
        if in_source {
            program(&work.join(".githooks"), "source");
        }
        git_ok(&work, &["config", key, value]);
        work
    };
    for (number, (what, setting, programs, expected)) in cases.iter().enumerate() {
        for side in ["git", "engine"] {
            let work = prepared(&format!("{side}{number}"), setting, *programs);
            let _ = std::fs::remove_file(&t.log);
            match side {
                "git" => drop(git_ok(&work, &["worktree", "add", "-q", "../linked", "side"])),
                _ => add(&work).unwrap(),
            }
            let ran = std::fs::read_to_string(&t.log).unwrap_or_default();
            assert_eq!(ran, *expected, "{what}, {side}");
        }
    }
    // the two hooks that are refused are asked of the new worktree as well, and it is taken back
    for event in ["reference-transaction", "post-index-change"] {
        let work = prepared(event, &when("**/worktrees/linked"), (true, false));
        std::fs::rename(elsewhere.join("post-checkout"), elsewhere.join(event)).unwrap();
        let error = add(&work).unwrap_err();
        std::fs::rename(elsewhere.join(event), elsewhere.join("post-checkout")).unwrap();
        assert!(sgd_core::unsupported(&error).is_some_and(|_| error.to_string().contains(event)), "{error:#}");
        assert!(!work.with_file_name("linked").exists() && !work.join(".git/worktrees/linked").exists(), "{event}");
    }
}

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}
