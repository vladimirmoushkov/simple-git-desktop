//! A setting written without a value (a name alone on its line) is yes to Git, and for a name Git does not know it is
//! nothing at all. A repository that has one, in its own configuration, in the global one or in an included file, opens
//! and works: open, status, refresh, History, commit and fetch give what the installed Git gives for a twin of the same
//! repository. Each case runs in a child of this test binary, because a process has one configuration context.
//!
//! (`native_null_values.rs` is about the settings libgit2 itself cannot take without a value.)

mod common;

use common::Sandbox;
use sgd_core::{Cancel, Git, WatchJournal};
use std::path::{Path, PathBuf};
use std::process::Command;

/// (case, the section, the line). The settings Git knows here are booleans it reads at every status and fetch.
const SETTINGS: &[(&str, &str, &str)] = &[
    ("filemode", "[core]", "filemode"),
    ("prune", "[fetch]", "prune"),
    ("unknown", "[nobody]", "knows"),
    // the other yes-or-no settings that staging reads
    ("autocrlf", "[core]", "autocrlf"),
    ("safecrlf", "[core]", "safecrlf"),
    ("symlinks", "[core]", "symlinks"),
    ("ignorecase", "[core]", "ignorecase"),
];
/// The settings tried in all three places; the rest in the repository's own file.
const EVERYWHERE: usize = 3;
const PLACES: [&str; 3] = ["repository", "global", "included"];

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Git as a person has it with this global configuration.
fn git(global: &Path, directory: &Path, args: &[&str]) -> String {
    let output = common::command()
        .current_dir(directory)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", global)
        .env("LC_ALL", "C")
        .output()
        .expect("run Git");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// `<root>/work`, a clone of `<root>/remote.git`, which has moved on since: one commit more and one branch less. The
/// setting is in `place`; `<root>/global` is the global configuration.
fn build(root: &Path, setting: &str, place: &str) -> PathBuf {
    let (_, section, line) = SETTINGS.iter().find(|(name, ..)| *name == setting).unwrap();
    let block = format!("{section}\n\t{line}\n");
    let global = root.join("global");
    let user = "[user]\n\tname = Test Author\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n";
    std::fs::write(&global, user).unwrap();
    let (remote, seed, work) = (root.join("remote.git"), root.join("seed"), root.join("work"));
    git(&global, root, &["init", "--quiet", "--bare", &text(&remote)]);
    git(&global, root, &["clone", "--quiet", &text(&remote), &text(&seed)]);
    for name in ["a.txt", "b.txt", "run.sh"] {
        std::fs::write(seed.join(name), "one\n").unwrap();
    }
    git(&global, &seed, &["add", "-A"]);
    git(&global, &seed, &["commit", "--quiet", "-m", "first"]);
    git(&global, &seed, &["branch", "gone"]);
    git(&global, &seed, &["push", "--quiet", "origin", "main", "gone"]);
    git(&global, root, &["clone", "--quiet", &text(&remote), &text(&work)]);
    std::fs::write(seed.join("remote.txt"), "from the remote\n").unwrap();
    git(&global, &seed, &["add", "-A"]);
    git(&global, &seed, &["commit", "--quiet", "-m", "second"]);
    git(&global, &seed, &["push", "--quiet", "origin", "main", ":gone"]);

    let config_path = work.join(".git").join("config");
    let mut config = std::fs::read_to_string(&config_path).unwrap();
    // `git init` writes some of these into the repository's own file, which would cover the setting under test.
    let written = format!("{line} =");
    config = config.lines().filter(|l| !l.trim_start().starts_with(&written)).map(|l| format!("{l}\n")).collect();
    match place {
        "repository" => config.push_str(&block),
        "global" => std::fs::write(&global, format!("{user}{block}")).unwrap(),
        "included" => {
            config.push_str("[include]\n\tpath = extra.inc\n");
            std::fs::write(work.join(".git").join("extra.inc"), block).unwrap();
        }
        other => panic!("{other}"),
    }
    std::fs::write(&config_path, config).unwrap();

    std::fs::write(work.join("a.txt"), "two\n").unwrap();
    std::fs::write(work.join("new.txt"), "new\r\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(work.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    work
}

fn engine(global: &Path, root: &Path) -> Git {
    let empty = root.join("nothing");
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
        ("GIT_CONFIG_GLOBAL".to_string(), text(global)),
        ("ProgramFiles".to_string(), text(&empty)),
        ("LOCALAPPDATA".to_string(), text(&empty)),
    ])
}

