//! G2 recheck N1: which new files are untracked and which are ignored is decided by Git's own rules
//! (`native_ignore`), not by libgit2's, which drops a `!` rule it believes has no effect. What the built-in status
//! lists must equal `git status --porcelain=v2 --untracked-files=all`, read through the command Git (the oracle).

mod common;

use common::{Sandbox, run};
use sgd_core::{Git, IgnoreAnswer, RepositoryStatus};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

fn describe(status: &RepositoryStatus) -> String {
    let mut text = String::new();
    for change in &status.changes {
        text.push_str(&format!("{change:?}\n"));
    }
    text
}

fn assert_same(checkout: &Path, what: &str) -> RepositoryStatus {
    let oracle = common::git();
    let location = oracle.open(checkout).expect("open (oracle)");
    let want = oracle.status_recursive(&location).expect("git status");
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let got =
        built_in.status(&location).unwrap_or_else(|error| panic!("{what}: the built-in status failed: {error:#}"));
    assert_eq!(describe(&want), describe(&got), "{what}");
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
    got
}

/// `git check-ignore` (default: a tracked path is never ignored) for `paths`: the ones it names.
fn check_ignore(checkout: &Path, paths: &[String], no_index: bool) -> std::collections::BTreeSet<String> {
    use std::io::Write;
    let mut command = std::process::Command::new(common::git_executable());
    command.current_dir(checkout).args(["check-ignore", "--stdin"]).env("LC_ALL", "C");
    if no_index {
        command.arg("--no-index");
    }
    command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("start git check-ignore");
    let mut input = child.stdin.take().unwrap();
    // `check-ignore` matches a trailing slash as part of the name; a folder that exists is found as one without it.
    for path in paths {
        writeln!(input, "{}", path.trim_end_matches('/')).unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&output.stdout).lines().map(str::to_string).collect()
}

/// The built-in `paths_ignored` equals `git check-ignore` for every path of `paths` (a trailing `/` is a folder).
fn assert_ignored_same(checkout: &Path, paths: &[String], what: &str) {
    // Files: as `check-ignore` answers by default, a tracked file is never ignored. Folders: by the rules only
    // (`--no-index`), which is what the status walk applies; by default `check-ignore` calls a folder with a tracked
    // file below it "not ignored" because its pathspec matches an index entry, and the walk does not.
    let folders: Vec<String> = paths.iter().filter(|p| p.ends_with('/')).cloned().collect();
    let files: Vec<String> = paths.iter().filter(|p| !p.ends_with('/')).cloned().collect();
    let mut want = check_ignore(checkout, &files, false);
    want.extend(check_ignore(checkout, &folders, true));
    let built_in = native();
    let location = built_in.open(checkout).expect("open");
    let asked: Vec<&str> = paths.iter().map(String::as_str).collect();
    let got = built_in.paths_ignored(&location, &asked);
    assert_eq!(got.len(), paths.len());
    for (path, answer) in paths.iter().zip(&got) {
        match answer {
            IgnoreAnswer::Ignored => {
                assert!(want.contains(path.trim_end_matches('/')), "{what}: {path} is not ignored for Git")
            }
            IgnoreAnswer::NotIgnored => {
                assert!(!want.contains(path.trim_end_matches('/')), "{what}: {path} is ignored for Git")
            }
            IgnoreAnswer::CannotTell(reason) => panic!("{what}: {path}: cannot tell ({reason})"),
        }
    }
    assert!(built_in.cli_attempts().is_empty(), "{what}: {:?}", built_in.cli_attempts());
}

fn repo(sandbox: &Sandbox, files: &[(&str, &str)]) -> PathBuf {
    let path = sandbox.init("repo");
    for (name, text) in files {
        sandbox.write(&path, name, text);
    }
    sandbox.commit(&path, "base");
    path
}

fn untracked(status: &RepositoryStatus) -> Vec<&str> {
    status.changes.iter().filter(|c| c.is_untracked).map(|c| c.path.as_str()).collect()
}

/// The reviewer's cases: a `!` rule that libgit2 drops, and the control cases that always worked.
#[test]
fn n1_a_negated_name_after_a_folder_star_lists_the_new_file() {
    for (rules, file, listed) in [
        ("logs/*\n!.gitkeep\n", "logs/.gitkeep", true),
        ("bin/*\n!tool.sh\n", "bin/tool.sh", true),
        ("packages/*\n!keep\n", "packages/keep", true),
        ("*/\n", "top.txt", true),
        ("!logs/.gitkeep\nlogs/*\n", "logs/.gitkeep", false),
        ("logs/*\n!logs/.gitkeep\n", "logs/.gitkeep", true),
        ("*\n!*.md\n", "notes.md", true),
        ("build/\n!build/keep\n", "build/keep", false),
        ("logs/*\n!.gitkeep\n", "logs/other.txt", false),
    ] {
        let sandbox = Sandbox::new("n1_cases");
        let path = repo(&sandbox, &[("tracked.txt", "t\n"), (".gitignore", rules)]);
        sandbox.write(&path, file, "new\n");
        let got = assert_same(&path, &format!("{rules:?} and {file}"));
        assert_eq!(untracked(&got).contains(&file), listed, "{rules:?} and {file}: {got:?}");
        let mut asked = vec![file.to_string(), "tracked.txt".to_string(), ".gitignore".to_string()];
        if let Some((folder, _)) = file.rsplit_once('/') {
            asked.push(format!("{folder}/"));
        }
        assert_ignored_same(&path, &asked, &format!("{rules:?} and {file}"));
    }
}

