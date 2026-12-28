//! A folder that Git's own file monitor watches (`git fsmonitor--daemon`; with `core.fsmonitor` on, any Git command
//! starts it), while the app moves the folder, deletes it, or removes the submodule in it. The app starts no Git, so it
//! cannot end the monitor first, and "Speed up Git" of an earlier version left the setting on in the repositories it was
//! used for. What was asked is done whole, as Git does it beside us with a monitor of its own, or it is refused with the
//! folder's name and nothing is changed: a removal that stops halfway fails here.
//!
//! Every monitor that a test starts is ended with the test, also when it fails (`Monitors::end`), and no other one: what
//! cannot be shown to be a monitor of this test is left alone, and the test fails with its number.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use common::AtTheEnd;
use sgd_core::Worktree;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::{COMMITTER, Sandbox, T0, allow_folders, base_variables, git_dated_ok, git_ok, native, write};

const NAME: &str = "orchard-review";

/// How the monitor of a folder came to run.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Began {
    ByHand,
    /// The two settings that "Speed up Git" wrote, then a `git status` in a terminal.
    ByTheSettingsOfAnEarlierVersion,
}

/// The monitors of one scene. Every Git command that can start one writes its trace below `root`: there a monitor names its
/// own number, and says its end.
struct Monitors {
    root: PathBuf,
    /// Where each can be asked to end: the folders of checkouts, and the Git folders behind them.
    folders: Vec<PathBuf>,
    git_folders: Vec<PathBuf>,
    asked: Cell<usize>,
}

