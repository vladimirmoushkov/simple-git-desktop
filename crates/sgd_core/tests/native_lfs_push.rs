//! A push never publishes Git LFS pointers whose content the remote does not get: where no `pre-push` hook calls git-lfs,
//! the engine looks at what it is about to send. Here the contents are nowhere, so that each push that sees a pointer
//! refuses; `native_lfs_upload` has those that upload. (Git itself sends the pointers without a word: the first
//! test shows it.) No git-lfs is started by a push here: where a hook calls it, a stand-in `git` records the call.

mod common;

use common::{Sandbox, run};
use sgd_core::Git;
use std::path::{Path, PathBuf};

const HOOK: &str = "#!/bin/sh\ncommand -v git-lfs >/dev/null 2>&1 || { echo >&2 \"\\nThis repository is configured for Git LFS but 'git-lfs' was not found on your path. If you no longer wish to use Git LFS, remove this hook by deleting .git/hooks/pre-push.\\n\"; exit 2; }\ngit lfs pre-push \"$@\"\n";
const LENIENT_HOOK: &str = "#!/bin/sh\ncommand -v git-lfs >/dev/null 2>&1 || { echo >&2 \"\\nThis repository has been set up with Git LFS but Git LFS is not installed.\\n\"; exit 0; }\ngit lfs pre-push \"$@\"\n";

fn pointer(digit: &str) -> String {
    format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 5000\n", digit.repeat(64))
}

struct Case {
    sandbox: Sandbox,
    remote: PathBuf,
    seed: PathBuf,
}

/// A repository whose one commit, without LFS files, is on its remote.
fn case(name: &str) -> Case {
    let sandbox = Sandbox::new(name);
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    let seed = sandbox.init("seed");
    sandbox.write(&seed, ".gitattributes", "*.bin filter=lfs diff=lfs merge=lfs -text\n");
    sandbox.write(&seed, "a.txt", "a\n");
    sandbox.commit(&seed, "one");
    run(&seed, &["remote", "add", "origin", remote.to_str().unwrap()]);
    run(&seed, &["push", "--quiet", "--set-upstream", "origin", "main"]);
    Case { sandbox, remote, seed }
}

impl Case {
    fn commit(&self, name: &str, content: &str) -> String {
        self.sandbox.write(&self.seed, name, content);
        self.sandbox.commit(&self.seed, name)
    }

    fn there(&self) -> String {
        run(&self.remote, &["rev-parse", "main"]).trim().to_string()
    }

    fn push(&self, git: &Git) -> anyhow::Result<()> {
        git.push(&git.open(&self.seed).unwrap(), "main", None, None)
    }

    /// The push is refused, names `names`, and the remote is as it was.
    fn assert_refused(&self, git: &Git, names: &str) {
        let before = self.there();
        let error = self.push(git).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("Git LFS") && names_files(&text, names) && text.contains("Nothing was pushed"), "{text}");
        assert_eq!(self.there(), before, "the remote moved");
        assert_eq!(run(&self.seed, &["rev-parse", "origin/main"]).trim(), before);
    }

    fn assert_pushed(&self, git: &Git) {
        self.push(git).unwrap();
        assert_eq!(self.there(), run(&self.seed, &["rev-parse", "main"]).trim());
    }
}

/// Whether `said` names the files: `big.bin`, or with their number, `1 file (big.bin)`.
fn names_files(said: &str, files: &str) -> bool {
    match files.strip_suffix(')').and_then(|files| files.split_once(" (")) {
        Some((count, names)) => {
            said.contains(&format!("content of {count} ")) && said.contains(&format!(": {names}. "))
        }
        None => said.contains(files),
    }
}

fn engine() -> Git {
    common::native(Vec::new())
}

#[test]
fn a_new_pointer_is_not_pushed_without_git_lfs_hook() {
    let case = case("lfs_push_new");
    let git = engine();
    case.commit("b.txt", "no LFS file\n");
    case.assert_pushed(&git);
    case.commit("art/big.bin", &pointer("a"));
    case.assert_refused(&git, "1 file (art/big.bin)");
    // whatever the attributes say: git-lfs's hook looks at every pointer
    for name in ["1.txt", "2.txt", "3.txt"] {
        case.commit(name, &pointer(&name[..1]));
    }
    case.assert_refused(&git, "4 files (1.txt, 2.txt, 3.txt and 1 more)");
    // the premise: Git pushes them and says nothing
    run(&case.seed, &["push", "--quiet", "origin", "main"]);
    assert_eq!(case.there(), run(&case.seed, &["rev-parse", "main"]).trim());
    // what the remote has is not looked at again, also at another path
    run(&case.seed, &["mv", "art/big.bin", "moved.bin"]);
    case.sandbox.commit(&case.seed, "moved");
    case.assert_pushed(&git);
}

#[test]
fn a_pointer_that_only_an_older_commit_holds_or_a_merge_brings_counts() {
    let case = case("lfs_push_history");
    let git = engine();
    case.commit("big.bin", &pointer("a"));
    run(&case.seed, &["rm", "--quiet", "big.bin"]);
    case.sandbox.commit(&case.seed, "removed again");
    case.assert_refused(&git, "big.bin");
    run(&case.seed, &["reset", "--quiet", "--hard", "origin/main"]);
    run(&case.seed, &["switch", "--quiet", "-c", "side"]);
    case.commit("side.bin", &pointer("b"));
    run(&case.seed, &["switch", "--quiet", "main"]);
    case.commit("c.txt", "c\n");
    run(&case.seed, &["merge", "--quiet", "--no-edit", "side"]);
    case.assert_refused(&git, "1 file (side.bin)");
    // an empty LFS file, a file that only looks like a pointer and the real content are none
    run(&case.seed, &["reset", "--quiet", "--hard", "origin/main"]);
    case.commit("empty.bin", "");
    case.commit("near.txt", &pointer("a").replace("size", "length"));
    case.commit("raw.txt", &pointer("a").repeat(20));
    case.assert_pushed(&git);
}