/// `info/exclude`, `core.excludesFile` and nested `.gitignore` files, with the order Git asks them.
#[test]
fn n1_every_source_of_rules_has_its_place() {
    let sandbox = Sandbox::new("n1_sources");
    let path = repo(&sandbox, &[("tracked.txt", "t\n"), ("a/tracked.txt", "t\n")]);
    let excludes = sandbox.path(&["global-ignore"]);
    std::fs::write(&excludes, "*.log\n!keep.log\n").unwrap();
    run(&path, &["config", "core.excludesFile", excludes.to_str().unwrap()]);
    sandbox.write(&path, ".git/info/exclude", "*.tmp\n!a/x.tmp\n");
    sandbox.write(&path, ".gitignore", "*.md\n");
    sandbox.write(&path, "a/.gitignore", "!*.md\nbuild/\n");
    for file in ["x.log", "keep.log", "a/x.log", "a/x.tmp", "y.tmp", "r.md", "a/r.md", "a/build/f", "a/b/build/g", "z"]
    {
        sandbox.write(&path, file, "new\n");
    }
    let got = assert_same(&path, "all sources of rules");
    let listed = untracked(&got);
    for wanted in ["keep.log", "a/x.tmp", "a/r.md", "z"] {
        assert!(listed.contains(&wanted), "{wanted}: {listed:?}");
    }
    for hidden in ["x.log", "y.tmp", "r.md", "a/build/f", "a/b/build/g"] {
        assert!(!listed.contains(&hidden), "{hidden}: {listed:?}");
    }
}

#[test]
fn n1_case_folding_follows_core_ignorecase() {
    for fold in ["true", "false"] {
        let sandbox = Sandbox::new("n1_fold");
        let path = repo(&sandbox, &[("tracked.txt", "t\n"), (".gitignore", "*.LOG\nDocs/\n!KEEP.log\n")]);
        run(&path, &["config", "core.ignorecase", fold]);
        for file in ["a.log", "keep.log", "docs/x.txt", "DOCS/y.txt", "b.LOG"] {
            sandbox.write(&path, file, "new\n");
        }
        assert_same(&path, &format!("core.ignorecase={fold}"));
    }
}

#[test]
fn n1_a_gitignore_with_crlf_a_bom_escapes_and_trailing_blanks() {
    let sandbox = Sandbox::new("n1_syntax");
    let rules = "\u{feff}# comment\r\n*.log\r\n!keep.log\r\n\\#hash\r\n\\!bang\r\nspace\\ \r\ntrail   \r\n\ttab\t\r\n";
    let path = repo(&sandbox, &[("tracked.txt", "t\n"), (".gitignore", rules)]);
    for file in ["a.log", "keep.log", "#hash", "!bang", "space ", "trail", "trail   x", "\ttab\t", "other"] {
        if cfg!(windows) && (file.ends_with(' ') || file.contains('\t')) {
            continue; // Windows has no file name with a trailing blank or a tab
        }
        sandbox.write(&path, file, "new\n");
    }
    assert_same(&path, "line endings, escapes and blanks");
}