impl Monitors {
    fn new(root: &Path, folders: Vec<PathBuf>, git_folders: Vec<PathBuf>) -> Monitors {
        for folder in ["traces", "home"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        // (as the system names it: a temporary folder can be reached through a link)
        let root = if cfg!(windows) { root.to_path_buf() } else { root.canonicalize().unwrap() };
        Monitors { root, folders, git_folders, asked: Cell::new(0) }
    }

    /// The home folder of these commands. A monitor begins to work in it, which shows whose it is.
    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    /// Git as in a person's terminal: with the locks that a status may take. What it says goes to files: a monitor that it
    /// leaves behind could hold a pipe open.
    fn git(&self, folder: &Path, args: &[&str]) -> Result<String, String> {
        let number = self.asked.replace(self.asked.get() + 1);
        let said = ["out", "error"].map(|end| self.root.join(format!("said-{number}-{end}")));
        let [out, error] = said.each_ref().map(|path| std::fs::File::create(path).unwrap());
        let mut command = common::command();
        command.current_dir(folder).args(args).envs(base_variables());
        command.env("HOME", self.home()).env("USERPROFILE", self.home());
        command.env("GIT_OPTIONAL_LOCKS", "1").env("GIT_TRACE2_EVENT", self.root.join("traces"));
        command.stdin(Stdio::null()).stdout(out).stderr(error);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        let mut child = command.spawn().expect("start git");
        let begun = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if begun.elapsed() > Duration::from_secs(60) {
                let _ = (child.kill(), child.wait());
                return Err(format!("git {args:?} did not end"));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let [out, error] = said.map(|path| String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned());
        if status.success() { Ok(out) } else { Err(format!("git {args:?}: {status}: {out}{error}")) }
    }

    fn ok(&self, folder: &Path, args: &[&str]) -> String {
        self.git(folder, args).unwrap_or_else(|error| panic!("{error}"))
    }

    fn begin(&self, folder: &Path, began: Began) {
        let before = self.running().len();
        if began == Began::ByHand {
            self.ok(folder, &["fsmonitor--daemon", "start"]);
        } else {
            for setting in ["core.fsmonitor", "core.untrackedCache"] {
                self.ok(folder, &["config", "--local", setting, "true"]);
            }
            for _ in 0..2 {
                self.ok(folder, &["status", "--porcelain"]);
            }
        }
        // (without a monitor there is nothing to see here: not a pass)
        let watching = self.ok(folder, &["fsmonitor--daemon", "status"]);
        assert!(watching.contains("is watching"), "NOT RUN: no file monitor watches the folder: {watching}");
        assert!(self.running().len() > before, "NOT RUN: the monitor has not named its number");
    }

    /// The numbers that monitors of this scene wrote and that a file monitor still has.
    fn running(&self) -> Vec<u32> {
        let traces = std::fs::read_dir(self.root.join("traces")).unwrap();
        let number = |trace: PathBuf| {
            let text = String::from_utf8_lossy(&std::fs::read(trace).ok()?).into_owned();
            let begins =
                |line: &&str| line.contains(r#""event":"start""#) && line.contains(r#""fsmonitor--daemon","run""#);
            let begin = text.lines().find(begins)?;
            let session = begin.split(r#""sid":""#).nth(1)?.split('"').next()?;
            let number = u32::from_str_radix(session.rsplit("-P").next()?, 16).ok()?;
            (!text.contains(r#""event":"atexit""#) && is_a_monitor(number)).then_some(number)
        };
        traces.filter_map(|trace| number(trace.unwrap().path())).collect()
    }

    /// Is the program that has this number now a file monitor of this scene? A number is given again to other programs, so
    /// both its command line and the folder it works in have to say so.
    fn is_ours(&self, number: u32) -> bool {
        is_a_monitor(number) && working_folder(number).is_some_and(|folder| folder.starts_with(&self.root))
    }

    /// Asks each monitor to end through its own repository. One whose repository is gone can't be asked any more (Git's own
    /// `worktree remove` leaves it running, too): it is ended by the number it wrote, if [`Self::is_ours`] is sure of it at
    /// that moment. Says which are left.
    fn end(&self) -> Vec<String> {
        for folder in &self.folders {
            if cfg!(windows) && !folder.exists() {
                // (Windows doesn't tell a program's working folder, so nothing is ended by its number there: the monitor of
                // a folder that is gone is asked through a new repository in the same place)
                let _ = self.git(&self.root, &["init", "--quiet", &folder.display().to_string()]);
            }
            if folder.is_dir() {
                let _ = self.git(folder, &["fsmonitor--daemon", "stop"]);
            }
        }
        for git_folder in self.git_folders.iter().filter(|folder| folder.join("HEAD").is_file()) {
            let git_dir = format!("--git-dir={}", git_folder.display());
            let work_tree = format!("--work-tree={}", self.root.display());
            let _ = self.git(&self.root, &[&git_dir, &work_tree, "fsmonitor--daemon", "stop"]);
        }
        let begun = Instant::now();
        loop {
            let running = self.running();
            if running.is_empty() || begun.elapsed() > Duration::from_secs(10) {
                let told = |number: &u32| {
                    let (line, folder) = (command_line(*number), working_folder(*number));
                    format!("number {number}, command line {line:?}, working folder {folder:?}")
                };
                return running.iter().map(told).collect();
            }
            if cfg!(unix) && begun.elapsed() > Duration::from_secs(1) {
                for number in running {
                    if self.is_ours(number) {
                        let _ = Command::new("kill").arg(number.to_string()).stdin(Stdio::null()).output();
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The same for a test that failed: it already says why, this is told beside it.
    fn end_after_a_failure(&self) {
        let left = if self.running().is_empty() { Vec::new() } else { self.end() };
        if !left.is_empty() {
            eprintln!("LEFT RUNNING: {left:#?}");
        }
    }

    /// The last check of a test that has seen everything else.
    fn all_ended(&self) {
        let left = self.end();
        assert!(left.is_empty(), "LEFT RUNNING (all else of this row was right): {left:#?}");
    }
}

fn said(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).stdin(Stdio::null()).output();
    output.map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string()).unwrap_or_default()
}

/// (Where the command line can't be asked for, it counts as one: then the test ends with its number.)
fn is_a_monitor(number: u32) -> bool {
    command_line(number).is_none_or(|line| line.contains("fsmonitor--daemon"))
}

/// The command line of a running program; empty when there is none of this number, `None` when it can't be asked for.
fn command_line(number: u32) -> Option<String> {
    if cfg!(windows) {
        let ask = format!("'line:' + (Get-CimInstance Win32_Process -Filter 'ProcessId={number}').CommandLine");
        let line = said("powershell", &["-NoProfile", "-NonInteractive", "-Command", &ask]);
        return line.strip_prefix("line:").map(String::from);
    }
    match std::fs::read(format!("/proc/{number}/cmdline")) {
        Ok(line) => Some(String::from_utf8_lossy(&line).replace('\0', " ")),
        Err(_) => Some(said("ps", &["-p", &number.to_string(), "-o", "args="])),
    }
}

/// The folder a running program works in. Windows has no program that tells it.
fn working_folder(number: u32) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let told = said("/usr/sbin/lsof", &["-a", "-p", &number.to_string(), "-d", "cwd", "-Fn"]);
        return told.lines().find_map(|line| line.strip_prefix('n')).map(PathBuf::from);
    }
    std::fs::read_link(format!("/proc/{number}/cwd")).ok()
}

/// Every file below `root` with its bytes, but for those of the monitor itself, of our look at it, and of the settings.
fn everything(root: &Path) -> Vec<String> {
    fn walk(root: &Path, at: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).unwrap().map(Result::unwrap) {
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            if entry.file_name().to_string_lossy().starts_with("fsmonitor--daemon") {
                continue;
            }
            let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if kind.is_dir() {
                out.push(format!("{name}/"));
                walk(root, &path, out);
            } else {
                out.push(format!("{name}: {}", std::fs::read(&path).unwrap().escape_ascii()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn is_gone(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

/// What the app answered. Refused, it has to name the folder and to leave everything as it was: the failure says which it
/// was, and what Git did.
fn done<T>(answer: anyhow::Result<T>, side: &Path, before: &[String], name: &str, git: &Result<String, String>) -> T {
    answer.unwrap_or_else(|error| {
        let after = everything(side);
        let of = |some: &[String], others: &[String]| {
            let more = some.iter().filter(|line| !others.contains(line));
            more.map(|line| line.chars().take(100).collect::<String>()).collect::<Vec<_>>()
        };
        let (gone, new) = (of(before, &after), of(&after, before));
        let whole = match gone.is_empty() && new.is_empty() {
            true => "REFUSED AS A WHOLE".to_string(),
            false => format!("STOPPED HALFWAY (gone: {gone:#?}, new: {new:#?})"),
        };
        let named = if format!("{error:#}").contains(name) { "" } else { ", WITHOUT THE NAME of the folder" };
        panic!("{whole}{named}: {error:#}\n  Git beside it: {git:?}");
    })
}

/// Runs every row, so that one run tells all of them.
fn each_row<R: std::fmt::Debug + Copy>(rows: &[R], run: impl Fn(R)) {
    let mut wrong = Vec::new();
    for row in rows {
        if let Err(cause) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(*row))) {
            let text = cause.downcast_ref::<String>().cloned();
            let text = text.or_else(|| cause.downcast_ref::<&str>().map(|text| text.to_string()));
            wrong.push(format!("{row:?}: {}", text.unwrap_or_default()));
        }
    }
    assert!(wrong.is_empty(), "{} of {} rows:\n{}", wrong.len(), rows.len(), wrong.join("\n====\n"));
}

fn repository(at: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(at).unwrap();
    git_ok(at, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
        git_ok(at, &["config", key, value]);
    }
    for (name, text) in files {
        write(at, name, text);
    }
    git_ok(at, &["add", "."]);
    git_dated_ok(at, T0, &["commit", "-q", "-m", "first"]);
}

/// The same repository with a linked worktree for Git and for the app, each in a folder of its own, and a monitor in both
/// worktrees.
struct Scene {
    monitors: Monitors,
    git: PathBuf,
    ours: PathBuf,
    _sandbox: Sandbox,
}

impl Scene {
    fn with_worktrees(name: &str) -> Scene {
        let sandbox = Sandbox::new(name);
        let (git, ours) = (sandbox.path("git"), sandbox.path("ours"));
        let (mut folders, mut git_folders) = (Vec::new(), Vec::new());
        for side in [&git, &ours] {
            let repo = side.join("repo");
            repository(&repo, &[("a.txt", "a\n"), ("deep/er/b.txt", "b\n"), (".gitignore", "*.log\n")]);
            let folder = side.join(NAME);
            git_ok(&repo, &["worktree", "add", "-q", "-b", "review", folder.to_str().unwrap()]);
            write(&folder, "deep/build.log", "ignored\n");
            folders.extend([repo.clone(), folder, side.join("moved")]);
            git_folders.push(repo.join(".git/worktrees").join(NAME));
        }
        let monitors = Monitors::new(&sandbox.root, folders, git_folders);
        Scene { monitors, git, ours, _sandbox: sandbox }
    }
}

fn linked(git: &sgd_core::Git, at: &sgd_core::RepositoryLocation) -> Worktree {
    git.worktrees(at).unwrap().into_iter().find(|tree| !tree.is_main).expect("the linked worktree")
}

#[test]
fn a_worktree_that_gits_file_monitor_watches_is_deleted_whole() {
    use Began::*;
    let earlier = ByTheSettingsOfAnEarlierVersion;
    each_row(&[(ByHand, false), (earlier, false), (earlier, true)], |(began, edited)| {
        let scene = Scene::with_worktrees("monitor_delete");
        let _end = AtTheEnd(|| scene.monitors.end_after_a_failure());
        for side in [&scene.git, &scene.ours] {
            scene.monitors.begin(&side.join(NAME), began);
            if edited {
                write(&side.join(NAME), "a.txt", "edited\n");
            }
        }
        let mut args = vec!["worktree", "remove"];
        args.extend(edited.then_some("--force"));
        let theirs = scene.git.join(NAME);
        args.push(theirs.to_str().unwrap());
        let git = scene.monitors.git(&scene.git.join("repo"), &args);

        let before = everything(&scene.ours);
        let (engine, repo) = (native(), scene.ours.join("repo"));
        let at = engine.open(&repo).unwrap();
        let answer = engine.remove_worktree_with(&at, &linked(&engine, &at), u8::from(edited));
        done(answer, &scene.ours, &before, NAME, &git);

        assert!(is_gone(&scene.ours.join(NAME)), "the folder is still there");
        assert!(is_gone(&repo.join(".git/worktrees").join(NAME)), "its registration is still there");
        assert_eq!(scene.monitors.ok(&repo, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1);
        let rest = |line: &&String| !line.starts_with(NAME) && !line.starts_with("repo/.git/worktrees/");
        let kept: Vec<_> = before.iter().filter(rest).collect();
        assert_eq!(
            everything(&scene.ours).iter().filter(rest).collect::<Vec<_>>(),
            kept,
            "more than the worktree went"
        );
        assert_eq!(engine.processes_started(), 0);
        scene.monitors.all_ended();
    });
}

#[test]
fn a_worktree_that_gits_file_monitor_watches_is_moved_whole_and_git_sees_the_next_edit() {
    each_row(&[Began::ByHand, Began::ByTheSettingsOfAnEarlierVersion], |began| {
        let scene = Scene::with_worktrees("monitor_move");
        let _end = AtTheEnd(|| scene.monitors.end_after_a_failure());
        for side in [&scene.git, &scene.ours] {
            scene.monitors.begin(&side.join(NAME), began);
        }
        // (a monitor that still looks at the old place would hide this edit from the person's Git)
        let next_edit = |side: &Path| {
            write(&side.join("moved"), "a.txt", "edited after the move\n");
            write(&side.join("moved"), "new.txt", "new\n");
            scene.monitors.ok(&side.join("moved"), &["status", "--porcelain"])
        };
        let (from, to) = (scene.git.join(NAME), scene.git.join("moved"));
        let args = ["worktree", "move", from.to_str().unwrap(), to.to_str().unwrap()];
        let git = scene.monitors.git(&scene.git.join("repo"), &args).map(|_| next_edit(&scene.git));

        let before = everything(&scene.ours);
        let (engine, repo) = (native(), scene.ours.join("repo"));
        let at = engine.open(&repo).unwrap();
        let answer = engine.move_worktree(&at, &linked(&engine, &at), &scene.ours.join("moved"));
        done(answer, &scene.ours, &before, NAME, &git);

        assert!(is_gone(&scene.ours.join(NAME)), "the old folder is still there");
        let files = |name: &str, all: &[String]| -> Vec<String> {
            all.iter().filter_map(|line| line.strip_prefix(&format!("{name}/")).map(String::from)).collect()
        };
        assert_eq!(files("moved", &everything(&scene.ours)), files(NAME, &before), "not every file came along");
        let list = scene.monitors.ok(&repo, &["worktree", "list", "--porcelain"]);
        assert!(list.contains("/ours/moved\n") && !list.contains(NAME) && !list.contains("prunable"), "{list}");
        assert_eq!(engine.processes_started(), 0);
        let seen = next_edit(&scene.ours);
        assert!(seen == " M a.txt\n?? new.txt\n" || git.as_ref() == Ok(&seen), "Git sees {seen:?}, beside it {git:?}");
        scene.monitors.all_ended();
    });
}

#[test]
fn a_submodule_that_gits_file_monitor_watches_is_removed_whole() {
    allow_folders();
    let path = format!("libraries/{NAME}");
    each_row(&[Began::ByHand, Began::ByTheSettingsOfAnEarlierVersion], |began| {
        let sandbox = Sandbox::new("monitor_submodule");
        let library = sandbox.path("library");
        repository(&library, &[("l.txt", "l\n"), ("deep/er/m.txt", "m\n"), (".gitignore", "*.log\n")]);
        let [git, ours] = ["git", "ours"].map(|side| sandbox.path(side));
        for side in [&git, &ours] {
            repository(side, &[("a.txt", "a\n")]);
            git_ok(side, &["submodule", "--quiet", "add", "--name", "first", library.to_str().unwrap(), &path]);
            git_dated_ok(side, T0 + 1, &["commit", "-q", "-m", "with a submodule"]);
            write(&side.join(&path), "deep/build.log", "ignored\n");
        }
        let folders = [&git, &ours].iter().flat_map(|side| [side.to_path_buf(), side.join(&path)]).collect();
        let git_folders = [&git, &ours].iter().map(|side| side.join(".git/modules/first")).collect();
        let monitors = Monitors::new(&sandbox.root, folders, git_folders);
        let _end = AtTheEnd(|| monitors.end_after_a_failure());
        for side in [&git, &ours] {
            monitors.begin(&side.join(&path), began);
        }
        let theirs = monitors
            .git(&git, &["submodule", "--quiet", "deinit", "--force", "--", &path])
            .and_then(|_| monitors.git(&git, &["rm", "--quiet", "--", &path]));

        let before = everything(&ours);
        let engine = native();
        let at = engine.open(&ours).unwrap();
        let lost = engine.lost_with_submodule(&at, &path).expect("what is lost with it");
        let notes = done(engine.remove_submodule(&at, &path, &lost), &ours, &before, NAME, &theirs);

        assert!(notes.is_empty(), "removed, but with something to say: {notes:?}\n  Git beside it: {theirs:?}");
        assert!(is_gone(&ours.join(&path)), "the folder is still there");
        for args in [&["ls-files", "--stage"][..], &["status", "--porcelain=v2"]] {
            assert_eq!(monitors.ok(&ours, args), monitors.ok(&git, args), "{args:?}; Git: {theirs:?}");
        }
        let left = everything(&ours.join(".git"));
        assert!(!left.iter().any(|line| line.starts_with("sgd-")), "something was left: {left:#?}");
        assert_eq!(engine.processes_started(), 0);
        monitors.all_ended();
    });
}
