//! Each setting that libgit2 or this engine asks for, without a value, one after the other, with every kind of operation: each gives
//! an answer (third_party/libgit2-sys/README.md, patch 24), and staging, a commit and a clone go through or are refused as
//! with Git. Each setting runs in a child of this test binary, beside Git with the same setting.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, Change};
use std::path::{Path, PathBuf};
use std::process::Command;

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn try_git(global: &Path, directory: &Path, args: &[&str]) -> Result<String, String> {
    let output = common::command()
        .current_dir(directory)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", global)
        .env("LC_ALL", "C")
        .output()
        .expect("run Git");
    match output.status.success() {
        true => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
        false => Err(String::from_utf8_lossy(&output.stderr).into_owned()),
    }
}

fn git(global: &Path, directory: &Path, args: &[&str]) -> String {
    try_git(global, directory, args).unwrap_or_else(|said| panic!("git {args:?}: {said}"))
}

fn add(file: &Path, block: &str) {
    let before = std::fs::read_to_string(file).unwrap_or_default();
    std::fs::write(file, before + block).unwrap();
}

/// The global configuration, a repository to clone and a checkout with the submodule `m`, the branches `main`, `side` and `new`,
/// and an edit of `b.txt`.
fn make(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    std::fs::create_dir_all(root).unwrap();
    let (global, remote, work) = (root.join("global"), root.join("remote.git"), root.join("work"));
    std::fs::write(
        &global,
        "[user]\n\tname = Test Author\n\temail = test@example.invalid\n[protocol \"file\"]\n\tallow = always\n",
    )
    .unwrap();
    let g = |d: &Path, a: &[&str]| git(&global, d, a);
    g(root, &["init", "-q", "--bare", "-b", "main", &text(&remote)]);
    g(root, &["init", "-q", "-b", "main", "inner"]);
    let inner = root.join("inner");
    std::fs::write(inner.join("i.txt"), "i\n").unwrap();
    g(&inner, &["add", "-A"]);
    g(&inner, &["commit", "-q", "-m", "inner"]);
    g(root, &["clone", "-q", &text(&remote), &text(&work)]);
    std::fs::write(work.join("a.txt"), "one\n").unwrap();
    std::fs::write(work.join("b.txt"), "b\n").unwrap();
    std::fs::write(work.join("d.txt"), "d\n").unwrap();
    g(&work, &["submodule", "--quiet", "add", "--name", "m", &text(&inner), "m"]);
    g(&work, &["add", "-A"]);
    g(&work, &["commit", "-q", "-m", "first"]);
    g(&work, &["switch", "-q", "-c", "side"]);
    std::fs::write(work.join("a.txt"), "side\n").unwrap();
    g(&work, &["commit", "-q", "-am", "side"]);
    g(&work, &["switch", "-q", "main"]);
    std::fs::write(work.join("d.txt"), "main\n").unwrap();
    g(&work, &["commit", "-q", "-am", "main"]);
    g(&work, &["push", "-q", "-u", "origin", "main", "side"]);
    g(&work, &["branch", "new", "side"]);
    std::fs::write(work.join("b.txt"), "edited\n").unwrap();
    (global, remote, work)
}

/// Those of the checkout's configuration, of the global one and of `.gitmodules`.
const LOCAL: &[&str] = &[
    "merge.conflictstyle",
    "merge.default",
    "merge.renames",
    "diff.renames",
    "diff.algorithm",
    "core.hookspath",
    "core.autocrlf",
    "core.eol",
    "core.commentchar",
    "core.excludesfile",
    "core.attributesfile",
    "core.checkstat",
    "commit.cleanup",
    "commit.gpgsign",
    "gpg.format",
    "gpg.program",
    "user.signingkey",
    "push.default",
    "pull.rebase",
    "fetch.recursesubmodules",
    "http.proxy",
    "credential.helper",
    "status.submodulesummary",
    "diff.ignoresubmodules",
    "index.version",
    "url.x.insteadof",
    "url.x.pushinsteadof",
    "remote.origin.url",
    "remote.origin.fetch",
    "remote.origin.push",
    "remote.origin.pushurl",
    "remote.origin.tagopt",
    "remote.origin.promisor",
    "remote.origin.prune",
    "remote.origin.mirror",
    "remote.other.url",
    "remote.other.fetch",
    "remote.other.push",
    "branch.main.remote",
    "branch.main.merge",
    "branch.main.rebase",
    "branch.main.pushremote",
    "submodule.m.url",
    "submodule.m.update",
    "submodule.m.ignore",
    "submodule.m.active",
    "submodule.m.fetchrecursesubmodules",
    "extensions.objectformat",
    "extensions.refstorage",
];
const GLOBAL: &[&str] =
    &["merge.conflictstyle", "merge.default", "init.defaultbranch", "url.x.insteadof", "core.hookspath"];