/// Tracked files below an ignored folder stay tracked; new files beside them are ignored with the folder.
#[test]
fn n1_an_ignored_folder_with_tracked_files_hides_its_new_files() {
    let sandbox = Sandbox::new("n1_tracked");
    let path = repo(&sandbox, &[("out/kept.txt", "t\n"), ("src/main.rs", "m\n")]);
    sandbox.write(&path, ".gitignore", "out/\n!out/new.txt\n");
    sandbox.write(&path, "out/new.txt", "n\n");
    sandbox.write(&path, "out/sub/other.txt", "n\n");
    sandbox.write(&path, "out/kept.txt", "edited\n");
    assert_same(&path, "an ignored folder that holds a tracked file");
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const RULES: &[&str] = &[
    "logs/*",
    "!.gitkeep",
    "*.log",
    "!keep",
    "/build",
    "build/",
    "*/",
    "!*/",
    "a/",
    "!a/b",
    "**/c.txt",
    "a/**",
    "*.md",
    "!e.md",
    "E.MD",
    "/a/*",
    "!/a/x.o",
    "bin/*",
    "!tool.sh",
    "x.*",
    "[ab]",
    "\\#x",
    "q.log ",
    "!logs/",
    "logs",
    "!/c",
    "c/*",
    "!c/d.log",
    "/*",
    "!/a",
    "!/a/",
    "**/b/**",
    "a/*/",
    "!b/",
    "*.o",
    "!*.o",
    "#x",
    "!d.log",
    "/logs/*/",
    "tool.*",
];

const DIRECTORIES: &[&str] = &["", "a/", "a/b/", "logs/", "bin/", "build/", "c/", "c/d/", "a/b/logs/"];
const NAMES: &[&str] =
    &["x.o", "c.txt", "d.log", "e.md", ".gitkeep", "tool.sh", "keep", "Q.LOG", "#x", "E.MD", "q.log"];

fn rule_file(random: &mut Random) -> String {
    let mut text = String::new();
    for _ in 0..1 + random.below(6) {
        text.push_str(random.pick(RULES));
        text.push_str(if random.below(5) == 0 { "\r\n" } else { "\n" });
    }
    text
}

/// A few hundred random trees and random rule files (top and nested `.gitignore`, `info/exclude`,
/// `core.excludesFile`), some files tracked: what the built-in status lists equals Git's.
#[test]
fn n1_generated_trees_and_rules_list_what_git_lists() {
    let mut random = Random(0x5EED_1234);
    for case in 0..70 {
        let sandbox = Sandbox::new("n1_generated");
        let path = sandbox.init("repo");
        let mut files: Vec<String> = Vec::new();
        for _ in 0..8 + random.below(10) {
            let name = format!("{}{}", random.pick(DIRECTORIES), random.pick(NAMES));
            if !files.contains(&name) {
                files.push(name);
            }
        }
        // Distinct names only differing in case cannot live on a case-insensitive file system.
        let mut seen = std::collections::HashSet::new();
        files.retain(|file| seen.insert(file.to_ascii_lowercase()));
        let (tracked, new): (Vec<_>, Vec<_>) = files.iter().partition(|_| random.below(3) == 0);
        for file in &tracked {
            sandbox.write(&path, file, "tracked\n");
        }
        sandbox.commit(&path, "base");
        run(&path, &["config", "core.ignorecase", if random.below(2) == 0 { "true" } else { "false" }]);
        let mut shown = String::new();
        let mut put = |relative: &str, text: String| {
            shown.push_str(&format!("{relative}: {text:?}\n"));
            sandbox.write(&path, relative, &text);
        };
        if random.below(4) != 0 {
            put(".gitignore", rule_file(&mut random));
        }
        for nested in ["a/.gitignore", "a/b/.gitignore", "logs/.gitignore"] {
            if random.below(3) == 0 {
                put(nested, rule_file(&mut random));
            }
        }
        if random.below(3) == 0 {
            put(".git/info/exclude", rule_file(&mut random));
        }
        let global = rule_file(&mut random);
        if random.below(3) == 0 {
            let excludes = sandbox.path(&["global-ignore"]);
            std::fs::write(&excludes, &global).unwrap();
            run(&path, &["config", "core.excludesFile", excludes.to_str().unwrap()]);
            shown.push_str(&format!("core.excludesFile: {global:?}\n"));
        }
        for file in &new {
            sandbox.write(&path, file, "new\n");
        }
        let what = format!("case {case}\ntracked {tracked:?}\nnew {new:?}\n{shown}");
        assert_same(&path, &what);
        let mut asked: Vec<String> = files.clone();
        for file in &files {
            let mut folder = String::new();
            for part in file.split('/').take(file.matches('/').count()) {
                folder.push_str(part);
                folder.push('/');
                if !asked.contains(&folder) {
                    asked.push(folder.clone());
                }
            }
        }
        assert_ignored_same(&path, &asked, &what);
    }
}

/// What `git check-ignore` does for a path below an ignored folder (ignored, even when the index holds files there and
/// a `!` rule names it) and for a tracked path (never ignored); paths outside the checkout it cannot tell.
#[test]
fn n1_the_entry_answers_as_check_ignore_does() {
    let sandbox = Sandbox::new("n1_entry");
    let path = repo(&sandbox, &[("out/kept.txt", "t\n"), ("tracked.log", "t\n"), ("src/a.rs", "a\n")]);
    sandbox.write(&path, ".gitignore", "out/\n!out/new.txt\n*.log\nbuild/\n");
    sandbox.write(&path, "out/new.txt", "n\n");
    sandbox.write(&path, "build/x/y.o", "o\n");
    sandbox.write(&path, "src/new.rs", "n\n");
    let asked: Vec<String> = [
        "out/",
        "out/new.txt",
        "out/kept.txt",
        "tracked.log",
        "other.log",
        "build/",
        "build/x/",
        "build/x/y.o",
        "src/",
        "src/new.rs",
        "missing/file.log",
    ]
    .map(String::from)
    .to_vec();
    assert_ignored_same(&path, &asked, "the entry");
    let built_in = native();
    let location = built_in.open(&path).unwrap();
    let got = built_in.paths_ignored(
        &location,
        &["out/new.txt", "tracked.log", "other.log", "src/new.rs", "../x", ".git/config", ""],
    );
    assert_eq!(got[0], IgnoreAnswer::Ignored);
    assert_eq!(got[1], IgnoreAnswer::NotIgnored);
    assert_eq!(got[2], IgnoreAnswer::Ignored);
    assert_eq!(got[3], IgnoreAnswer::NotIgnored);
    for answer in &got[4..] {
        assert!(matches!(answer, IgnoreAnswer::CannotTell(_)), "{answer:?}");
    }
}