#[test]
fn a_branch_that_is_published_is_looked_at_too() {
    let case = case("lfs_push_publish");
    let git = engine();
    run(&case.seed, &["switch", "--quiet", "-c", "feature"]);
    case.commit("big.bin", &pointer("a"));
    let location = git.open(&case.seed).unwrap();
    let error = git.push(&location, "feature", Some("origin"), None).unwrap_err();
    assert!(format!("{error:#}").contains("big.bin"), "{error:#}");
    assert_eq!(run(&case.remote, &["for-each-ref", "--format=%(refname)"]).trim(), "refs/heads/main");
    let config = std::fs::read_to_string(case.seed.join(".git").join("config")).unwrap();
    assert!(!config.contains("feature"), "no upstream was saved: {config}");
}

/// Programs named `git` and `git-lfs` that write down what they are asked, and the engine whose hooks find them.
fn with_stand_ins(case: &Case, names: &[&str]) -> (Git, PathBuf) {
    with_stand_ins_before(case, names, None)
}

/// The same with the programs of `path` behind them.
fn with_stand_ins_before(case: &Case, names: &[&str], path: Option<std::ffi::OsString>) -> (Git, PathBuf) {
    let folder = case.sandbox.path(&["programs"]);
    std::fs::create_dir_all(&folder).unwrap();
    let record = case.sandbox.path(&["record.txt"]);
    let shown = record.to_string_lossy().replace('\\', "/");
    for name in names {
        let program = folder.join(name);
        common::write_hook(&program, format!("#!/bin/sh\necho \"$*\" >> '{shown}'\n")).unwrap();
    }
    let rest = path.iter().flat_map(std::env::split_paths);
    let path = std::env::join_paths(std::iter::once(folder).chain(rest)).unwrap();
    (common::native(vec![("PATH".to_string(), path.into_string().unwrap())]), record)
}

fn install(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    common::write_hook(path, text).unwrap();
}

/// A `pre-push` hook that finds the stand-ins first. Git for Windows puts its own folders, with a real git-lfs in them,
/// before those of PATH (`a_hook_finds_the_git_lfs_that_it_finds_under_git`): the hook names the folder.
fn install_hook(case: &Case, path: &Path, text: &str) {
    let programs = case.sandbox.path(&["programs"]).to_string_lossy().replace('\\', "/");
    let first = format!("#!/bin/sh\nPATH=\"$(cygpath -u '{programs}'):$PATH\"\nexport PATH\n");
    let text = if cfg!(windows) { text.replacen("#!/bin/sh\n", &first, 1) } else { text.to_string() };
    install(path, &text);
}

/// The programs of Git for Windows that start Git, the usual one first: `cmd\git.exe`, which a person's PATH has. It puts
/// Git's own folders before PATH (gitforwindows.org/git-wrapper.html). The one in `ucrt64\bin`, which these tests find when
/// they are started from its bash, leaves PATH as it is. Elsewhere: the test's Git.
fn gits() -> Vec<PathBuf> {
    let mut all = Vec::new();
    for root in sgd_core::git_for_windows_roots() {
        for folder in ["cmd", "bin", "ucrt64/bin", "mingw64/bin", "clangarm64/bin"] {
            all.push(root.join(folder).join("git.exe"));
        }
    }
    all.retain(|git| git.is_file());
    if !cfg!(windows) {
        all.push(common::git_executable());
    }
    all
}

/// Only on Windows, and only to be read in the log: what a hook file and a hook of the configuration see under each of
/// Git's programs and here (which programs they find, `$0`, and the variables that differ).
#[cfg(windows)]
#[test]
fn what_a_hook_sees_under_each_git_for_windows() {
    // (straight to the error stream: the log of a test that goes well shows nothing else)
    let show = |text: &str| {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "EVIDENCE|hook seen|{text}");
    };
    let case = case("lfs_push_seen");
    let (engine, _) = with_stand_ins_before(&case, &["git-lfs", "openssl"], std::env::var_os("PATH"));
    let folders = std::iter::once(case.sandbox.path(&["programs"]));
    let path = std::env::join_paths(folders.chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    let seen = case.sandbox.path(&["seen"]).to_string_lossy().replace('\\', "/");
    let look = format!(
        "#!/bin/sh\n{{ echo \"zero $0\"; for one in sh git git-lfs openssl; do echo \"$one $(command -v $one)\"; done\n\
         env | sort; }} > '{seen}'-$SEEN_BY\n"
    );
    install(&case.seed.join(".git/hooks/pre-push"), &look.replace("$SEEN_BY", "file"));
    install(&case.seed.join("tool"), &look.replace("$SEEN_BY", "tool"));
    for (key, value) in [("hook.t.event", "pre-push"), ("hook.t.command", "./tool")] {
        run(&case.seed, &["config", key, value]);
    }
    let of = |by: &str| {
        ["file", "tool"].map(|kind| {
            let file = format!("{seen}-{kind}");
            let text = std::fs::read_to_string(&file).unwrap_or_else(|error| format!("nothing: {error}"));
            let _ = std::fs::remove_file(&file);
            for line in text.lines().filter(|line| {
                !line.contains('=')
                    || ["PATH=", "MSYS", "HOME=", "GIT_", "SHELL=", "PWD="].iter().any(|key| line.starts_with(key))
            }) {
                show(&format!("{by}|{kind}|{}", line.chars().take(400).collect::<String>()));
            }
            text
        })
    };
    case.commit("b.txt", "b\n");
    case.push(&engine).unwrap();
    of("engine");
    for (number, git) in gits().iter().enumerate() {
        case.commit("b.txt", &format!("{number}\n"));
        let mut command = std::process::Command::new(git);
        command.current_dir(&case.seed).env("LC_ALL", "C").env("GIT_CONFIG_NOSYSTEM", "1");
        command.env_remove("GIT_CONFIG_GLOBAL");
        let pushed = command.env("PATH", &path).args(["push", "-q", "origin", "main"]).output().unwrap();
        show(&format!("{}|push|{:?}", git.display(), pushed.status));
        of(&git.display().to_string());
    }
}

