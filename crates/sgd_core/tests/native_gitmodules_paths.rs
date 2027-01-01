//! Which paths and folders of submodules are entered, and how deep: every operation gives an answer. Each case runs in a
//! child of this test binary.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, Change, Git, SubmoduleCheckout};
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
    work: PathBuf,
    engine: Git,
}

impl Case {
    fn new() -> Case {
        let sandbox = Sandbox::new("gitmodules_paths");
        let root = sandbox.root.clone();
        let global = root.join("global");
        let settings = "[user]\n\tname = Test Author\n\temail = test@example.invalid\n\
                        [protocol \"file\"]\n\tallow = always\n[advice]\n\taddEmbeddedRepo = false\n";
        std::fs::write(&global, settings).unwrap();
        let (work, empty) = (root.join("work"), root.join("nothing"));
        std::fs::create_dir_all(&empty).unwrap();
        let engine = common::native(vec![
            ("GIT_CONFIG_GLOBAL".to_string(), text(&global)),
            ("ProgramFiles".to_string(), text(&empty)),
            ("LOCALAPPDATA".to_string(), text(&empty)),
        ]);
        Case { sandbox, global, work, engine }
    }

    /// A repository with a commit that holds `f`.
    fn repository(&self, folder: &Path) {
        std::fs::create_dir_all(folder).unwrap();
        ok(&self.global, folder, &["init", "--quiet", "-b", "main"]);
        std::fs::write(folder.join("f"), "f\n").unwrap();
        self.commit(folder, &["f"]);
    }

    fn commit(&self, folder: &Path, paths: &[&str]) {
        ok(&self.global, folder, &[&["add", "--"], paths].concat());
        ok(&self.global, folder, &["commit", "--quiet", "-m", "next"]);
    }

    /// Records a submodule at `path` of `folder` without one being there.
    fn gitlink(&self, folder: &Path, path: &str) {
        let head = ok(&self.global, folder, &["rev-parse", "HEAD"]);
        let entry = format!("160000,{},{path}", head.trim());
        ok(&self.global, folder, &["update-index", "--add", "--cacheinfo", &entry]);
        ok(&self.global, folder, &["commit", "--quiet", "-m", "record"]);
    }
}

fn said<T>(result: anyhow::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_string(),
        Err(error) => format!("{error:#}"),
    }
}

/// What the app answers, and whether Git works. Prints one line each.
fn every_way(case: &Case, submodule: &str) {
    let (engine, global, work) = (&case.engine, &case.global, &case.work);
    let line = |what: &str, git: bool, ours: String| {
        println!("WAY {what}: git={} ours={}", if git { "ok" } else { "stops" }, ours.replace('\n', " "));
    };
    let location = engine.open(work).expect("open");
    let status = engine.status_or_refusal(&location);
    let status = match status {
        Ok(status) => status.refused.clone().unwrap_or_else(|| {
            let paths: Vec<&str> = status.changes.iter().map(|change| change.path.as_str()).collect();
            format!("changes {paths:?}")
        }),
        Err(error) => format!("{error:#}"),
    };
    line("status", self::git(global, work, &["status"]).0, status);
    // (what changed inside the submodule is a question of its own)
    let checkout = SubmoduleCheckout {
        path: submodule.to_string(),
        directory: work.join(submodule),
        git_directory: work.join(submodule).join(".git"),
        stamp: String::new(),
    };
    let inside = engine.count_changes_inside(&checkout, 10, &Cancel::new());
    let inside = inside.map_or_else(|error| format!("{error:#}"), |count| format!("{count} inside"));
    line("inside", self::git(global, work, &["status", "--porcelain"]).0, inside);
    let list = engine.list_submodules(&location).map(|list| list.len());
    line("submodule list", self::git(global, work, &["submodule", "status"]).0, format!("{list:?}"));
    line("history's files", true, said(engine.commit_files(&location, "HEAD", None)));
    line("fetch", true, said(engine.fetch(&location, &Cancel::new(), None)));
    let copy = case.sandbox.root.join("copy");
    line("clone", true, said(engine.clone_repository(&text(work), &copy, &Cancel::new(), None)));
    // (before the stage: staging a link takes the submodule out of the index)
    let paths = vec![submodule.to_string()];
    line("update", true, said(engine.initialize_submodules(&location, &paths, None, &Cancel::new())));
    line("sync", true, said(engine.sync_submodule_url(&location, submodule)));
    let change = Change {
        path: submodule.to_string(),
        old_path: None,
        index_code: '.',
        worktree_code: 'M',
        is_untracked: false,
        is_unmerged: false,
        is_submodule: true,
        changed_inside: false,
        commit_moved: true,
        head_object: None,
        index_object: None,
    };
    line("stage", true, said(engine.stage(&location, std::slice::from_ref(&change))));
    line("switch away", true, said(engine.switch(&location, "clean", None, &Cancel::new())));
    line("switch back", true, said(engine.switch(&location, "main", None, &Cancel::new())));
}

