//! The fixtures of the self-checks are made by `minigit` (libgit2), not by Git. This test is the check that they are
//! the repositories Git would have made: the same scenario runs through the Git program and through `minigit`, and
//! what each leaves behind is compared (the files of the checkout, Git's own status, the trees and subjects of the
//! history, the conflict state files, the stash list, the worktree list, the submodule records). It needs Git, so it
//! is a cargo test only; `--selfcheck` and `--shots` never run it. If `minigit` drifts from Git, this fails.
//!
//! Commit ids are not compared (the committer's clock and message cleanup may differ in a way no view shows); trees,
//! parents and subjects are.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::views::minigit;

/// The two ways to make and read a repository.
trait Tool {
    fn sandbox_root(&self) -> PathBuf;
    fn init(&self, name: &str) -> PathBuf;
    fn write(&self, directory: &Path, relative: &str, content: &str);
    fn commit(&self, directory: &Path, message: &str);
    fn try_run(&self, directory: &Path, args: &[&str]) -> Result<String, String>;
    fn run(&self, directory: &Path, args: &[&str]) -> String {
        self.try_run(directory, args).unwrap_or_else(|error| panic!("git {} failed: {error}", args.join(" ")))
    }
}

struct Mini(minigit::Sandbox);
/// Git's way: a folder from `minigit` (so the process's private configuration is the one `minigit` made), the files
/// written by the standard library and the repositories made by the Git program. Not `sgd_workspace`'s test harness:
/// its initializer would put another global configuration on the process while the other view tests read it.
struct Real {
    folder: minigit::Sandbox,
    git: PathBuf,
    clock: std::cell::Cell<i64>,
}

impl Real {
    fn new(name: &str) -> Real {
        // by its full path where the run names one: `git` on `PATH` may be a stand-in that fails (CI's tripwire job)
        let git = match std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").filter(|path| !path.is_empty()) {
            Some(chosen) => PathBuf::from(chosen),
            None => sgd_core::Git::find()
                .expect("Git is required for this test")
                .executable()
                .expect("a command Git")
                .to_path_buf(),
        };
        Real { folder: minigit::Sandbox::new(name), git, clock: std::cell::Cell::new(1_767_603_600) }
    }

    fn start(&self, directory: &Path, variables: &[(&str, &str)], args: &[&str]) -> Result<String, String> {
        let mut command = Command::new(&self.git);
        command.current_dir(directory).args(["-c", "core.quotepath=false"]).args(args).env("LC_ALL", "C");
        for (name, value) in variables {
            command.env(name, value);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command.output().expect("start git");
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }
}

impl Tool for Mini {
    fn sandbox_root(&self) -> PathBuf {
        self.0.path(&[])
    }
    fn init(&self, name: &str) -> PathBuf {
        self.0.init(name)
    }
    fn write(&self, directory: &Path, relative: &str, content: &str) {
        self.0.write(directory, relative, content);
    }
    fn commit(&self, directory: &Path, message: &str) {
        self.0.commit(directory, message);
    }
    fn try_run(&self, directory: &Path, args: &[&str]) -> Result<String, String> {
        minigit::try_run(directory, args).map_err(|error| format!("{error:#}"))
    }
}

impl Tool for Real {
    fn sandbox_root(&self) -> PathBuf {
        self.folder.path(&[])
    }
    fn init(&self, name: &str) -> PathBuf {
        let path = self.folder.path(&[name]);
        std::fs::create_dir_all(&path).expect("create the repository folder");
        self.run(&path, &["init", "--quiet", "--initial-branch=main"]);
        self.run(&path, &["config", "core.autocrlf", "false"]);
        self.run(&path, &["config", "commit.gpgsign", "false"]);
        path
    }
    fn write(&self, directory: &Path, relative: &str, content: &str) {
        self.folder.write(directory, relative, content);
    }
    fn commit(&self, directory: &Path, message: &str) {
        self.run(directory, &["add", "-A"]);
        self.clock.set(self.clock.get() + 300);
        let date = format!("{} +0000", self.clock.get());
        let variables = [("GIT_AUTHOR_DATE", date.as_str()), ("GIT_COMMITTER_DATE", date.as_str())];
        self.start(directory, &variables, &["commit", "--quiet", "--allow-empty", "-m", message])
            .unwrap_or_else(|error| panic!("git commit failed: {error}"));
    }
    fn try_run(&self, directory: &Path, args: &[&str]) -> Result<String, String> {
        self.start(directory, &[], args)
    }
}