/// The same hook under Git and here, with the same PATH: which `git-lfs` it finds is the same one. Under the Git that a
/// person starts: on Windows both find the one of Git for Windows, not the one that is first in PATH.
#[test]
fn a_hook_finds_the_git_lfs_that_it_finds_under_git() {
    let case = case("lfs_push_which");
    let (git, _) = with_stand_ins_before(&case, &["git-lfs"], std::env::var_os("PATH"));
    if !sgd_core::native_write::hooks::shell_available(&git) {
        println!("SKIPPED: no sh");
        return;
    }
    let found = case.sandbox.path(&["found.txt"]);
    let shown = found.to_string_lossy().replace('\\', "/");
    let hook = case.seed.join(".git").join("hooks").join("pre-push");
    install(&hook, &format!("#!/bin/sh\ncommand -v git-lfs > '{shown}'\n"));
    let folders = std::iter::once(case.sandbox.path(&["programs"]));
    let path = std::env::join_paths(folders.chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    case.commit("b.txt", "b\n");
    let mut command = std::process::Command::new(gits().first().expect("Git"));
    command.current_dir(&case.seed).env("LC_ALL", "C").env("GIT_CONFIG_NOSYSTEM", "1").env_remove("GIT_CONFIG_GLOBAL");
    let pushed = command.env("PATH", path).args(["push", "-q", "origin", "main"]).status();
    assert!(pushed.unwrap().success());
    let under_git = std::fs::read_to_string(&found).unwrap();
    std::fs::remove_file(&found).unwrap();
    case.commit("c.txt", "c\n");
    case.assert_pushed(&git);
    let here = std::fs::read_to_string(&found).unwrap();
    println!("the hook finds {here}");
    assert!(!here.trim().is_empty());
    assert_eq!(here, under_git);
}

/// The same for a hook of the configuration that names only a program.
#[test]
fn a_program_that_is_a_hook_is_the_one_that_git_starts() {
    let case = case("lfs_push_word");
    let (git, record) = with_stand_ins_before(&case, &["git-lfs"], std::env::var_os("PATH"));
    if common::git_version() < (2, 56) || !sgd_core::native_write::hooks::shell_available(&git) {
        println!("SKIPPED: hooks of the configuration need Git 2.56 and sh");
        return;
    }
    for (key, value) in [("hook.t.event", "pre-push"), ("hook.t.command", "git-lfs")] {
        run(&case.seed, &["config", key, value]);
    }
    let folders = std::iter::once(case.sandbox.path(&["programs"]));
    let path = std::env::join_paths(folders.chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    // (git-lfs itself knows no such command, and refuses the push)
    let stand_in_ran = |pushed: bool| (pushed, std::fs::remove_file(&record).is_ok());
    case.commit("b.txt", "b\n");
    let mut command = std::process::Command::new(gits().first().expect("Git"));
    command.current_dir(&case.seed).env("LC_ALL", "C").env("GIT_CONFIG_NOSYSTEM", "1").env_remove("GIT_CONFIG_GLOBAL");
    let pushed = command.env("PATH", path).args(["push", "-q", "origin", "main"]).status().unwrap();
    let under_git = stand_in_ran(pushed.success());
    case.commit("c.txt", "c\n");
    let here = stand_in_ran(case.push(&git).is_ok());
    assert_eq!(here, under_git);
    assert_eq!(here.0, here.1, "{here:?}");
}

#[test]
fn git_lfs_own_hook_does_its_work_as_before() {
    let case = case("lfs_push_hook");
    let (git, record) = with_stand_ins(&case, &["git", "git-lfs"]);
    if !sgd_core::native_write::hooks::shell_available(&git) {
        println!("SKIPPED: no sh");
        return;
    }
    install_hook(&case, &case.seed.join(".git").join("hooks").join("pre-push"), HOOK);
    case.commit("big.bin", &pointer("a"));
    case.assert_pushed(&git);
    let seen = std::fs::read_to_string(&record).unwrap();
    assert!(seen.starts_with("lfs pre-push origin "), "{seen}");
    // through core.hooksPath
    std::fs::remove_file(case.seed.join(".git").join("hooks").join("pre-push")).unwrap();
    install_hook(&case, &case.seed.join(".husky").join("pre-push"), HOOK);
    case.commit("second.bin", &pointer("b"));
    case.assert_refused(&git, "second.bin");
    run(&case.seed, &["config", "core.hooksPath", ".husky"]);
    case.assert_pushed(&git);
}

/// The text that the installed git-lfs writes itself, not one kept here.
#[test]
fn the_hook_that_git_lfs_writes_is_run() {
    let case = case("lfs_push_installed");
    let (git, record) = with_stand_ins(&case, &["git", "git-lfs"]);
    if !sgd_core::native_write::hooks::shell_available(&git) {
        println!("SKIPPED: no sh");
        return;
    }
    run(&case.seed, &["lfs", "install", "--local"]);
    let hook = case.seed.join(".git").join("hooks").join("pre-push");
    let text = std::fs::read_to_string(&hook).unwrap();
    assert!(text.contains("git lfs pre-push"));
    install_hook(&case, &hook, &text);
    case.commit("big.bin", &pointer("a"));
    case.assert_pushed(&git);
    assert!(std::fs::read_to_string(&record).unwrap().contains("lfs pre-push origin "));
}

#[test]
fn a_hook_of_ones_own_that_calls_git_lfs_is_run_and_its_exit_code_decides() {
    let case = case("lfs_push_own_hook");
    let (git, record) =
        with_stand_ins_before(&case, &["git", "git-lfs", "lefthook", "pre-commit"], std::env::var_os("PATH"));
    if !sgd_core::native_write::hooks::shell_available(&git) {
        println!("SKIPPED: no sh");
        return;
    }
    let hook = case.seed.join(".git").join("hooks").join("pre-push");
    // (the last two are the shape of later versions' own hook)
    for (at, text) in [
        "#!/bin/sh\ntrue && git lfs pre-push \"$@\"\n",
        "#!/bin/sh\n# checks\ntrue\nexec git-lfs pre-push \"$@\"\n",
        &HOOK.replace(".git/hooks/pre-push", "the 'pre-push' file in the hooks directory"),
        &HOOK.replace("echo >&2", "printf >&2 \"%s\""),
    ]
    .into_iter()
    .enumerate()
    {
        let _ = std::fs::remove_file(&record);
        install_hook(&case, &hook, text);
        case.commit(&format!("own{at}.bin"), &pointer(&at.to_string()));
        case.assert_pushed(&git);
        assert!(std::fs::read_to_string(&record).unwrap().contains("pre-push origin "), "{text}");
    }
    // one level down
    let checkout = |name: &str| case.seed.join(name);
    let beside = |name: &str| case.seed.join(".git").join("hooks").join(name);
    let call = "#!/bin/sh\ngit lfs pre-push \"$@\"\n";
    let runner = "#!/bin/sh\nfor file in \"$(dirname \"$0\")\"/pre-push.d/*; do \"$file\" \"$@\" || exit 1; done\n";
    for (at, text, below, content) in [
        ("4", runner, beside("pre-push.d/10-lfs"), call),
        ("5", "#!/bin/sh\nsh scripts/push.sh \"$@\"\n", checkout("scripts/push.sh"), call),
        (
            "7",
            "#!/bin/sh\npre-commit run\n",
            checkout(".pre-commit-config.yaml"),
            "repos:\n- hooks:\n  - entry: git lfs pre-push\n",
        ),
    ] {
        install_hook(&case, &hook, text);
        case.commit(&format!("below{at}.bin"), &pointer(at));
        case.assert_refused(&git, &format!("below{at}.bin"));
        install(&below, content);
        case.assert_pushed(&git);
        std::fs::remove_file(&below).unwrap();
    }
    // lefthook runs git-lfs by itself, but may keep its errors to itself: only a command in its file counts
    install_hook(&case, &hook, "#!/bin/sh\nlefthook run pre-push \"$@\"\n");
    case.commit("lefthook.bin", &pointer("6"));
    case.assert_refused(&git, "lefthook.bin");
    install(&checkout("lefthook.yml"), "skip_lfs: false\n");
    case.assert_refused(&git, "lefthook.bin");
    std::fs::remove_file(checkout("lefthook.yml")).unwrap();
    for (at, name) in ["c", "d"].into_iter().zip(["lefthook.yml", ".config/lefthook-local.jsonc"]) {
        case.commit(&format!("command{at}.bin"), &pointer(at));
        install(&checkout(name), "pre-push:\n  jobs:\n    - run: git lfs pre-push {1} {2}\n");
        case.assert_pushed(&git);
        std::fs::remove_file(checkout(name)).unwrap();
    }
    // husky: `core.hooksPath` names the folder of its own files, which start the one above
    run(&case.seed, &["config", "core.hooksPath", ".husky/_"]);
    install_hook(&case, &checkout(".husky/_/pre-push"), "#!/bin/sh\n. \"$(dirname \"$0\")/h\"\n");
    install(&checkout(".husky/_/h"), "sh -e \"$(dirname \"$(dirname \"$0\")\")/$(basename \"$0\")\" \"$@\"\n");
    install(&checkout(".husky/pre-push"), "npm test\n");
    case.commit("husky.bin", &pointer("8"));
    case.assert_refused(&git, "husky.bin");
    install(&checkout(".husky/pre-push"), "git lfs pre-push \"$@\"\n");
    case.assert_pushed(&git);
    run(&case.seed, &["config", "--unset", "core.hooksPath"]);
    // the upload fails: so does the push
    install_hook(&case, &hook, "#!/bin/sh\ngit lfs pre-push \"$@\"\nexit 3\n");
    case.commit("last.bin", &pointer("9"));
    let before = case.there();
    assert!(case.push(&git).is_err());
    assert_eq!(case.there(), before);
}

#[test]
fn a_hook_that_uploads_nothing_does_not_count() {
    let case = case("lfs_push_other_hook");
    // (no git-lfs: the older text of its hook lets such a push through)
    let (git, record) = with_stand_ins(&case, &["git"]);
    if !sgd_core::native_write::hooks::shell_available(&git) {
        println!("SKIPPED: no sh");
        return;
    }
    let refused = || case.assert_refused(&git, "1 file (big.bin)");
    let hook = case.seed.join(".git").join("hooks").join("pre-push");
    case.commit("big.bin", &pointer("a"));
    refused();
    for other in ["#!/bin/sh\nexit 0\n", "#!/bin/sh\n# git lfs pre-push \"$@\"\necho no git lfs here\n"] {
        install_hook(&case, &hook, other);
        refused();
    }
    install_hook(&case, &hook, LENIENT_HOOK);
    refused();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        install_hook(&case, &hook, HOOK);
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o644)).unwrap();
        refused();
    }
    assert!(!record.exists(), "a hook ran although the push was refused");
    // with the program found, the older text uploads
    #[cfg(unix)]
    {
        let (git, record) = with_stand_ins(&case, &["git", "git-lfs"]);
        install_hook(&case, &hook, LENIENT_HOOK);
        case.assert_pushed(&git);
        assert!(std::fs::read_to_string(&record).unwrap().starts_with("lfs pre-push origin "));
    }
}

