//! Entries of `.gitmodules` without a value, or otherwise incomplete: each gives an answer. Where Git works with such a
//! repository so does the app, and where Git stops the app says what is wrong. Each case runs in a child of this test
//! binary.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};
use std::process::Command;

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn git(global: &Path, directory: &Path, args: &[&str]) -> (bool, String) {
    let output = common::command()
        .current_dir(directory)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", global)
        .env("LC_ALL", "C")
        .output()
        .expect("run Git");
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.success(), said)
}

fn ok(global: &Path, directory: &Path, args: &[&str]) -> String {
    let (worked, said) = git(global, directory, args);
    assert!(worked, "git {args:?}: {said}");
    said
}

struct Case {
    sandbox: Sandbox,
    global: PathBuf,
    /// Has the submodule `good`. `main`: the broken `.gitmodules` is committed; `clean`: without it; `other`: a
    /// branch from `clean` with a change of its own.
    work: PathBuf,
    engine: Git,
}

impl Case {
    fn new(broken: &[u8]) -> Case {
        let sandbox = Sandbox::new("gitmodules_entries");
        let root = sandbox.root.clone();
        let global = root.join("global");
        let settings =
            "[user]\n\tname = Test Author\n\temail = test@example.invalid\n[protocol \"file\"]\n\tallow = always\n";
        std::fs::write(&global, settings).unwrap();
        let (library, work, empty) = (root.join("library"), root.join("work"), root.join("nothing"));
        std::fs::create_dir_all(&empty).unwrap();
        ok(&global, &root, &["init", "--quiet", "-b", "main", &text(&library)]);
        std::fs::write(library.join("l.txt"), "library\n").unwrap();
        ok(&global, &library, &["add", "-A"]);
        ok(&global, &library, &["commit", "--quiet", "-m", "library"]);
        ok(&global, &root, &["init", "--quiet", "-b", "main", &text(&work)]);
        std::fs::write(work.join("a.txt"), "one\n").unwrap();
        ok(&global, &work, &["submodule", "add", "--quiet", &text(&library), "good"]);
        ok(&global, &work, &["add", "-A"]);
        ok(&global, &work, &["commit", "--quiet", "-m", "first"]);
        ok(&global, &work, &["branch", "clean"]);
        ok(&global, &work, &["switch", "--quiet", "-c", "other"]);
        std::fs::write(work.join("other.txt"), "other\n").unwrap();
        ok(&global, &work, &["add", "-A"]);
        ok(&global, &work, &["commit", "--quiet", "-m", "other"]);
        ok(&global, &work, &["switch", "--quiet", "main"]);
        let mut modules = std::fs::read(work.join(".gitmodules")).unwrap();
        modules.extend_from_slice(broken);
        std::fs::write(work.join(".gitmodules"), modules).unwrap();
        ok(&global, &work, &["commit", "--quiet", "-am", "broken"]);
        let engine = common::native(vec![
            ("GIT_CONFIG_GLOBAL".to_string(), text(&global)),
            ("ProgramFiles".to_string(), text(&empty)),
            ("LOCALAPPDATA".to_string(), text(&empty)),
        ]);
        Case { sandbox, global, work, engine }
    }

    fn head(&self, folder: &Path) -> String {
        ok(&self.global, folder, &["rev-parse", "HEAD^{tree}"])
    }
}

fn said<T>(result: anyhow::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_string(),
        Err(error) => format!("{error:#}"),
    }
}

/// What the app answers, and whether Git works, for every way this `.gitmodules` is read. Prints one line each.
fn every_way(case: &Case) {
    let (engine, global, work) = (&case.engine, &case.global, &case.work);
    let line = |what: &str, git: bool, ours: String| {
        println!("WAY {what}: git={} ours={}", if git { "ok" } else { "stops" }, ours.replace('\n', " "));
    };
    let location = engine.open(work).expect("open");
    line(
        "history",
        self::git(global, work, &["log", "--oneline"]).0,
        said(engine.history_page(&location, "HEAD", 0, 50)),
    );
    line("branches", self::git(global, work, &["branch"]).0, said(engine.branches(&location)));
    let status = engine.status_or_refusal(&location).map(|status| status.refused.clone());
    let status = match status {
        Ok(None) => "ok".to_string(),
        Ok(Some(refusal)) => refusal,
        Err(error) => format!("{error:#}"),
    };
    line("status", self::git(global, work, &["status"]).0, status);
    let list = engine.list_submodules(&location).map(|list| list.len());
    line("submodule list", self::git(global, work, &["submodule", "status"]).0, format!("{list:?}"));

    let copy = case.sandbox.root.join("copy");
    let cloned = engine.clone_repository(&text(work), &copy, &Cancel::new(), None);
    line("clone", true, said(cloned.as_ref().map(|_| ()).map_err(|error| anyhow::anyhow!("{error:#}"))));
    if let Ok(copy_location) = cloned {
        let twin = case.sandbox.root.join("twin");
        ok(global, &case.sandbox.root, &["clone", "--quiet", &text(work), &text(&twin)]);
        assert_eq!(case.head(&copy), case.head(&twin), "the clone");
        let paths = vec!["good".to_string()];
        let ours = engine.initialize_submodules(&copy_location, &paths, None, &Cancel::new());
        line("clone's submodules", self::git(global, &twin, &["submodule", "update", "--init", "good"]).0, said(ours));
    }

    line("switch away", true, said(engine.switch(&location, "clean", None, &Cancel::new())));
    ok(global, work, &["checkout", "--quiet", "-f", "clean"]);
    line("switch to it", true, said(engine.switch(&location, "main", None, &Cancel::new())));
    ok(global, work, &["checkout", "--quiet", "-f", "other"]);
    let id = |name: &str| ok(global, work, &["rev-parse", name]).trim().to_string();
    let merged = engine.merge_branch(&location, "other", &id("HEAD"), "main", None, &Cancel::new());
    line("merge that brings it", true, said(merged));
    ok(global, work, &["checkout", "--quiet", "-f", "main"]);
    let _ = self::git(global, work, &["remote", "add", "origin", &text(&case.sandbox.root.join("library"))]);
    line(
        "fetch",
        self::git(global, work, &["fetch", "--quiet", "origin"]).0,
        said(engine.fetch(&location, &Cancel::new(), None)),
    );
}