/// What a repository holds, as lines: Git's own reading of it, so the same code reads both.
fn observe(real: &Real, directory: &Path, root: &Path, by_path: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let root = root.display().to_string().replace('\\', "/");
    let mut add = |title: &str, text: String| {
        for line in text.lines() {
            // (A configuration file writes a backslash as two.)
            lines.push(format!("{title}: {}", line.replace("//", "/").replace(&root, "<root>")));
        }
    };
    let git = |args: &[&str]| real.try_run(directory, args).unwrap_or_else(|error| format!("(failed: {error})"));
    add("status", git(&["status", "--porcelain=v1", "--untracked-files=all"]));
    // A repository that records a path under the run's folder (the submodule's URL in `.gitmodules`) has other trees
    // in the two runs; its files are compared by name.
    if by_path {
        add("index", git(&["ls-files"]));
    } else {
        add("index", git(&["ls-files", "--stage"]));
    }
    add("head", git(&["symbolic-ref", "-q", "HEAD"]));
    if !by_path {
        add("tree", git(&["rev-parse", "--verify", "-q", "HEAD^{tree}"]));
    }
    // Commit ids carry the clock of the run: the history is its subjects, trees and the number of parents.
    let history = git(&["log", "--format=%s|%T|%P", "--topo-order", "--all"]);
    for line in history.lines() {
        let mut parts = line.splitn(3, '|');
        let (subject, tree, parents) =
            (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let subject = subject
            .split(' ')
            .map(|word| if word.len() == 7 && word.bytes().all(|b| b.is_ascii_hexdigit()) { "<id>" } else { word })
            .collect::<Vec<_>>()
            .join(" ");
        let tree = if by_path { "" } else { tree };
        add("log", format!("{subject} | {tree} | {} parents", parents.split_whitespace().count()));
    }
    add("diff", git(&["diff", "--stat"]));
    add("gitmodules", std::fs::read_to_string(directory.join(".gitmodules")).unwrap_or_default().replace('\\', "/"));
    add("refs", git(&["for-each-ref", "--format=%(refname) %(upstream)"]));
    add("stash", git(&["stash", "list", "--format=%s|%T"]));
    let worktrees = git(&["worktree", "list", "--porcelain"]).replace('\\', "/");
    add(
        "worktrees",
        worktrees
            .lines()
            .map(|line| if line.starts_with("HEAD ") { "HEAD <id>" } else { line })
            .collect::<Vec<_>>()
            .join("\n"),
    );
    add("config", git(&["config", "--local", "--list"]).replace('\\', "/"));
    for state in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "MERGE_MSG", "ORIG_HEAD"] {
        let path = directory.join(".git").join(state);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                add(&format!("file {state}"), if state.ends_with("HEAD") { "present".to_string() } else { text })
            }
            Err(_) => add(&format!("file {state}"), "absent".to_string()),
        }
    }
    lines
}