#[test]
fn a_pointer_that_comes_back_from_the_history_the_remote_has_is_pushed() {
    let case = case("lfs_push_again");
    let git = engine();
    case.commit("art/big.bin", &pointer("a"));
    run(&case.seed, &["push", "--quiet", "origin", "main"]);
    run(&case.seed, &["rm", "--quiet", "art/big.bin"]);
    case.sandbox.commit(&case.seed, "removed");
    case.commit("c.txt", "c\n");
    run(&case.seed, &["push", "--quiet", "origin", "main"]);
    // a clone without that history cannot know
    let shallow = case.sandbox.path(&["shallow"]);
    let address = format!("file://{}", case.remote.to_string_lossy());
    run(&case.sandbox.root, &["clone", "--quiet", "--depth", "1", &address, shallow.to_str().unwrap()]);
    // back at another path, next to one that is new
    case.commit("again.bin", &pointer("a"));
    case.commit("new.bin", &pointer("b"));
    case.assert_refused(&git, "1 file (new.bin)");
    run(&case.seed, &["reset", "--quiet", "--hard", "HEAD~1"]);
    case.assert_pushed(&git);

    #[cfg(unix)]
    {
        run(&shallow, &["switch", "--quiet", "-c", "side"]);
        case.sandbox.write(&shallow, "again.bin", &pointer("a"));
        case.sandbox.commit(&shallow, "again");
        let error = git.push(&git.open(&shallow).unwrap(), "side", Some("origin"), None).unwrap_err();
        assert!(format!("{error:#}").contains("again.bin"), "{error:#}");
    }
}