const PATHS: &[&str] =
    &["", "/", "//", ".", "./", "m/..", "..", "../work", "/m", "m/", "m//", "./m", ".git", ".GIT", "m/../.."];

/// A recorded submodule `m`, an empty folder, and `.gitmodules` giving it this `path`.
fn odd_path(case: &Case, path: &str) {
    case.repository(&case.work);
    ok(&case.global, &case.work, &["branch", "clean"]);
    let modules = format!("[submodule \"m\"]\n\tpath = {path}\n\turl = ../library\n");
    std::fs::write(case.work.join(".gitmodules"), modules).unwrap();
    case.commit(&case.work, &[".gitmodules"]);
    case.gitlink(&case.work, "m");
    std::fs::create_dir(case.work.join("m")).unwrap();
}

/// Links in the places of recorded submodules.
#[cfg(unix)]
fn links(case: &Case, how: &str) {
    use std::os::unix::fs::symlink;
    let work = &case.work;
    case.repository(work);
    ok(&case.global, work, &["branch", "clean"]);
    let declare = |folder: &Path| {
        let modules = "[submodule \"m\"]\n\tpath = m\n\turl = ../m\n";
        std::fs::write(folder.join(".gitmodules"), modules).unwrap();
        case.commit(folder, &[".gitmodules"]);
    };
    let record = |folder: &Path, at: &Path| {
        let head = ok(&case.global, at, &["rev-parse", "HEAD"]);
        let entry = format!("160000,{},m", head.trim());
        ok(&case.global, folder, &["update-index", "--add", "--cacheinfo", &entry]);
        ok(&case.global, folder, &["config", "submodule.m.url", &text(at)]);
    };
    match how {
        "1" => {
            declare(work);
            record(work, work);
            symlink(".", work.join("m")).unwrap();
        }
        "2" => {
            let inner = work.join("p");
            case.repository(&inner);
            declare(&inner);
            case.commit(work, &["p"]);
            record(&inner, work);
            symlink("..", inner.join("m")).unwrap();
        }
        "3" => {
            let other = case.sandbox.root.join("other");
            case.repository(&other);
            declare(&other);
            declare(work);
            record(&other, work);
            symlink("../work", other.join("m")).unwrap();
            record(work, &other);
            symlink("../other", work.join("m")).unwrap();
        }
        _ => unreachable!(),
    }
}

#[cfg(unix)]
const LEVELS: usize = 200;

/// Submodules inside submodules, the innermost with a change.
#[cfg(unix)]
fn deep(case: &Case) {
    let at = |level: usize| (0..level).fold(case.work.clone(), |folder, _| folder.join("s"));
    for level in (0..=LEVELS).rev() {
        case.repository(&at(level));
        if level < LEVELS {
            let modules = "[submodule \"s\"]\n\tpath = s\n\turl = ./s\n";
            std::fs::write(at(level).join(".gitmodules"), modules).unwrap();
            case.commit(&at(level), &["s", ".gitmodules"]);
        }
    }
    ok(&case.global, &case.work, &["branch", "clean"]);
    std::fs::write(at(LEVELS).join("f"), "changed\n").unwrap();
}

#[test]
fn paths_case_runner() {
    let Ok(name) = std::env::var("SGD_PATHS_CASE") else { return };
    let case = Case::new();
    let submodule = match name.split_once(':') {
        Some(("path", path)) => {
            odd_path(&case, path);
            "m"
        }
        #[cfg(unix)]
        Some(("link", how)) => {
            links(&case, how);
            if how == "2" { "p" } else { "m" }
        }
        #[cfg(unix)]
        _ => {
            deep(&case);
            "s"
        }
        #[cfg(not(unix))]
        _ => return,
    };
    every_way(&case, submodule);
    println!("CASE DONE");
}

#[test]
fn every_path_and_every_depth_gives_an_answer() {
    let mut cases: Vec<String> = PATHS.iter().map(|path| format!("path:{path}")).collect();
    if cfg!(unix) {
        cases.extend(["link:1", "link:2", "link:3", "deep"].map(String::from));
    }
    let mut failures = Vec::new();
    for case in &cases {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["paths_case_runner", "--exact", "--nocapture", "--test-threads=1"])
            .env("SGD_PATHS_CASE", case)
            .output()
            .expect("start the child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        for way in stdout.lines().filter_map(|line| line.find("WAY ").map(|at| &line[at..])) {
            println!("{case} | {}", way.chars().take(220).collect::<String>());
        }
        if !output.status.success() || !stdout.contains("CASE DONE") {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let told: String = stderr.chars().take(400).collect();
            failures.push(format!("{case}: {}\n{told}", output.status));
        }
        // What is too deep to be read is said, not passed over.
        if case == "deep" {
            let inside = stdout.lines().find(|line| line.contains("WAY inside:")).unwrap_or_default();
            assert!(inside.contains("nested more than") || inside.contains("1 inside"), "{inside}");
        }
    }
    assert!(failures.is_empty(), "{} of {} cases failed:\n{}", failures.len(), cases.len(), failures.join("\n"));
}