/// The changed paths, sorted: Git's and ours.
fn theirs_changed(global: &Path, work: &Path) -> Vec<String> {
    let status = git(global, work, &["status", "--porcelain", "-z", "--no-renames", "--untracked-files=all"]);
    let mut paths: Vec<String> = status.split('\0').filter(|e| !e.is_empty()).map(|e| e[3..].to_string()).collect();
    paths.sort();
    paths
}

fn sorted(status: &sgd_core::RepositoryStatus) -> Vec<String> {
    let mut paths: Vec<String> = status.changes.iter().map(|change| change.path.clone()).collect();
    paths.sort();
    paths
}

#[test]
fn valueless_case_runner() {
    let Ok(case) = std::env::var("SGD_VALUELESS_CASE") else { return };
    let (setting, place) = case.split_once(' ').unwrap();
    let (mine, twin) = (Sandbox::new("valueless"), Sandbox::new("valueless_twin"));
    let work = build(&mine.root, setting, place);
    let other = build(&twin.root, setting, place);
    let (global, other_global) = (mine.root.join("global"), twin.root.join("global"));
    let engine = engine(&global, &mine.root);

    let location = engine.open(&work).expect("open");
    let status = engine.status(&location).expect("status");
    assert_eq!(sorted(&status), theirs_changed(&other_global, &other), "status");

    let full = WatchJournal { since: 0, now: 1, paths: None };
    let first = engine.status_since_or_refusal(&location, &full).expect("the first refresh");
    assert_eq!(sorted(&first), theirs_changed(&other_global, &other), "the first refresh");
    std::fs::write(work.join("b.txt"), "three\n").unwrap();
    std::fs::write(other.join("b.txt"), "three\n").unwrap();
    let journal = WatchJournal { since: 1, now: 2, paths: Some(vec!["b.txt".to_string()]) };
    let second = engine.status_since_or_refusal(&location, &journal).expect("the next refresh");
    assert_eq!(sorted(&second), theirs_changed(&other_global, &other), "the next refresh");

    let page = engine.history_page(&location, "HEAD", 0, 50).expect("History");
    let ours: Vec<&str> = page.items.iter().map(|commit| commit.subject.as_str()).collect();
    assert_eq!(ours, git(&other_global, &other, &["log", "--format=%s"]).lines().collect::<Vec<_>>(), "History");

    engine.stage(&location, &second.changes).expect("stage");
    engine.commit(&location, "third", None, None, &Cancel::new()).expect("commit");
    git(&other_global, &other, &["add", "-A"]);
    git(&other_global, &other, &["commit", "--quiet", "-m", "third"]);
    for read in [["rev-parse", "HEAD^{tree}"], ["log", "--format=%an %s"]] {
        assert_eq!(git(&global, &work, &read), git(&other_global, &other, &read), "after the commit: {read:?}");
    }

    engine.fetch(&location, &Cancel::new(), None).expect("fetch");
    git(&other_global, &other, &["fetch", "--quiet", "origin"]);
    let refs = ["for-each-ref", "--format=%(refname) %(subject)", "refs/remotes"];
    assert_eq!(git(&global, &work, &refs), git(&other_global, &other, &refs), "after the fetch");
    println!("CASE DONE");
}

#[test]
fn a_setting_without_a_value_opens_and_works_as_with_git() {
    let mut failures = Vec::new();
    let mut cases = 0;
    for (number, (setting, ..)) in SETTINGS.iter().enumerate() {
        for place in &PLACES[..if number < EVERYWHERE { PLACES.len() } else { 1 }] {
            cases += 1;
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["valueless_case_runner", "--exact", "--nocapture", "--test-threads=1"])
                .env("SGD_VALUELESS_CASE", format!("{setting} {place}"))
                .output()
                .expect("start the child");
            let stdout = String::from_utf8_lossy(&output.stdout);
            if !output.status.success() || !stdout.contains("CASE DONE") {
                let stderr = String::from_utf8_lossy(&output.stderr);
                failures.push(format!("{setting} in the {place} configuration:\n{stderr}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} of {cases} cases failed:\n{}", failures.len(), failures.join("\n"));
}