/// The new commits begin behind the branch that the remote has, so that the way back goes past its name into its history. A
/// pointer there is published.
#[test]
fn a_branch_that_begins_behind_the_remote_s_is_looked_at_from_there() {
    let case = case("lfs_push_behind");
    let git = engine();
    case.commit("old.bin", &pointer("a"));
    case.commit("c.txt", "c\n");
    case.commit("d.txt", "d\n");
    run(&case.seed, &["push", "--quiet", "origin", "main"]);
    run(&case.seed, &["switch", "--quiet", "-c", "feature", "main~1"]);
    let push = || git.push(&git.open(&case.seed).unwrap(), "feature", Some("origin"), None);
    case.commit("new.bin", &pointer("b"));
    let error = format!("{:#}", push().unwrap_err());
    assert!(error.contains("content of 1 file ") && error.contains(": new.bin. "), "{error}");
    run(&case.seed, &["rm", "--quiet", "new.bin"]);
    run(&case.seed, &["commit", "--quiet", "--amend", "--allow-empty", "-m", "nothing large"]);
    push().unwrap();
    assert_eq!(run(&case.remote, &["rev-parse", "feature"]), run(&case.seed, &["rev-parse", "feature"]));
}

/// Pushes whose way back comes to a commit without parents: the first one of a history, or where a shallow repository is cut
/// off. All its files are looked at, unless the remote has it. What a push names is what git-lfs would upload, no more and no less.
#[test]
fn a_push_that_comes_to_a_beginning_names_what_git_lfs_names() {
    let git = engine();
    // the remote has the pointer of the first commit, which the next one took away
    let begun = |name: &str| {
        let case = case(name);
        case.sandbox.write(&case.seed, "first.bin", &pointer("a"));
        run(&case.seed, &["add", "-A"]);
        run(&case.seed, &["commit", "--quiet", "--amend", "-m", "one"]);
        run(&case.seed, &["rm", "--quiet", "first.bin"]);
        case.sandbox.commit(&case.seed, "removed");
        case.commit("d.txt", "d\n");
        run(&case.seed, &["push", "--quiet", "--force", "origin", "main"]);
        case
    };
    let first = |folder: &Path| run(folder, &["rev-list", "--max-parents=0", "main"]).trim().to_string();
    let check = |what: &str, folder: &Path, remote: &str, names: &[&str]| {
        run(folder, &["config", "lfs.locksverify", "false"]);
        let branch = run(folder, &["branch", "--show-current"]).trim().to_string();
        let new = run(folder, &["rev-parse", "HEAD"]).trim().to_string();
        let update = format!("refs/heads/{branch} {new} refs/heads/{branch} {}\n", "0".repeat(new.len()));
        let theirs = common::run_input(folder, &update, &["lfs", "pre-push", "--dry-run", remote, "x"]);
        let mut theirs: Vec<&str> = theirs.lines().filter_map(|line| line.split(" => ").nth(1)).collect();
        theirs.sort_unstable();
        assert_eq!(theirs, names, "{what}: git-lfs");
        let pushed = git.push(&git.open(folder).unwrap(), &branch, Some(remote), None);
        if names.is_empty() {
            pushed.unwrap_or_else(|error| panic!("{what}: {error:#}"));
            return;
        }
        let error = format!("{:#}", pushed.unwrap_err());
        let files = if names.len() == 1 { "file" } else { "files" };
        assert!(names_files(&error, &format!("{} {files} ({})", names.len(), names.join(", "))), "{what}: {error}");
        assert!(error.contains("Nothing was pushed"), "{what}: {error}");
    };

    let known = begun("lfs_push_first_known");
    run(&known.seed, &["switch", "--quiet", "-c", "feature", &first(&known.seed)]);
    known.commit("t.txt", "t\n");
    check("a branch from the first commit", &known.seed, "origin", &[]);
    run(&known.seed, &["switch", "--quiet", "-c", "more", &first(&known.seed)]);
    known.commit("new.bin", &pointer("b"));
    check("and one with a pointer of its own", &known.seed, "origin", &["new.bin"]);

    let own = begun("lfs_push_first_own");
    run(&own.seed, &["switch", "--quiet", "--orphan", "own"]);
    own.commit("own.bin", &pointer("c"));
    run(&own.seed, &["rm", "--quiet", "own.bin"]);
    own.commit("e.txt", "e\n");
    check("a beginning of its own", &own.seed, "origin", &["own.bin"]);
    run(&own.seed, &["switch", "--quiet", "-c", "both", "main"]);
    run(&own.seed, &["merge", "--quiet", "--no-edit", "--allow-unrelated-histories", "own"]);
    check("a merge of it", &own.seed, "origin", &["own.bin"]);

    // the last commit of the shallow repository has the pointer, the next one took it away
    let shallow = begun("lfs_push_first_shallow");
    shallow.commit("edge.bin", &pointer("d"));
    run(&shallow.seed, &["rm", "--quiet", "edge.bin"]);
    shallow.sandbox.commit(&shallow.seed, "removed");
    run(&shallow.seed, &["push", "--quiet", "origin", "main"]);
    let folder = shallow.sandbox.path(&["shallow"]);
    let address = format!("file://{}", shallow.remote.to_string_lossy());
    run(&shallow.sandbox.root, &["clone", "--quiet", "--depth", "2", &address, folder.to_str().unwrap()]);
    run(&folder, &["remote", "set-url", "origin", shallow.remote.to_str().unwrap()]);
    run(&folder, &["switch", "--quiet", "-c", "feature", "main~1"]);
    shallow.sandbox.write(&folder, "t.txt", "t\n");
    shallow.sandbox.commit(&folder, "t");
    let empty = shallow.sandbox.path(&["empty.git"]);
    run(&shallow.sandbox.root, &["init", "--quiet", "--bare", empty.to_str().unwrap()]);
    run(&folder, &["remote", "add", "empty", empty.to_str().unwrap()]);
    check("a remote that lacks where it is cut off", &folder, "empty", &["edge.bin"]);
    check("a remote that has it", &folder, "origin", &[]);

    // a branch of the remote is known here by the name of a commit that is not here
    let gone = begun("lfs_push_first_gone");
    let id = "12".repeat(run(&gone.seed, &["rev-parse", "HEAD"]).trim().len() / 2);
    let name = gone.seed.join(".git/refs/remotes/origin/main");
    std::fs::write(&name, format!("{id}\n")).unwrap();
    run(&gone.seed, &["switch", "--quiet", "-c", "feature", &first(&gone.seed)]);
    gone.commit("t.txt", "t\n");
    check("the only branch that is known is not here", &gone.seed, "origin", &["first.bin"]);
}

