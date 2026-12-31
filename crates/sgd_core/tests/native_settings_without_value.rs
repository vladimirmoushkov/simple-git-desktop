//! A setting without a value is refused with Git 2.56.1's words ("missing value for '<setting>'"), or taken as Git takes it
//! (third_party/libgit2-sys/README.md, patch 24). Each case runs in a child of this test binary, because a process has one
//! configuration context.

mod common;

use common::Sandbox;
use sgd_core::{Cancel, Git, RepositoryLocation};
use std::path::{Path, PathBuf};
use std::process::Command;

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Git with this global configuration: whether it succeeded, and what it said.
fn try_git(global: &Path, directory: &Path, args: &[&str]) -> (bool, String) {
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

fn git(global: &Path, directory: &Path, args: &[&str]) -> String {
    let (worked, said) = try_git(global, directory, args);
    assert!(worked, "git {args:?}: {said}");
    said
}

struct Case {
    sandbox: Sandbox,
    global: PathBuf,
    /// A clone of `remote`; `main` and `side` changed the same line of `a.txt`.
    work: PathBuf,
    remote: PathBuf,
    engine: Git,
}

impl Case {
    fn new() -> Case {
        let sandbox = Sandbox::new("settings_without_value");
        let root = sandbox.root.clone();
        let global = root.join("global");
        let user = "[user]\n\tname = Test Author\n\temail = test@example.invalid\n";
        std::fs::write(&global, user).unwrap();
        let (remote, work, empty) = (root.join("remote.git"), root.join("work"), root.join("nothing"));
        std::fs::create_dir_all(&empty).unwrap();
        git(&global, &root, &["init", "--quiet", "--bare", "-b", "main", &text(&remote)]);
        git(&global, &root, &["clone", "--quiet", &text(&remote), &text(&work)]);
        std::fs::write(work.join("a.txt"), "one\n").unwrap();
        git(&global, &work, &["add", "-A"]);
        git(&global, &work, &["commit", "--quiet", "-m", "first"]);
        git(&global, &work, &["switch", "--quiet", "-c", "side"]);
        std::fs::write(work.join("a.txt"), "side\n").unwrap();
        git(&global, &work, &["commit", "--quiet", "-am", "side"]);
        git(&global, &work, &["switch", "--quiet", "main"]);
        std::fs::write(work.join("a.txt"), "main\n").unwrap();
        git(&global, &work, &["commit", "--quiet", "-am", "main"]);
        git(&global, &work, &["push", "--quiet", "origin", "main", "side"]);
        let engine = common::native(vec![
            ("GIT_CONFIG_GLOBAL".to_string(), text(&global)),
            ("ProgramFiles".to_string(), text(&empty)),
            ("LOCALAPPDATA".to_string(), text(&empty)),
        ]);
        Case { sandbox, global, work, remote, engine }
    }

    fn add(file: &Path, block: &str) {
        let mut content = std::fs::read_to_string(file).unwrap();
        content.push_str(block);
        std::fs::write(file, content).unwrap();
    }

    fn in_repository(&self, block: &str) {
        Case::add(&self.work.join(".git").join("config"), block);
    }

    fn globally(&self, block: &str) {
        Case::add(&self.global, block);
    }

    fn git_refuses(&self, args: &[&str], setting: &str) {
        let (worked, said) = try_git(&self.global, &self.work, args);
        assert!(!worked && said.contains(&missing(setting)), "Git {args:?}: {worked} {said}");
    }

    fn open(&self) -> RepositoryLocation {
        self.engine.open(&self.work).expect("open")
    }

    /// The reads of an open checkout: each gives an answer.
    fn read_everything(&self) {
        let Ok(location) = self.engine.open(&self.work) else { return };
        let _ = self.engine.status(&location);
        let _ = self.engine.branches(&location);
        let _ = self.engine.history_page(&location, "HEAD", 0, 50);
        let _ = self.engine.list_submodules(&location);
        let _ = self.engine.fetch(&location, &Cancel::new(), None);
    }
}

fn missing(setting: &str) -> String {
    format!("missing value for '{setting}'")
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: anyhow::Result<T>, setting: &str) {
    let error = format!("{:#}", result.expect_err(setting));
    assert!(error.contains(&missing(setting)), "{error}");
}

fn extension(name: &str) {
    // (one engine for both: libgit2's search paths are process-wide)
    let case = Case::new();
    let plain = std::fs::read_to_string(case.work.join(".git").join("config")).unwrap();
    for version in ["", "[core]\n\trepositoryformatversion = 1\n"] {
        std::fs::write(case.work.join(".git").join("config"), &plain).unwrap();
        case.in_repository(&format!("{version}[extensions]\n\t{name}\n"));
        let setting = format!("extensions.{name}");
        case.git_refuses(&["status"], &setting);
        let target = case.sandbox.root.join(format!("copy{}", version.len()));
        let opened = case.engine.open(&case.work);
        let cloned = case.engine.clone_repository(&text(&case.work), &target, &Cancel::new(), None);
        if version.is_empty() {
            // A repository of version 0 with such an extension is refused as a whole, in words of its own.
            assert!(format!("{:#}", opened.expect_err(name)).contains(name));
        } else {
            refused(opened, &setting);
            refused(cloned, &setting);
            assert!(!target.exists(), "a refused clone left a folder");
        }
    }
}

fn run(name: &str) {
    match name {
        "extensions.objectformat" => extension("objectformat"),
        "extensions.refstorage" => extension("refstorage"),
        "merge.conflictstyle" => {
            let case = Case::new();
            case.globally("[merge]\n\tconflictstyle\n");
            case.read_everything();
            case.git_refuses(&["switch", "side"], "merge.conflictstyle");
            let location = case.open();
            // (the switch writes its files itself and does not read the style; Git stops here)
            println!(
                "switch: {:?}",
                case.engine.switch(&location, "side", None, &Cancel::new()).map_err(|e| e.to_string())
            );
            // (nothing is merged in a clone: Git's goes through, and so does ours)
            for (number, block) in ["", "[merge]\n\tconflictstyle = nonsense\n"].into_iter().enumerate() {
                case.globally(block);
                let root = &case.sandbox.root;
                let (ours, theirs) = (root.join(format!("ours{number}")), root.join(format!("git{number}")));
                git(&case.global, root, &["clone", "--quiet", &text(&case.remote), &text(&theirs)]);
                case.engine.clone_repository(&text(&case.remote), &ours, &Cancel::new(), None).expect("clone");
                assert_eq!(std::fs::read(ours.join("a.txt")).unwrap(), std::fs::read(theirs.join("a.txt")).unwrap());
            }
        }
        "merge.default" => {
            let case = Case::new();
            case.globally("[merge]\n\tdefault\n");
            case.read_everything();
            let location = case.open();
            let head = git(&case.global, &case.work, &["rev-parse", "HEAD"]).trim().to_string();
            let merged = case.engine.merge_branch(&location, "main", &head, "side", None, &Cancel::new());
            let error = format!("{:#}", merged.expect_err("merge.default"));
            assert!(error.contains("merge.default"), "{error}");
            assert_eq!(git(&case.global, &case.work, &["rev-parse", "HEAD"]).trim(), head);
        }
        "init.defaultbranch" => {
            let case = Case::new();
            case.globally("[init]\n\tdefaultbranch\n");
            // Git clones and `git init -b main` work with it, and so do ours.
            let empty = case.sandbox.root.join("empty.git");
            git(&case.global, &case.sandbox.root, &["init", "--quiet", "--bare", "-b", "main", &text(&empty)]);
            // (of an empty one only that it works: which branch it gets does not depend on this setting)
            let ours = case.sandbox.root.join("ours-empty");
            case.engine.clone_repository(&text(&empty), &ours, &Cancel::new(), None).expect("clone an empty one");
            for (number, source) in [&case.remote].into_iter().enumerate() {
                let (ours, theirs) =
                    (case.sandbox.root.join(format!("ours{number}")), case.sandbox.root.join(format!("git{number}")));
                git(&case.global, &case.sandbox.root, &["clone", "--quiet", &text(source), &text(&theirs)]);
                case.engine.clone_repository(&text(source), &ours, &Cancel::new(), None).expect("clone");
                let head = |folder: &Path| std::fs::read_to_string(folder.join(".git").join("HEAD")).unwrap();
                assert_eq!(head(&ours), head(&theirs), "{number}");
            }
            let fresh = case.sandbox.root.join("fresh");
            std::fs::create_dir(&fresh).unwrap();
            case.engine.initialize(&fresh).expect("initialize");
        }
        "url.x.insteadof" | "url.x.pushinsteadof" => {
            let case = Case::new();
            let key = name.rsplit('.').next().unwrap();
            case.in_repository(&format!("[url \"x\"]\n\t{key}\n"));
            case.git_refuses(&["ls-remote", "origin"], name);
            case.read_everything();
            let location = case.open();
            refused(case.engine.fetch(&location, &Cancel::new(), None), name);
        }
        "remote.origin.fetch" => {
            let case = Case::new();
            case.in_repository("[remote \"origin\"]\n\tfetch\n");
            case.git_refuses(&["fetch", "origin"], name);
            case.read_everything();
            let location = case.open();
            refused(case.engine.fetch(&location, &Cancel::new(), None), name);
        }
        "submodule.m.path" | "submodule.m.url" => {
            let case = Case::new();
            let key = name.rsplit('.').next().unwrap();
            std::fs::write(case.work.join(".gitmodules"), format!("[submodule \"m\"]\n\t{key}\n")).unwrap();
            git(&case.global, &case.work, &["add", ".gitmodules"]);
            let link = format!("160000,{},m", git(&case.global, &case.work, &["rev-parse", "HEAD"]).trim());
            git(&case.global, &case.work, &["update-index", "--add", "--cacheinfo", &link]);
            std::fs::create_dir(case.work.join("m")).unwrap();
            case.git_refuses(&["status"], name);
            case.read_everything();
            let location = case.open();
            let status = case.engine.status(&location);
            println!("{name}: status {:?}", status.as_ref().map(|status| status.changes.len()));
        }
        other => panic!("{other}"),
    }
}

const CASES: &[&str] = &[
    "extensions.objectformat",
    "extensions.refstorage",
    "merge.conflictstyle",
    "merge.default",
    "init.defaultbranch",
    "url.x.insteadof",
    "url.x.pushinsteadof",
    "remote.origin.fetch",
    "submodule.m.path",
    "submodule.m.url",
];

#[test]
fn settings_case_runner() {
    let Ok(case) = std::env::var("SGD_SETTINGS_CASE") else { return };
    run(&case);
    println!("CASE DONE");
}

#[test]
fn a_setting_without_a_value_is_refused_or_taken_as_git_takes_it() {
    let mut failures = Vec::new();
    for case in CASES {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["settings_case_runner", "--exact", "--nocapture", "--test-threads=1"])
            .env("SGD_SETTINGS_CASE", case)
            .output()
            .expect("start the child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() || !stdout.contains("CASE DONE") {
            let stderr = String::from_utf8_lossy(&output.stderr);
            failures.push(format!("{case}: {}\n{stdout}{stderr}", output.status));
        }
    }
    assert!(failures.is_empty(), "{} of {} cases failed:\n{}", failures.len(), CASES.len(), failures.join("\n"));
}