const MODULES: &[&str] = &["path", "url", "branch", "update", "ignore", "fetchrecursesubmodules"];

/// Where Git stops at a setting that decides nothing for the operation, and this engine goes on. (The repository is opened and
/// shown whatever a setting says that only one operation needs.)
const GOES_ON: &[(&str, &[&str])] = &[
    ("local core.attributesfile", &["open"]),
    ("local core.checkstat", &["open", "stage", "commit"]),
    ("local core.commentchar", &["open", "stage"]),
    ("local core.excludesfile", &["open", "stage", "commit"]),
    ("local diff.algorithm", &["commit"]),
    ("local diff.ignoresubmodules", &["commit"]),
    ("local index.version", &["open", "stage", "commit"]),
    ("local push.default", &["open", "stage", "commit"]),
];

fn block(name: &str) -> String {
    let (section, key) = name.rsplit_once('.').unwrap();
    match section.split_once('.') {
        Some((section, middle)) => format!("[{section} \"{middle}\"]\n\t{key}\n"),
        None => format!("[{section}]\n\t{key}\n"),
    }
}

fn set(case: &str, global: &Path, work: &Path) {
    match case.split_once(' ').unwrap() {
        ("local", name) => {
            if name.starts_with("extensions.") {
                add(&work.join(".git/config"), "[core]\n\trepositoryformatversion = 1\n");
            }
            add(&work.join(".git/config"), &block(name))
        }
        ("global", name) => add(global, &block(name)),
        ("modules", key) => add(&work.join(".gitmodules"), &block(&format!("submodule.m.{key}"))),
        other => panic!("{other:?}"),
    }
}