/// `commits` commits after `main` of the remote on the branch `long`, which is then checked out as `main`. `file` says what
/// each writes: a name and a content.
fn long_history(case: &Case, commits: usize, file: &dyn Fn(usize) -> (&'static str, String)) {
    run(&case.seed, &["reset", "--quiet", "--hard", "origin/main"]);
    let mut stream = String::new();
    for at in 0..commits {
        let (name, content) = file(at);
        let from = if at == 0 { "from refs/heads/main^0\n" } else { "" };
        stream += &format!(
            "commit refs/heads/long\ncommitter T <t@example.invalid> {} +0000\ndata 1\nx\n{from}M 100644 inline {name}\ndata \
             {}\n{content}\n",
            1_700_000_000 + at,
            content.len()
        );
    }
    common::run_input(
        &case.seed,
        &stream,
        &["-c", "fastimport.unpackLimit=100000", "fast-import", "--quiet", "--force"],
    );
    run(&case.seed, &["reset", "--quiet", "--hard", "long"]);
}

/// However many commits are new, each is looked at, by one thread or several, and the message is the same.
#[test]
fn a_pointer_far_back_in_a_long_push_is_found() {
    let case = case("lfs_push_long");
    let git = engine();
    for commits in [200, 700] {
        long_history(&case, commits, &|at| match at {
            3 => ("folder/big.bin", pointer("a")),
            4 => ("folder/big.bin", "no pointer any more\n".to_string()),
            // (the same content again under other names: the first one is named)
            90 => ("a.bin", pointer("a")),
            150 => ("other.bin", pointer("b")),
            _ => ("n.txt", format!("{at}\n")),
        });
        let said = [Some(1), Some(4), None].map(|workers| {
            sgd_core::native_write::worktree_writer::set_workers(workers);
            let error = format!("{:#}", case.push(&git).unwrap_err());
            sgd_core::native_write::worktree_writer::set_workers(None);
            error
        });
        assert!(said[0].contains("content of 2 files ") && said[0].contains("other.bin"), "{commits}: {}", said[0]);
        assert!(said[0] == said[1] && said[0] == said[2], "{commits}: {said:#?}");
    }
}

/// One content that many commits bring under names of their own is one file in the message, and always by the same name.
#[test]
fn a_pointer_with_many_names_is_named_the_same_by_any_number_of_threads() {
    const NAMES: [&str; 6] = ["f.bin", "b.bin", "e.bin", "a.bin", "d.bin", "c.bin"];
    let case = case("lfs_push_names");
    let git = engine();
    long_history(&case, 900, &|at| match at % 7 {
        6 => ("n.txt", format!("{at}\n")),
        // (it comes, goes and comes again, in turns under each name)
        name if at / 7 % 2 == 0 => (NAMES[name], pointer("a")),
        name => (NAMES[name], format!("{at}\n")),
    });
    let said = |workers: usize| {
        sgd_core::native_write::worktree_writer::set_workers(Some(workers));
        let error = format!("{:#}", case.push(&git).unwrap_err());
        sgd_core::native_write::worktree_writer::set_workers(None);
        error
    };
    let alone = said(1);
    assert!(alone.contains("content of 1 file "), "{alone}");
    for _ in 0..10 {
        assert_eq!(said(8), alone);
    }
}

/// A folder of one of the new commits is damaged, of the newest, the oldest or one between: whichever thread meets it, the
/// push stops and says why. (When it is the last one looked at, every other commit has its answer.)
#[test]
fn what_cannot_be_read_stops_a_long_push() {
    let case = case("lfs_push_damaged");
    let git = engine();
    long_history(&case, 700, &|at| ("folder/n.txt", format!("{at}\n")));
    let before = case.there();
    for commit in ["long", "long~350", "long~699"] {
        let tree = run(&case.seed, &["rev-parse", &format!("{commit}:folder")]).trim().to_string();
        let object = case.seed.join(".git/objects").join(&tree[..2]).join(&tree[2..]);
        // (it is moved away, as Git makes it read-only)
        let whole = case.sandbox.path(&["whole"]);
        std::fs::rename(&object, &whole).unwrap();
        std::fs::write(&object, b"no object").unwrap();
        for workers in [1, 4] {
            sgd_core::native_write::worktree_writer::set_workers(Some(workers));
            let error = format!("{:#}", case.push(&git).unwrap_err());
            sgd_core::native_write::worktree_writer::set_workers(None);
            let says = error.contains("the files of the commits to push could not be read")
                && error.contains("nothing was pushed")
                && !error.contains("not every commit");
            assert!(says, "{commit}, {workers}: {error}");
            assert_eq!(case.there(), before);
        }
        std::fs::remove_file(&object).unwrap();
        std::fs::rename(&whole, &object).unwrap();
    }
    case.push(&git).unwrap();
}

/// The hook that uploads runs before the push finds out that it can't read something, as with Git: its work is done, and its word
/// counts first.
#[test]
fn a_hook_that_uploads_runs_before_what_cannot_be_read_is_told() {
    let case = case("lfs_push_damaged_hook");
    let git = engine();
    if !sgd_core::native_write::hooks::shell_available(&git) {
        println!("SKIPPED: no sh");
        return;
    }
    let record = case.sandbox.path(&["record.txt"]);
    let shown = record.to_string_lossy().replace('\\', "/");
    case.commit("folder/n.txt", "n\n");
    let before = case.there();
    let tree = run(&case.seed, &["rev-parse", "main:folder"]).trim().to_string();
    let object = case.seed.join(".git/objects").join(&tree[..2]).join(&tree[2..]);
    std::fs::rename(&object, case.sandbox.path(&["whole"])).unwrap();
    std::fs::write(&object, b"no object").unwrap();
    let hook = case.seed.join(".git").join("hooks").join("pre-push");
    for (exit, says) in [(0, "the files of the commits to push could not be read"), (3, "pre-push")] {
        // (it ends before it comes to git-lfs, which reads the folder too)
        install(&hook, &format!("#!/bin/sh\ncat >> '{shown}'\nexit {exit}\ngit lfs pre-push \"$@\"\n"));
        let line = {
            let theirs = common::command().args(["push", "origin", "main"]).current_dir(&case.seed).output().unwrap();
            assert!(!theirs.status.success(), "{exit}: Git pushed what it can't read");
            let line = std::fs::read_to_string(&record).unwrap();
            std::fs::remove_file(&record).unwrap();
            line
        };
        assert!(line.starts_with("refs/heads/main ") && line.lines().count() == 1, "{exit}: {line}");
        let error = case.push(&git).unwrap_err();
        assert_eq!(std::fs::read_to_string(&record).unwrap_or_default(), line, "{exit}: {error:#}");
        std::fs::remove_file(&record).unwrap();
        assert!(format!("{error:#}").contains(says), "{exit}: {error:#}");
        assert_eq!(sgd_core::native_write::hooks::hook_failed(&error).is_some(), exit != 0, "{exit}: {error:#}");
        assert_eq!(case.there(), before);
    }
}

/// In a partial clone files of the history are missing. The look reads what the push sends, and nothing is asked for them.
#[test]
fn a_push_from_a_partial_clone_brings_nothing_here() {
    let case = case("lfs_push_partial");
    let git = engine();
    case.commit("a.txt", "another\n");
    run(&case.seed, &["push", "--quiet", "origin", "main"]);
    run(&case.remote, &["config", "uploadpack.allowFilter", "true"]);
    run(&case.remote, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    let path = case.remote.to_string_lossy().replace('\\', "/");
    let address = format!("file://{}{path}", if path.starts_with('/') { "" } else { "/" });
    for filter in ["blob:none", "tree:0"] {
        let clone = case.sandbox.path(&[&filter.replace(':', "-")]);
        run(
            &case.sandbox.root,
            &["clone", "--quiet", &format!("--filter={filter}"), &address, clone.to_str().unwrap()],
        );
        let missing = || run(&clone, &["rev-list", "--objects", "--all", "--missing=print"]).matches('?').count();
        let lacks = missing();
        assert!(lacks > 0, "{filter}: the premise, a file is not here");
        let location = git.open(&clone).unwrap();
        // (its size is that of a pointer, so it is read)
        case.sandbox.write(&clone, "near.txt", &format!("{filter}\n{}", pointer("a").replace("size", "length")));
        case.sandbox.commit(&clone, "new");
        git.push(&location, "main", None, None).unwrap();
        assert_eq!(case.there(), run(&clone, &["rev-parse", "main"]).trim(), "{filter}");
        assert_eq!(missing(), lacks, "{filter}: something was brought");
        // a pointer is found as anywhere
        case.sandbox.write(&clone, "big.bin", &pointer("b"));
        case.sandbox.commit(&clone, "large");
        let error = format!("{:#}", git.push(&location, "main", None, None).unwrap_err());
        assert!(names_files(&error, "1 file (big.bin)"), "{filter}: {error}");
        assert_eq!(missing(), lacks, "{filter}: something was brought");
        run(&clone, &["reset", "--quiet", "--hard", "origin/main"]);
    }
    // a new commit with a file that is not here: Git would bring it first
    let clone = case.sandbox.path(&["blob-none"]);
    run(&clone, &["fetch", "--quiet"]);
    run(&clone, &["reset", "--quiet", "--hard", "origin/main"]);
    let first = run(&clone, &["rev-list", "--max-parents=0", "main"]).trim().to_string();
    let missing = || run(&clone, &["rev-list", "--objects", "--all", "--missing=print"]).matches('?').count();
    let lacks = missing();
    let old = run(&clone, &["commit-tree", "-p", "main", "-m", "as at first", &format!("{first}^{{tree}}")]);
    run(&clone, &["update-ref", "refs/heads/main", old.trim()]);
    let before = case.there();
    let error = format!("{:#}", git.push(&git.open(&clone).unwrap(), "main", None, None).unwrap_err());
    let blob = run(&clone, &["rev-parse", &format!("{first}:a.txt")]);
    let said = format!("The push was stopped: object {} is missing. The remote was not changed.", blob.trim());
    assert!(error.starts_with(&said), "{error}");
    assert_eq!((case.there(), missing()), (before, lacks), "{error}");
}

/// `git remote add` refuses a remote `origin/stream` beside `origin`, but a configuration can have both. What only the one
/// has is new to the other, though its branch is `refs/remotes/origin/stream/main`. git-lfs says so too.
#[test]
fn a_remote_whose_name_goes_on_after_a_slash_is_another_one() {
    let case = case("lfs_push_nested");
    let git = engine();
    let stream = case.sandbox.path(&["stream.git"]);
    run(&case.sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", stream.to_str().unwrap()]);
    run(&case.seed, &["config", "remote.origin/stream.url", stream.to_str().unwrap()]);
    run(&case.seed, &["config", "remote.origin/stream.fetch", "+refs/heads/*:refs/remotes/origin/stream/*"]);
    for commits in [5, 400] {
        long_history(&case, commits, &|at| match at {
            2 => ("big.bin", pointer("a")),
            _ => ("n.txt", format!("{at}\n")),
        });
        run(&case.seed, &["push", "--quiet", "--force", "origin/stream", "main"]);
        run(&case.seed, &["rev-parse", "--verify", "refs/remotes/origin/stream/main"]);
        let [new, old] =
            ["long", "refs/remotes/origin/main"].map(|name| run(&case.seed, &["rev-parse", name]).trim().to_string());
        let update = format!("refs/heads/main {new} refs/heads/main {old}\n");
        run(&case.seed, &["config", "lfs.locksverify", "false"]);
        let theirs = common::run_input(&case.seed, &update, &["lfs", "pre-push", "--dry-run", "origin", "x"]);
        assert!(theirs.contains("big.bin"), "git-lfs would upload it: {theirs}");
        case.assert_refused(&git, "1 file (big.bin)");
    }
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