/// An untracked repository inside the working folder, beside the broken file: the library looks it up in
/// `.gitmodules`.
fn nested(case: &Case) {
    let folder = case.work.join("nested");
    ok(&case.global, &case.work, &["init", "--quiet", &text(&folder)]);
    std::fs::write(folder.join("f"), "f\n").unwrap();
}

const KEYS: &[&str] = &["path", "url", "branch", "update", "ignore", "fetchRecurseSubmodules"];

fn broken(name: &str) -> Vec<u8> {
    match name {
        "row 1" => [b"[submodule \"bad\"]\n\tpath = ".as_slice(), &vec![b'p'; 2 << 20], b"\n"].concat(),
        "row 2" => b"[submodule \"bad\"]\n\tpath = a\0b\n\turl = c\0d\n".to_vec(),
        "many" => (0..5000)
            .flat_map(|n| format!("[submodule \"m{n}\"]\n\tpath = m{n}\n\turl = ../m{n}\n").into_bytes())
            .collect(),
        key => format!("[submodule \"bad\"]\n\t{key}\n").into_bytes(),
    }
}

#[test]
fn gitmodules_case_runner() {
    let Ok(name) = std::env::var("SGD_GITMODULES_CASE") else { return };
    let (name, with_nested) = match name.strip_suffix(" nested") {
        Some(name) => (name, true),
        None => (name.as_str(), false),
    };
    let case = Case::new(&broken(name));
    if with_nested {
        nested(&case);
    }
    every_way(&case);
    println!("CASE DONE");
}

#[test]
fn every_entry_of_gitmodules_gives_an_answer() {
    let mut cases: Vec<String> = KEYS.iter().map(|key| key.to_string()).collect();
    cases.extend(["path nested", "url nested"].map(String::from));
    cases.extend(["row 1", "row 2", "many"].map(String::from));
    let mut failures = Vec::new();
    for case in &cases {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["gitmodules_case_runner", "--exact", "--nocapture", "--test-threads=1"])
            .env("SGD_GITMODULES_CASE", case)
            .output()
            .expect("start the child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        for way in stdout.lines().filter_map(|line| line.find("WAY ").map(|at| &line[at..])) {
            println!("{case} | {}", way.chars().take(220).collect::<String>());
        }
        if !output.status.success() || !stdout.contains("CASE DONE") {
            let stderr = String::from_utf8_lossy(&output.stderr);
            failures.push(format!("{case}: {}\n{}", output.status, stderr.chars().take(600).collect::<String>()));
        }
    }
    assert!(failures.is_empty(), "{} of {} cases failed:\n{}", failures.len(), cases.len(), failures.join("\n"));
}

#[test]
fn changed_submodule_runner() {
    if std::env::var("SGD_CHANGED_SUBMODULE").is_err() {
        return;
    }
    let case = Case::new(b"\n");
    std::fs::write(case.work.join("good").join("l.txt"), "changed inside\n").unwrap();
    // (asked of libgit2: the app's status leaves what is inside a submodule to a second look)
    let repository = git2::Repository::open(&case.work).expect("open");
    let found = repository.submodule_status("good", git2::SubmoduleIgnore::None).expect("status");
    assert!(found.contains(git2::SubmoduleStatus::WD_WD_MODIFIED), "{found:?}");
    println!("CASE DONE");
}

/// Some file systems give no number for a folder (0), or the same one for every folder (1).
#[test]
fn a_submodules_changes_are_shown_where_folders_have_no_numbers_of_their_own() {
    for numbers in [None, Some("0"), Some("1")] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["changed_submodule_runner", "--exact", "--nocapture", "--test-threads=1"]);
        child.env("SGD_CHANGED_SUBMODULE", "1");
        if let Some(numbers) = numbers {
            child.env("SIMPLE_GIT_DESKTOP_TEST_FOLDER_NUMBERS", numbers);
        }
        let output = child.output().expect("start the child");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && said.contains("CASE DONE"), "{numbers:?}: {said}");
    }
}