fn run(case: &str) {
    let sandbox = Sandbox::new("settings_as_git");
    let (theirs, ours) = (sandbox.root.join("theirs"), sandbox.root.join("ours"));
    let ((git_global, git_remote, git_work), (global, remote, work)) = (make(&theirs), make(&ours));
    let engine = || common::native(vec![("GIT_CONFIG_GLOBAL".to_string(), text(&global))]);
    // (Git's own status can stop at the setting: what is staged is known from before)
    let before = engine();
    let known: Vec<Change> = before.status(&before.open(&work).unwrap()).unwrap().changes;
    assert_eq!(known.len(), 1, "{known:?}");
    set(case, &git_global, &git_work);
    set(case, &global, &work);
    let (engine, cancel) = (engine(), Cancel::new());
    let goes_on = std::cell::RefCell::new(Vec::new());
    let same = |what: &'static str, git: Result<String, String>, ours: anyhow::Result<()>| {
        println!("{case}, {what}: git {git:?}, ours {ours:?}");
        assert!(ours.is_ok() || git.is_err(), "{what}: Git goes through, ours {ours:?}");
        if git.is_err() && ours.is_ok() {
            goes_on.borrow_mut().push(what);
        }
    };
    let copied = |at: &Path| at.join("copy/a.txt").is_file();
    let cloned = engine.clone_repository(&text(&remote), &ours.join("copy"), &cancel, None);
    same("clone", try_git(&git_global, &theirs, &["clone", "-q", &text(&git_remote), "copy"]), cloned.map(drop));
    assert!(copied(&ours) || !copied(&theirs));
    let opened = engine.open(&work);
    let there = opened.as_ref().map(drop).map_err(|error| anyhow::anyhow!("{error:#}"));
    same("open", try_git(&git_global, &git_work, &["rev-parse", "HEAD"]), there);
    let Ok(location) = opened else {
        assert!(goes_on.borrow().is_empty());
        return;
    };
    // (these need not answer as Git does: they have to answer)
    let status = engine.status(&location).map(|status| status.changes.len());
    println!("{status:?}");
    // (without the status nothing can be chosen to be staged or committed: its error is what a person sees at all three)
    if let Some(key) = case.strip_prefix("modules ").filter(|key| *key != "fetchrecursesubmodules") {
        assert!(try_git(&git_global, &git_work, &["status"]).is_err());
        let said = format!("{:#}", status.unwrap_err());
        let reason = format!("the file .gitmodules has a setting without a value: submodule.m.{key}");
        assert!(said.contains(&reason), "{said}");
    }
    println!("{:?}", engine.branches(&location).map(|branches| branches.len()));
    println!("{:?}", engine.history_page(&location, "HEAD", 0, 50).map(drop));
    println!("{:?}", engine.list_submodules(&location).map(drop));
    same("stage", try_git(&git_global, &git_work, &["add", "b.txt"]), engine.stage(&location, &known));
    same(
        "commit",
        try_git(&git_global, &git_work, &["commit", "-q", "-m", "x"]),
        engine.commit(&location, "x", None, None, &cancel).map(drop),
    );
    let committed = |at: &Path| {
        let found = git2::Repository::open(at).and_then(|repository| {
            let tree = repository.head()?.peel_to_tree()?;
            Ok(tree.get_path(Path::new("b.txt"))?.id())
        });
        found.map_err(|error| error.message().to_string())
    };
    let expected = GOES_ON.iter().find(|(name, _)| *name == case).map_or(&[][..], |(_, operations)| operations);
    assert_eq!(*goes_on.borrow(), expected, "where Git stops and this engine goes on");
    if !expected.contains(&"commit")
        && let (Ok(git), Ok(ours)) = (committed(&git_work), committed(&work))
    {
        assert_eq!(git, ours, "the committed file");
    }
    println!("{:?}", engine.fetch(&location, &cancel, None).map(drop));
    println!("{:?}", engine.push(&location, "new", Some("origin"), None).map(drop));
    println!("{:?}", engine.switch(&location, "side", None, &cancel).map(drop));
    println!("{:?}", engine.switch(&location, "main", None, &cancel).map(drop));
    let head = std::fs::read_to_string(work.join(".git/refs/heads/main")).unwrap();
    println!("{:?}", engine.merge_branch(&location, "main", head.trim(), "side", None, &cancel).map(drop));
    println!("{:?}", engine.add_worktree(&location, &ours.join("tree"), "side", None, None, &cancel).map(drop));
    println!("{:?}", engine.delete_branch(&location, "new").map(drop));
    let fresh = ours.join("fresh");
    std::fs::create_dir(&fresh).unwrap();
    println!("{:?}", engine.initialize(&fresh).map(drop));
}

#[test]
fn one_setting_runner() {
    let Ok(case) = std::env::var("SGD_SETTINGS_CASE") else { return };
    run(&case);
    println!("CASE DONE");
}

#[test]
fn settings_without_a_value_are_answered_as_git_answers_them() {
    let of = |file: &str, names: &[&str]| names.iter().map(|name| format!("{file} {name}")).collect::<Vec<_>>();
    let cases = [of("local", LOCAL), of("global", GLOBAL), of("modules", MODULES)].concat();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failures = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let output = Command::new(std::env::current_exe().unwrap())
                        .args(["one_setting_runner", "--exact", "--nocapture", "--test-threads=1"])
                        .env("SGD_SETTINGS_CASE", case)
                        .output()
                        .expect("start the child");
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    if !output.status.success() || !stdout.contains("CASE DONE") {
                        let stderr = String::from_utf8_lossy(&output.stderr);
                        failures.lock().unwrap().push(format!("{case}: {}\n{stdout}{stderr}", output.status));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{} of {} settings:\n{}", failures.len(), cases.len(), failures.join("\n"));
}