/// The scenario: every operation the fixtures of the self-checks use.
fn scenario(tool: &dyn Tool) -> Vec<PathBuf> {
    let upstream = tool.init("upstream");
    tool.write(&upstream, "README.md", "# Upstream\n");
    tool.commit(&upstream, "Start the upstream");
    tool.write(&upstream, "src/lib.txt", "lib\n");
    tool.commit(&upstream, "Add the library");

    let main = tool.init("main");
    tool.write(&main, "f.txt", "a\nb\nc\nd\ne\n");
    tool.write(&main, "src/app.txt", "app\n");
    tool.write(&main, "gone.txt", "to be removed\n");
    tool.write(&main, "moved.txt", "to be moved\n");
    tool.commit(&main, "Initial import");

    // Branches, a conflict-free merge, a fast-forward.
    tool.run(&main, &["switch", "--quiet", "-c", "feature"]);
    tool.write(&main, "f.txt", "a\nB\nc\nd\ne\n");
    tool.commit(&main, "Feature edits line b");
    tool.run(&main, &["switch", "--quiet", "main"]);
    tool.write(&main, "g.txt", "g\n");
    tool.commit(&main, "Main adds g");
    tool.run(&main, &["merge", "--quiet", "--no-ff", "-m", "Merge feature", "feature"]);

    // A cherry-pick with -x that applies cleanly.
    tool.run(&main, &["switch", "--quiet", "-c", "pick"]);
    tool.write(&main, "g.txt", "g picked\n");
    tool.commit(&main, "Pick edits g");
    tool.run(&main, &["switch", "--quiet", "main"]);
    tool.run(&main, &["cherry-pick", "-x", "pick"]);

    // A cherry-pick that stops on a conflict, left as it stopped.
    let conflict = tool.init("conflict");
    tool.write(&conflict, "f.txt", "a\nb\nc\nd\ne\n");
    tool.commit(&conflict, "Initial import");
    tool.run(&conflict, &["switch", "--quiet", "-c", "pick"]);
    tool.write(&conflict, "f.txt", "a\nBpick\nc\nd\ne\n");
    tool.commit(&conflict, "Pick edits line b");
    tool.run(&conflict, &["switch", "--quiet", "main"]);
    tool.write(&conflict, "f.txt", "a\nBmain\nc\nd\ne\n");
    tool.commit(&conflict, "Main edits line b");
    let stopped = tool.try_run(&conflict, &["cherry-pick", "-x", "pick"]);
    assert!(stopped.is_err(), "the cherry-pick should stop on a conflict");

    // Staged and unstaged changes, a rename, a removal, an untracked file, a stash with -u and -m.
    tool.run(&main, &["switch", "--quiet", "main"]);
    tool.run(&main, &["mv", "moved.txt", "renamed.txt"]);
    tool.run(&main, &["rm", "--quiet", "gone.txt"]);
    tool.write(&main, "src/app.txt", "app edited\n");
    tool.write(&main, "new.txt", "untracked\n");
    tool.run(&main, &["stash", "push", "--quiet", "--include-untracked", "-m", "Work in progress"]);
    tool.write(&main, "src/app.txt", "app edited again\n");
    tool.run(&main, &["add", "src/app.txt"]);
    tool.write(&main, "src/app.txt", "app edited a third time\n");

    // Config, remote, upstream tracking, push.
    tool.run(&main, &["config", "user.email", "someone@example.com"]);
    let origin = tool.sandbox_root().join("origin.git");
    tool.run(&tool.sandbox_root(), &["init", "--quiet", "--bare", "--initial-branch=main", origin.to_str().unwrap()]);
    tool.run(&main, &["remote", "add", "origin", origin.to_str().unwrap()]);
    tool.run(&main, &["push", "--quiet", "-u", "origin", "main"]);

    // A linked worktree on a new branch, one locked with a reason, one detached.
    let linked = tool.sandbox_root().join("linked");
    tool.run(&main, &["worktree", "add", "--quiet", "-b", "hotfix", linked.to_str().unwrap()]);
    tool.run(&main, &["worktree", "lock", "--reason", "On a removable drive", linked.to_str().unwrap()]);
    let detached = tool.sandbox_root().join("detached");
    tool.run(&main, &["worktree", "add", "--quiet", "--detach", detached.to_str().unwrap()]);

    // A clone and a submodule.
    let clone = tool.sandbox_root().join("clone");
    tool.run(&tool.sandbox_root(), &["clone", "--quiet", origin.to_str().unwrap(), clone.to_str().unwrap()]);
    let superproject = tool.init("super");
    tool.write(&superproject, "README.md", "# Super\n");
    tool.commit(&superproject, "Start the superproject");
    tool.run(
        &superproject,
        &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", upstream.to_str().unwrap(), "libs/up"],
    );
    tool.run(&superproject, &["add", "-A"]);
    tool.run(&superproject, &["commit", "--quiet", "-m", "Add the submodule"]);
    tool.run(&superproject, &["submodule", "deinit", "--quiet", "--force", "--", "libs/up"]);

    vec![upstream, main, conflict, linked, detached, clone, superproject]
}

#[test]
fn minigit_leaves_the_repositories_git_leaves() {
    let real_box = Real::new("parity_git");
    let mini_box = Mini(minigit::Sandbox::new("parity_mini"));
    let real_dirs = scenario(&real_box);
    let mini_dirs = scenario(&mini_box);
    let real_root = real_box.sandbox_root();
    let mini_root = mini_box.sandbox_root();
    let names = ["upstream", "main", "conflict", "linked", "detached", "clone", "super"];
    let mut drift = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let by_path = *name == "super";
        let from_git = observe(&real_box, &real_dirs[index], &real_root, by_path);
        let from_mini = observe(&real_box, &mini_dirs[index], &mini_root, by_path);
        for line in from_git.iter().filter(|line| !from_mini.contains(line)) {
            drift.push(format!("{name}: only Git has   {line}"));
        }
        for line in from_mini.iter().filter(|line| !from_git.contains(line)) {
            drift.push(format!("{name}: only minigit has {line}"));
        }
    }
    assert!(drift.is_empty(), "minigit drifted from Git:\n{}", drift.join("\n"));
}
