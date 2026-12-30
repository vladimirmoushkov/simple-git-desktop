//! `pull_with_progress` without a Git program (T7b, item 4, first half): the fetch of the branch's remote and what
//! `git pull --ff-only --no-rebase` then decides, word for word. Every case makes two clones of one repository, changes
//! both the same way, lets the installed Git pull in one and the engine in the other, and compares the sentences (the tail
//! of Git's text: its fetch report comes first) and the state: HEAD, the references and the working folder. A fast-forward
//! moves the branch, the index and the working folder as Git does (the later tests; `native_pull_random` compares them for
//! random repositories); what stops it is refused in Git's words, with the repository as the fetch left it.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const NO_SYSTEM: [(&str, &str); 1] = [("GIT_CONFIG_NOSYSTEM", "1")];
const FIXED_DATES: [(&str, &str); 2] =
    [("GIT_AUTHOR_DATE", "2026-01-02T03:04:05+0000"), ("GIT_COMMITTER_DATE", "2026-01-02T03:04:05+0000")];

fn native() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-pull-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Git's pull in `clone`: whether it worked, and what it printed.
fn git_pull(clone: &Path) -> (bool, String) {
    let temp = std::env::temp_dir();
    let output = common::command()
        .arg("-C")
        .arg(clone)
        .current_dir(clone)
        .args(["pull", "--progress", "--ff-only", "--no-rebase"])
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .output()
        .expect("run git pull");
    let said = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    (output.status.success(), said.replace("\r\n", "\n").trim().to_string())
}

fn state(clone: &Path) -> String {
    common::cache_tree::assert_right(clone);
    format!(
        "{}\n{}\n{}",
        run(clone, &["rev-parse", "HEAD"]),
        run(clone, &["for-each-ref", "--format=%(refname) %(objectname)"]),
        run(clone, &["status", "--porcelain"])
    )
}

/// One case: `on_server` changes the server's repository, `on_clone` both clones, after they were made.
fn case(name: &str, on_server: impl Fn(&Sandbox, &Path), on_clone: impl Fn(&Path)) -> (bool, String, String, String) {
    let sandbox = Sandbox::new(name);
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.commit(&server, "one");
    let oracle = sandbox.path(&["oracle"]);
    let ours = sandbox.path(&["ours"]);
    for clone in [&oracle, &ours] {
        run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(clone)]);
    }
    on_server(&sandbox, &server);
    for clone in [&oracle, &ours] {
        on_clone(clone);
    }
    let (worked, said) = git_pull(&oracle);
    let git = native();
    let location = git.open(&ours).unwrap();
    let attempts = Git::cli_attempts_total();
    let outcome = git.pull_with_progress(&location, None, &Cancel::new(), None);
    assert_eq!(Git::cli_attempts_total(), attempts, "{name}: the engine tried the command line");
    assert_eq!(git.processes_started(), 0, "{name}: the engine started a Git program");
    let ours_said = match &outcome {
        Ok(()) => String::new(),
        Err(error) => format!("{error:#}"),
    };
    assert_eq!(worked, outcome.is_ok(), "{name}: Git said {said:?}, the engine {ours_said:?}");
    // the same references afterwards (the fetch wrote them in both), the same HEAD
    let (a, b) = (state(&oracle), state(&ours));
    drop(sandbox);
    (worked, said, ours_said, format!("{a}\n---\n{b}"))
}

/// Git stopped for this reason, and the engine says so in its own words, without a command to type.
fn says(name: &str, (git_said, git_reason): (&str, &str), (ours, our_reason): (&str, &str)) {
    assert!(git_said.contains(git_reason), "{name}: Git said\n{git_said}");
    assert!(ours.contains(our_reason), "{name}: the engine said\n{ours}");
    assert!(!ours.contains("git ") && !ours.contains("hint:"), "{name}: the engine said\n{ours}");
}

fn same_state(name: &str, both: &str) {
    let (a, b) = both.split_once("\n---\n").unwrap();
    assert_eq!(a, b, "{name}: the two clones differ afterwards");
}

fn commit_on(sandbox: &Sandbox, repo: &Path, file: &str, message: &str) {
    sandbox.write(repo, file, message);
    sandbox.commit(repo, message);
}

#[test]
fn up_to_date_is_not_an_error() {
    let (worked, _, ours, both) = case("pull_uptodate", |_, _| {}, |_| {});
    assert!(worked && ours.is_empty());
    same_state("up to date", &both);
}

/// What the row says where a pull finds that both sides have new commits.
const DIVERGED: &str = "This branch and its upstream have diverged. What was fetched is here; Merge in the sync button \
joins the two.\n\n";
const DIVERGED_WITH_REBASE: &str = "This branch and its upstream have diverged. What was fetched is here. Your Git \
settings ask a pull to rebase, which the app does not do: Merge in the sync button makes a merge commit instead.\n\n";

#[test]
fn a_diverged_branch_is_refused() {
    let sandbox_files = |sandbox: &Sandbox, server: &Path| commit_on(sandbox, server, "s.txt", "server two");
    let (worked, said, ours, both) = case("pull_diverged", sandbox_files, |clone| {
        std::fs::write(clone.join("l.txt"), "local\n").unwrap();
        run(clone, &["add", "-A"]);
        // the same commit in both clones: the dates are fixed, so the ids are the same (and the two states compare equal)
        run_with(&FIXED_DATES, clone, &["commit", "--quiet", "-m", "local"]);
    });
    assert!(!worked);
    says("diverged", (&said, "Diverging branches"), (&ours, DIVERGED));
    assert!(ours.ends_with("fatal: Not possible to fast-forward, aborting."), "{ours}");
    same_state("diverged", &both);
}

#[test]
fn a_diverged_branch_whose_settings_ask_for_a_rebase_is_told_that_the_app_merges() {
    let cases: [(&[(&str, &str)], &str); 6] = [
        (&[("pull.rebase", "true")], DIVERGED_WITH_REBASE),
        (&[("pull.rebase", "merges")], DIVERGED_WITH_REBASE),
        (&[("branch.main.rebase", "interactive")], DIVERGED_WITH_REBASE),
        (&[("pull.rebase", "true"), ("branch.main.rebase", "false")], DIVERGED),
        (&[("pull.rebase", "false")], DIVERGED),
        (&[("pull.rebase", "false"), ("branch.main.rebase", "true")], DIVERGED_WITH_REBASE),
    ];
    for (index, (settings, expected)) in cases.into_iter().enumerate() {
        let name = format!("pull_diverged_rebase_{index}");
        let server_commit = |sandbox: &Sandbox, server: &Path| commit_on(sandbox, server, "s.txt", "server two");
        let (worked, _, ours, both) = case(&name, server_commit, |clone| {
            std::fs::write(clone.join("l.txt"), "local\n").unwrap();
            run(clone, &["add", "-A"]);
            run_with(&FIXED_DATES, clone, &["commit", "--quiet", "-m", "local"]);
            for (key, value) in settings {
                run(clone, &["config", key, value]);
            }
        });
        // (the app pulls with --no-rebase, so Git stops here too)
        assert!(!worked, "{settings:?}");
        assert!(ours.starts_with(expected), "{settings:?}: {ours}");
        same_state(&name, &both);
    }
}

#[test]
fn a_branch_with_no_tracking_information_says_so() {
    let (worked, said, ours, both) = case(
        "pull_nottracking",
        |_, _| {},
        |clone| {
            run(clone, &["branch", "--unset-upstream"]);
        },
    );
    assert!(!worked);
    says("no tracking", (&said, "no tracking information"), (&ours, "follows no branch of a remote"));
    same_state("no tracking", &both);
}

#[test]
fn a_merge_reference_the_server_does_not_have_is_named() {
    let (worked, said, ours, both) = case(
        "pull_missingref",
        |_, _| {},
        |clone| {
            run(clone, &["config", "branch.main.merge", "refs/heads/nope"]);
        },
    );
    assert!(!worked);
    says("missing ref", (&said, "'refs/heads/nope'"), (&ours, "'refs/heads/nope'"));
    same_state("missing ref", &both);
}

#[test]
fn a_detached_head_is_not_a_branch() {
    let (worked, said, ours, both) = case(
        "pull_detached",
        |_, _| {},
        |clone| {
            run(clone, &["checkout", "--quiet", "--detach"]);
        },
    );
    assert!(!worked);
    says("detached", (&said, "not currently on a branch"), (&ours, "No branch is checked out"));
    same_state("detached", &both);
}

#[test]
fn several_merge_references_cannot_be_fast_forwarded() {
    let (worked, said, ours, both) = case(
        "pull_several",
        |_, server| {
            run(server, &["branch", "other"]);
        },
        |clone| {
            run(clone, &["config", "--add", "branch.main.merge", "refs/heads/other"]);
        },
    );
    assert!(!worked);
    says(
        "several",
        (&said, "Cannot fast-forward to multiple branches."),
        (&ours, "fatal: Cannot fast-forward to multiple branches."),
    );
    same_state("several", &both);
}

/// A pair of clones of one server that the server then moves ahead of: what Git pulls into `oracle` and the engine into
/// `ours`.
struct Pair {
    sandbox: Sandbox,
    server: PathBuf,
    oracle: PathBuf,
    ours: PathBuf,
}

fn pair(name: &str, on_server: impl Fn(&Sandbox, &Path), on_clone: impl Fn(&Path)) -> Pair {
    let sandbox = Sandbox::new(name);
    let server = sandbox.init("server");
    sandbox.write(&server, "a.txt", "a\n");
    sandbox.write(&server, "keep.txt", "keep\n");
    sandbox.write(&server, "gone.txt", "gone\n");
    sandbox.write(&server, "sub/deep.txt", "deep\n");
    sandbox.commit(&server, "one");
    let oracle = sandbox.path(&["oracle"]);
    let ours = sandbox.path(&["ours"]);
    for clone in [&oracle, &ours] {
        run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(clone)]);
    }
    on_server(&sandbox, &server);
    for clone in [&oracle, &ours] {
        on_clone(clone);
    }
    Pair { sandbox, server, oracle, ours }
}

/// The server's second commit: a changed file, a removed file, a new one in a new folder.
fn move_ahead(sandbox: &Sandbox, server: &Path) {
    sandbox.write(server, "a.txt", "a changed\n");
    std::fs::remove_file(server.join("gone.txt")).unwrap();
    sandbox.write(server, "new/inner.txt", "inner\n");
    sandbox.commit(server, "two");
}

/// What the pull has to say on standard error, and whether it worked.
fn git_pull_stderr(clone: &Path) -> (bool, String) {
    let temp = std::env::temp_dir();
    let output = common::command()
        .arg("-C")
        .arg(clone)
        .current_dir(clone)
        .args(["pull", "--progress", "--ff-only", "--no-rebase"])
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .output()
        .expect("run git pull");
    let said = String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n");
    // Git prints "Updating <old>..<new>" on standard output, before it refuses for local changes or untracked files; piped,
    // that line comes out later than the error. In the order Git means: in front of the refusal.
    let out = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let said = match (out.lines().find(|line| line.starts_with("Updating ")), said.find("error: ")) {
        (Some(updating), Some(at)) if !output.status.success() => {
            let mut text = said.clone();
            text.insert_str(at, &format!("{updating}\n"));
            text
        }
        _ => said,
    };
    (output.status.success(), said.trim().to_string())
}

/// The engine, with the places of Git for Windows (the hooks need its `sh`), and no system configuration file.
fn native_with_shell() -> Git {
    common::git_executable();
    let mut variables = vec![("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string())];
    for name in ["ProgramFiles", "LOCALAPPDATA"] {
        if let Ok(value) = std::env::var(name) {
            variables.push((name.to_string(), value));
        }
    }
    common::native(variables)
}

fn engine_pull(ours: &Path) -> (Git, anyhow::Result<()>) {
    engine_pull_with(native(), ours)
}

fn engine_pull_with(git: Git, ours: &Path) -> (Git, anyhow::Result<()>) {
    let location = git.open(ours).unwrap();
    let attempts = Git::cli_attempts_total();
    let outcome = git.pull_with_progress(&location, None, &Cancel::new(), None);
    assert_eq!(Git::cli_attempts_total(), attempts, "the engine tried the command line");
    assert_eq!(git.processes_started(), 0, "the engine started a Git program");
    (git, outcome)
}

fn files_of(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, folder: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            let name = text(path.strip_prefix(root).unwrap());
            if name == ".git" {
                continue;
            }
            if entry.metadata().unwrap().is_dir() {
                out.insert(format!("{name}/"), Vec::new());
                walk(root, &path, out);
            } else {
                out.insert(name, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = Default::default();
    walk(root, root, &mut out);
    out
}

/// A reflog without its times.
fn reflog(clone: &Path, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(clone.join(".git/logs").join(name)).unwrap_or_default();
    text.lines()
        .map(|line| {
            let (head, message) = line.split_once('\t').unwrap_or((line, ""));
            let mut parts: Vec<&str> = head.split(' ').collect();
            parts.truncate(parts.len().saturating_sub(2));
            format!("{}\t{message}", parts.join(" "))
        })
        .collect()
}

fn orig_head(clone: &Path) -> Option<String> {
    std::fs::read_to_string(clone.join(".git/ORIG_HEAD")).ok().map(|text| text.trim().to_string())
}

/// What a pull must leave the same in both clones.
fn assert_same_clones(name: &str, oracle: &Path, ours: &Path) {
    assert_eq!(files_of(oracle), files_of(ours), "{name}: the working folders differ");
    for args in [
        &["ls-files", "--stage"][..],
        &["status", "--porcelain"][..],
        &["rev-parse", "HEAD"][..],
        &["for-each-ref", "--format=%(refname) %(objectname)"][..],
    ] {
        assert_eq!(run(oracle, args), run(ours, args), "{name}: `git {}` differs", args.join(" "));
    }
    for log in ["HEAD", "refs/heads/main", "refs/remotes/origin/main"] {
        assert_eq!(reflog(oracle, log), reflog(ours, log), "{name}: the reflog of {log} differs");
    }
    assert_eq!(orig_head(oracle), orig_head(ours), "{name}: ORIG_HEAD differs");
}

fn no_leftovers(name: &str, ours: &Path) {
    let left: Vec<String> = std::fs::read_dir(ours.join(".git"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|file| file.ends_with(".lock") || file.starts_with("sgd-") || file.starts_with("index.sgd"))
        .collect();
    assert!(left.is_empty(), "{name}: left behind: {left:?}");
}

/// The branch, the index, the working folder, ORIG_HEAD and the reflogs are what Git leaves (also the new reflog text of
/// the fetch inside a pull), and nothing is left behind.
#[test]
fn a_fast_forward_moves_the_branch_the_index_and_the_files_as_git_does() {
    let pair = pair("pull_ff_moves", move_ahead, |_| {});
    let before = run(&pair.ours, &["rev-parse", "HEAD"]);
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull(&pair.ours);
    outcome.expect("the engine's pull");
    assert_same_clones("fast-forward", &pair.oracle, &pair.ours);
    assert_ne!(run(&pair.ours, &["rev-parse", "HEAD"]), before, "HEAD did not move");
    assert_eq!(run(&pair.ours, &["rev-parse", "HEAD"]), run(&pair.server, &["rev-parse", "HEAD"]));
    assert_eq!(std::fs::read_to_string(pair.ours.join("a.txt")).unwrap(), "a changed\n");
    assert!(!pair.ours.join("gone.txt").exists() && pair.ours.join("new/inner.txt").exists());
    assert_eq!(orig_head(&pair.ours), Some(before.trim().to_string()));
    assert_eq!(
        reflog(&pair.ours, "refs/heads/main")
            .last()
            .map(String::as_str)
            .and_then(|line| line.split_once('\t'))
            .map(|x| x.1),
        Some("pull --progress --ff-only --no-rebase: Fast-forward")
    );
    no_leftovers("fast-forward", &pair.ours);
    // nothing shows as changed: the index holds the files as they are
    assert!(run(&pair.ours, &["status", "--porcelain"]).trim().is_empty());
    drop(pair.sandbox);
}

/// A pull that takes away the attributes the files were written with (CRLF by `eol=crlf`). Git's fast-forward refreshes the
/// index first, by the old attributes: an entry as new as the index ("racily clean") is found clean there and written as it
/// is, so the files stay clean on both sides of that second. The time of the index is set for each case.
#[test]
fn a_fast_forward_that_drops_an_eol_rule_leaves_the_files_clean_as_git_does() {
    for racy in [true, false] {
        let sandbox = Sandbox::new("pull_drops_eol");
        let server = sandbox.init_with("server", false);
        sandbox.write(&server, ".gitattributes", "*.txt text eol=crlf\n");
        sandbox.write(&server, "a.txt", "a\n");
        sandbox.write(&server, "keep.txt", "keep\n");
        sandbox.commit(&server, "one");
        let (oracle, ours) = (sandbox.path(&["oracle"]), sandbox.path(&["ours"]));
        for clone in [&oracle, &ours] {
            run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(clone)]);
            assert_eq!(std::fs::read(clone.join("keep.txt")).unwrap(), b"keep\r\n", "fixture: Git writes CRLF");
            let written = std::fs::metadata(clone.join("keep.txt")).unwrap().modified().unwrap();
            let second = std::time::Duration::from_secs(1);
            let index = std::fs::File::options().write(true).open(clone.join(".git/index")).unwrap();
            index.set_modified(if racy { written - second } else { written + 5 * second }).unwrap();
        }
        sandbox.write(&server, "a.txt", "a changed\n");
        std::fs::remove_file(server.join(".gitattributes")).unwrap();
        sandbox.commit(&server, "two");
        // the index the pull writes is newer than the files, or the status after it reads them whatever the entries say
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let (worked, said) = git_pull_stderr(&oracle);
        assert!(worked, "{said}");
        let (_, outcome) = engine_pull(&ours);
        outcome.expect("the engine's pull");
        assert_eq!(run(&oracle, &["status", "--porcelain"]).trim(), "", "Git's own pull leaves the files clean");
        assert_same_clones(&format!("an eol rule dropped, racy: {racy}"), &oracle, &ours);
        assert_eq!(run(&ours, &["diff-files", "--name-only"]).trim(), "", "racy: {racy}");
    }
}

/// A file with local changes that the pull would replace: Git's words, nothing changed but ORIG_HEAD, which Git leaves
/// behind when it refuses for local changes or untracked files, and so does the engine.
#[test]
fn a_dirty_file_the_pull_would_overwrite_is_refused_in_git_s_words_and_nothing_changes() {
    let dirty = |clone: &Path| std::fs::write(clone.join("a.txt"), "local\n").unwrap();
    let pair = pair("pull_ff_dirty", move_ahead, dirty);
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(!worked);
    let before =
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]));
    let (_, outcome) = engine_pull(&pair.ours);
    let ours = format!("{:#}", outcome.unwrap_err());
    assert!(said.contains(ours.trim()), "Git said\n{said}\nthe engine said\n{ours}");
    assert!(
        ours.contains("error: Your local changes to the following files would be overwritten by merge:\n\ta.txt\n"),
        "{ours}"
    );
    assert_eq!(
        before,
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]))
    );
    assert_eq!(std::fs::read_to_string(pair.ours.join("a.txt")).unwrap(), "local\n");
    assert!(orig_head(&pair.oracle).is_some(), "Git did not leave ORIG_HEAD");
    assert_eq!(orig_head(&pair.ours), orig_head(&pair.oracle), "ORIG_HEAD after the refusal");
    assert_eq!(reflog(&pair.ours, "refs/heads/main"), reflog(&pair.oracle, "refs/heads/main"));
    // the fetch happened, as in Git
    assert_eq!(run(&pair.ours, &["rev-parse", "origin/main"]), run(&pair.server, &["rev-parse", "main"]));
    no_leftovers("dirty", &pair.ours);
    drop(pair.sandbox);
}

#[test]
fn an_untracked_file_in_the_way_is_refused_in_git_s_words_and_kept() {
    let in_the_way = |clone: &Path| {
        std::fs::create_dir_all(clone.join("new")).unwrap();
        std::fs::write(clone.join("new/inner.txt"), "mine\n").unwrap();
    };
    let pair = pair("pull_ff_untracked", move_ahead, in_the_way);
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(!worked);
    let (_, outcome) = engine_pull(&pair.ours);
    let ours = format!("{:#}", outcome.unwrap_err());
    assert!(said.contains(ours.trim()), "Git said\n{said}\nthe engine said\n{ours}");
    assert!(ours.contains("untracked working tree files would be overwritten by merge:\n\tnew/inner.txt\n"), "{ours}");
    assert_eq!(std::fs::read_to_string(pair.ours.join("new/inner.txt")).unwrap(), "mine\n");
    assert_eq!(
        std::fs::read_to_string(pair.ours.join("a.txt")).unwrap(),
        "a\n",
        "a file was changed by a refused pull"
    );
    assert!(pair.ours.join("gone.txt").exists());
    assert_eq!(orig_head(&pair.ours), orig_head(&pair.oracle), "ORIG_HEAD after the refusal");
    assert!(orig_head(&pair.ours).is_some());
    drop(pair.sandbox);
}

#[test]
fn a_staged_change_to_a_file_the_pull_changes_is_refused_in_git_s_words() {
    let staged = |clone: &Path| {
        std::fs::write(clone.join("a.txt"), "staged\n").unwrap();
        run(clone, &["add", "a.txt"]);
    };
    let pair = pair("pull_ff_staged", move_ahead, staged);
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(!worked);
    let index = run(&pair.ours, &["ls-files", "--stage"]);
    let (_, outcome) = engine_pull(&pair.ours);
    let ours = format!("{:#}", outcome.unwrap_err());
    assert!(said.contains(ours.trim()), "Git said\n{said}\nthe engine said\n{ours}");
    assert_eq!(run(&pair.ours, &["ls-files", "--stage"]), index);
    assert_eq!(orig_head(&pair.ours), orig_head(&pair.oracle), "ORIG_HEAD after the refusal");
    assert!(orig_head(&pair.ours).is_some());
    drop(pair.sandbox);
}

/// Blobs with CRLF under `* text eol=crlf` do not come back to the same blob, so Git itself shows the files as modified
/// right after a clone and refuses to pull over one the pull changes. The engine refuses in the same words, whether the
/// pull comes seconds after the clone or later.
#[test]
fn crlf_blobs_under_a_crlf_rule_are_refused_by_both_when_the_pull_changes_one() {
    let sandbox = Sandbox::new("pull_ff_crlf_blob");
    let server = sandbox.init("server");
    let raw = |name: &str, text: &str| {
        let path = server.join("raw.tmp");
        std::fs::write(&path, text).unwrap();
        let blob = run(&server, &["hash-object", "-w", "--no-filters", "raw.tmp"]).trim().to_string();
        std::fs::remove_file(path).unwrap();
        run(&server, &["update-index", "--add", "--cacheinfo", &format!("100644,{blob},{name}")]);
    };
    sandbox.write(&server, ".gitattributes", "* text eol=crlf\n");
    run(&server, &["add", ".gitattributes"]);
    raw("f1.txt", "a\r\nb\r\n");
    raw("f2.txt", "c\r\nd\r\n");
    run(&server, &["commit", "--quiet", "-m", "one"]);
    let oracle = sandbox.path(&["oracle"]);
    let ours = sandbox.path(&["ours"]);
    for clone in [&oracle, &ours] {
        run_with(&NO_SYSTEM, &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&server), &text(clone)]);
    }
    raw("f1.txt", "a\r\nb\r\nmore\r\n");
    run(&server, &["commit", "--quiet", "-m", "two"]);
    let (worked, said) = git_pull_stderr(&oracle);
    assert!(!worked, "Git pulled over files it shows as modified: {said}");
    let before = (run(&ours, &["rev-parse", "HEAD"]), files_of(&ours), run(&ours, &["ls-files", "--stage"]));
    let (_, outcome) = engine_pull(&ours);
    let refusal = format!("{:#}", outcome.unwrap_err());
    assert!(said.contains(refusal.trim()), "Git said\n{said}\nthe engine said\n{refusal}");
    assert!(refusal.contains("would be overwritten by merge:\n\tf1.txt\n"), "{refusal}");
    assert_eq!(before, (run(&ours, &["rev-parse", "HEAD"]), files_of(&ours), run(&ours, &["ls-files", "--stage"])));
    assert_eq!(orig_head(&ours), orig_head(&oracle));
    assert_eq!(run(&ours, &["status", "--porcelain"]), run(&oracle, &["status", "--porcelain"]));
    drop(sandbox);
}

/// What the pull does not touch is carried over: a dirty file, a staged change, untracked and ignored files, as Git does.
#[test]
fn local_work_the_pull_does_not_touch_is_carried_over() {
    let work = |clone: &Path| {
        std::fs::write(clone.join("keep.txt"), "dirty\n").unwrap();
        std::fs::write(clone.join("sub/deep.txt"), "staged\n").unwrap();
        run(clone, &["add", "sub/deep.txt"]);
        std::fs::write(clone.join("loose.txt"), "untracked\n").unwrap();
        std::fs::write(clone.join(".git/info/exclude"), "*.ign\n").unwrap();
        std::fs::write(clone.join("x.ign"), "ignored\n").unwrap();
    };
    let pair = pair("pull_ff_carried", move_ahead, work);
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull(&pair.ours);
    outcome.expect("the engine's pull");
    assert_same_clones("carried over", &pair.oracle, &pair.ours);
    assert_eq!(std::fs::read_to_string(pair.ours.join("keep.txt")).unwrap(), "dirty\n");
    drop(pair.sandbox);
}

/// A file the pull changes that is missing from the working folder comes back, as in Git.
#[test]
fn a_changed_file_that_was_deleted_from_the_working_folder_comes_back() {
    let pair = pair("pull_ff_deleted", move_ahead, |clone| std::fs::remove_file(clone.join("a.txt")).unwrap());
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull(&pair.ours);
    outcome.expect("the engine's pull");
    assert_same_clones("deleted", &pair.oracle, &pair.ours);
    drop(pair.sandbox);
}

/// An executable bit, a conversion (`core.autocrlf` with a CRLF file) and a changed attribute file, through the same pull.
#[test]
fn conversions_and_modes_come_out_as_git_writes_them() {
    let on_server = |sandbox: &Sandbox, server: &Path| {
        sandbox.write(server, ".gitattributes", "*.crlf text eol=crlf\n*.lf text eol=lf\n");
        sandbox.write_bytes(server, "w.crlf", b"one\ntwo\n");
        sandbox.write_bytes(server, "u.lf", b"one\ntwo\n");
        sandbox.write(server, "run.sh", "#!/bin/sh\n");
        run(server, &["add", "-A"]);
        run(server, &["update-index", "--chmod=+x", "run.sh"]);
        run(server, &["commit", "--quiet", "-m", "two"]);
    };
    let pair = pair("pull_ff_convert", on_server, |clone| {
        run(clone, &["config", "core.autocrlf", "true"]);
    });
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull(&pair.ours);
    outcome.expect("the engine's pull");
    assert_same_clones("convert", &pair.oracle, &pair.ours);
    assert_eq!(std::fs::read(pair.ours.join("w.crlf")).unwrap(), b"one\r\ntwo\r\n");
    drop(pair.sandbox);
}

/// A submodule pointer that moves: the index entry follows, no file of the submodule's folder is touched.
#[test]
fn a_submodule_pointer_and_a_new_one_are_moved_as_git_moves_them() {
    let on_server = |sandbox: &Sandbox, server: &Path| {
        let head = run(server, &["rev-parse", "HEAD"]);
        run(server, &["update-index", "--add", "--cacheinfo", &format!("160000,{},mod0", head.trim())]);
        run(server, &["commit", "--quiet", "-m", "pointer"]);
        sandbox.write(server, "a.txt", "a changed\n");
        sandbox.commit(server, "two");
    };
    let pair = pair("pull_ff_gitlink", on_server, |_| {});
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull(&pair.ours);
    outcome.expect("the engine's pull");
    assert_same_clones("gitlink", &pair.oracle, &pair.ours);
    assert_eq!(pair.ours.join("mod0").exists(), pair.oracle.join("mod0").exists());
    drop(pair.sandbox);
}

/// A submodule that the branch no longer has: its folder stays while it holds something, and goes when it is empty.
#[test]
fn a_submodule_that_is_dropped_keeps_its_folder_as_with_git() {
    for held in [true, false] {
        let name = format!("pull_ff_dropped_{held}");
        let on_server = |_: &Sandbox, server: &Path| {
            let head = run(server, &["rev-parse", "HEAD"]);
            run(server, &["update-index", "--add", "--cacheinfo", &format!("160000,{},mod0", head.trim())]);
            run(server, &["commit", "--quiet", "-m", "pointer"]);
        };
        let on_clone = |clone: &Path| {
            run(clone, &["pull", "--quiet", "--ff-only"]);
            if held {
                std::fs::write(clone.join("mod0").join("mine.txt"), "mine\n").unwrap();
            }
        };
        let pair = pair(&name, on_server, on_clone);
        run(&pair.server, &["update-index", "--force-remove", "mod0"]);
        run(&pair.server, &["commit", "--quiet", "-m", "dropped"]);
        let (worked, said) = git_pull_stderr(&pair.oracle);
        assert!(worked, "{said}");
        let (_, outcome) = engine_pull(&pair.ours);
        outcome.expect("the engine's pull");
        assert_same_clones(&name, &pair.oracle, &pair.ours);
        assert_eq!(pair.ours.join("mod0").join("mine.txt").exists(), held);
        assert_eq!(pair.ours.join("mod0").exists(), held);
        no_leftovers(&name, &pair.ours);
        drop(pair.sandbox);
    }
}

/// Git stops before the fetch for unmerged files and for an unfinished merge; the engine too, in the same words.
#[test]
fn unmerged_files_and_an_unfinished_merge_stop_the_pull_before_the_fetch() {
    let pair = pair("pull_ff_before", move_ahead, |clone| {
        let blob = run(clone, &["rev-parse", "HEAD:keep.txt"]);
        let blob = blob.trim();
        run_with(&[], clone, &["update-index", "--force-remove", "keep.txt"]);
        let mut input = String::new();
        for stage in [1, 2, 3] {
            input.push_str(&format!("100644 {blob} {stage}\tkeep.txt\n"));
        }
        common::run_input(clone, &input, &["update-index", "--index-info"]);
    });
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(!worked);
    let (_, outcome) = engine_pull(&pair.ours);
    let ours = format!("{:#}", outcome.unwrap_err());
    assert_eq!(said, ours.trim(), "Git said\n{said}\nthe engine said\n{ours}");
    assert_ne!(
        run(&pair.ours, &["rev-parse", "origin/main"]),
        run(&pair.server, &["rev-parse", "main"]),
        "the engine fetched although the index has unmerged files"
    );
    drop(pair.sandbox);

    let pair = pair_with_merge_head("pull_ff_merge_head");
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(!worked);
    let (_, outcome) = engine_pull(&pair.ours);
    let ours = format!("{:#}", outcome.unwrap_err());
    assert_eq!(said, ours.trim(), "Git said\n{said}\nthe engine said\n{ours}");
    drop(pair.sandbox);
}

fn pair_with_merge_head(name: &str) -> Pair {
    pair(name, move_ahead, |clone| {
        let head = run(clone, &["rev-parse", "HEAD"]);
        std::fs::write(clone.join(".git/MERGE_HEAD"), head).unwrap();
    })
}

/// An unfinished cherry-pick stops the merge, also when there is nothing to merge.
#[test]
fn an_unfinished_cherry_pick_stops_the_pull_even_when_up_to_date() {
    for (name, on_server) in [("pull_ff_pick_ahead", true), ("pull_ff_pick_current", false)] {
        let pair = pair(
            name,
            |sandbox, server| {
                if on_server {
                    move_ahead(sandbox, server);
                }
            },
            |clone| {
                let head = run(clone, &["rev-parse", "HEAD"]);
                std::fs::write(clone.join(".git/CHERRY_PICK_HEAD"), head).unwrap();
            },
        );
        let (worked, said) = git_pull_stderr(&pair.oracle);
        assert!(!worked, "{name}");
        let (_, outcome) = engine_pull(&pair.ours);
        let ours = format!("{:#}", outcome.unwrap_err());
        assert!(said.ends_with(ours.trim()), "{name}: Git said\n{said}\nthe engine said\n{ours}");
        drop(pair.sandbox);
    }
}

/// Hooks that log what they are given: `reference-transaction` with its standard input, `post-index-change` and `post-merge`.
fn install_hook_log(clone: &Path) {
    let log = text(&clone.join(".git").join("hooklog"));
    for hook in ["reference-transaction", "post-index-change", "post-merge"] {
        let cat = if hook == "reference-transaction" { format!("cat >> '{log}'\n") } else { String::new() };
        let body = format!("#!/bin/sh\nprintf '%s %s\\n' '{hook}' \"$*\" >> '{log}'\n{cat}");
        crate::common::write_hook(clone.join(".git/hooks").join(hook), body).unwrap();
    }
}

/// The hook events of a clone in the order they happened, each with the lines it read. Git also announces and removes the
/// pseudo reference AUTO_MERGE; the engine, which merges nothing, does not. The fetch's announcements of the
/// remote-tracking branches are compared too (`native_fetch_hooks.rs` has their twins).
fn hook_events(clone: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(clone.join(".git/hooklog")).unwrap_or_default();
    let mut events: Vec<String> = Vec::new();
    for line in log.lines().map(str::trim) {
        if line.starts_with("reference-transaction ") || line.starts_with("post-") {
            events.push(line.to_string());
        } else if let Some(last) = events.last_mut() {
            last.push_str(&format!(" | {line}"));
        }
    }
    events.retain(|event| !event.contains("AUTO_MERGE"));
    events
}

fn in_git_order(events: Vec<String>) -> Vec<String> {
    common::in_git_order(events, "post-merge")
}

fn assert_same_hooks(name: &str, oracle: &Path, ours: &Path) {
    assert_eq!(in_git_order(hook_events(oracle)), in_git_order(hook_events(ours)), "{name}: the hooks differ");
}

/// The hooks Git runs for a fast-forward run with the same arguments and the same standard input, in the same order
/// (but for the one known move, `in_git_order`): `reference-transaction` for `ORIG_HEAD`, and for `HEAD` and the branch,
/// `post-index-change` and `post-merge`.
#[test]
fn the_hooks_of_a_fast_forward_are_those_of_git() {
    common::require_git_at_least(2, 56); // the hook calls are those of Git 2.56 (`preparing` first)
    let pair = pair("pull_ff_hooks", move_ahead, install_hook_log);
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull_with(native_with_shell(), &pair.ours);
    outcome.expect("the engine's pull");
    assert_same_hooks("fast-forward", &pair.oracle, &pair.ours);
    assert!(hook_events(&pair.ours).iter().any(|e| e.starts_with("post-merge 0")));
    assert!(hook_events(&pair.ours).iter().any(|e| e.starts_with("post-index-change 1 0")));
    drop(pair.sandbox);
}

/// What a stop left in the Git folder goes with the fast-forward of a pull as Git takes it away: all but `SQUASH_MSG`.
/// Everything stays when the pull is refused or a hook keeps the branch. (With nothing to bring only `AUTO_MERGE` goes,
/// where Git takes the others too: docs/ARCHITECTURE.md.) `MERGE_LABELS`, which Git 2.56.1 does not know, goes as with the
/// Git 2.98.0 of `SGD_GIT_NEWER`.
#[test]
fn a_fast_forward_takes_away_what_the_last_stop_left_as_git_does() {
    const LEFT: [&str; 6] = ["AUTO_MERGE", "MERGE_LABELS", "MERGE_MODE", "MERGE_MSG", "MERGE_RR", "SQUASH_MSG"];
    let left = |clone: &Path| -> Vec<&str> {
        LEFT.into_iter().filter(|name| clone.join(".git").join(name).exists()).collect()
    };
    let refuse = |clone: &Path, reference: &str| {
        let text =
            "#!/bin/sh\ninput=$(cat)\nif [ \"$1\" = prepared ] && echo \"$input\" | grep -q NAME; then exit 1; fi\n";
        let hook = clone.join(".git/hooks/reference-transaction");
        crate::common::write_hook(hook, text.replace("NAME", reference)).unwrap();
    };
    // what is done to the clones, whether the branch moves, and what is left of the files
    type Case<'a> = (&'a str, &'a dyn Fn(&Path), bool, &'a [&'a str]);
    let cases: [Case<'_>; 4] = [
        ("a fast-forward", &|_| {}, true, &["SQUASH_MSG"]),
        (
            "a file in the way",
            &|clone| {
                std::fs::create_dir(clone.join("new")).unwrap();
                std::fs::write(clone.join("new/inner.txt"), "mine\n").unwrap();
            },
            false,
            &LEFT,
        ),
        ("a hook keeps the branch", &|clone| refuse(clone, "refs/heads/main"), false, &LEFT),
        // (Git ends with an error then, though the branch has moved; the engine says that the file stays)
        ("a hook keeps AUTO_MERGE", &|clone| refuse(clone, "AUTO_MERGE"), true, &["AUTO_MERGE", "SQUASH_MSG"]),
    ];
    let mut wrong = Vec::new();
    for (what, prepare, moves, expected) in cases {
        let pair = pair("pull_ff_left", move_ahead, |clone| {
            let tree = run(clone, &["rev-parse", "HEAD^{tree}"]);
            for name in LEFT {
                let text = if name == "AUTO_MERGE" { tree.as_str() } else { "of the last stop\n" };
                std::fs::write(clone.join(".git").join(name), text).unwrap();
            }
            prepare(clone);
        });
        let by_git = match common::newer_command() {
            Some(mut git) => {
                let output = git.current_dir(&pair.oracle).args(["pull", "--ff-only", "--no-rebase"]).output().unwrap();
                String::from_utf8_lossy(&output.stderr).into_owned()
            }
            None => git_pull(&pair.oracle).1,
        };
        let mut theirs = left(&pair.oracle);
        theirs.retain(|name| *name != "MERGE_LABELS" || !moves || common::newer_command().is_some());
        let git = native_with_shell();
        let outcome = git.pull_noticing(&git.open(&pair.ours).unwrap(), None, &Cancel::new(), None);
        let has_moved = |clone: &Path| run(clone, &["rev-parse", "HEAD"]) == run(clone, &["rev-parse", "origin/main"]);
        assert_eq!((has_moved(&pair.oracle), has_moved(&pair.ours)), (moves, moves), "{what}: {by_git}, {outcome:?}");
        assert_eq!(outcome.is_ok(), moves, "{what}: {outcome:?}");
        let said = outcome.unwrap_or_default();
        let is_told = said.iter().any(|notice| notice.contains("AUTO_MERGE stays in the Git folder"));
        if theirs != expected || left(&pair.ours) != expected || is_told != (moves && expected.contains(&"AUTO_MERGE"))
        {
            wrong.push(format!(
                "{what}: Git leaves {theirs:?} ({by_git}), the engine {:?} ({said:?})",
                left(&pair.ours)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A `reference-transaction` hook that refuses at `prepared` stops the pull before a file changes.
#[test]
fn a_hook_that_refuses_the_update_leaves_the_files_and_the_branch_as_they_were() {
    // it refuses the announcement of the branch (not that of ORIG_HEAD, which comes first)
    let refuse = |clone: &Path| {
        crate::common::write_hook(
            clone.join(".git/hooks/reference-transaction"),
            "#!/bin/sh\ninput=$(cat)\nif [ \"$1\" = prepared ] && echo \"$input\" | grep -q refs/heads/main; then exit 1; fi\n",
        )
        .unwrap();
    };
    let pair = pair("pull_ff_hook_refuses", move_ahead, refuse);
    let before =
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]));
    let (_, outcome) = engine_pull_with(native_with_shell(), &pair.ours);
    let error = outcome.expect_err("the pull went ahead");
    assert!(sgd_core::native_write::hook_failed(&error).is_some(), "not the hook's refusal: {error:#}");
    assert_eq!(
        before,
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]))
    );
    // ORIG_HEAD is written first, as Git writes it, and stays; the hook refused the update of the branch
    assert_eq!(orig_head(&pair.ours), Some(run(&pair.ours, &["rev-parse", "HEAD"]).trim().to_string()));
    no_leftovers("hook", &pair.ours);
    drop(pair.sandbox);
}

/// The branch cannot be moved after the files and the index were: the error says which half was done, and a second pull
/// finishes.
#[test]
fn a_branch_that_cannot_be_moved_says_what_was_done_and_a_second_pull_finishes() {
    let pair = pair("pull_ff_halfway", move_ahead, |_| {});
    let git = native();
    let location = git.open(&pair.ours).unwrap();
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "pull:branch").then_some(false))));
    let outcome = git.pull_with_progress(&location, None, &Cancel::new(), None);
    sgd_core::native_write::set_failpoint(None);
    let error = outcome.unwrap_err();
    let said = format!("{error:#}");
    assert!(sgd_core::native_write::partial_write(&error).is_some(), "{said}");
    assert!(said.contains("The files and the index are now those of the fetched commit"), "{said}");
    assert!(!pair.ours.join("gone.txt").exists(), "the files were not moved");
    no_leftovers("halfway", &pair.ours);
    // the second pull finds the files in place and moves the branch
    git.pull_with_progress(&location, None, &Cancel::new(), None).expect("the second pull");
    assert_eq!(run(&pair.ours, &["rev-parse", "HEAD"]), run(&pair.server, &["rev-parse", "HEAD"]));
    assert!(run(&pair.ours, &["status", "--porcelain"]).trim().is_empty());
    drop(pair.sandbox);
}

/// A lock somebody else holds: said by name, nothing changed beyond the fetch, and the other's lock is left alone.
#[test]
fn an_index_lock_held_by_another_program_stops_the_pull_by_name() {
    let pair = pair("pull_ff_lock", move_ahead, |clone| std::fs::write(clone.join(".git/index.lock"), "").unwrap());
    let (worked, _) = git_pull_stderr(&pair.oracle);
    assert!(!worked);
    let before = (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours));
    let (_, outcome) = engine_pull(&pair.ours);
    let said = format!("{:#}", outcome.unwrap_err());
    assert!(said.contains("index.lock"), "{said}");
    assert_eq!((run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours)), before);
    assert!(pair.ours.join(".git/index.lock").exists(), "another program's lock was removed");
    assert_eq!(orig_head(&pair.ours), orig_head(&pair.oracle), "ORIG_HEAD after the refusal");
    drop(pair.sandbox);
}

/// What this engine does not do (a file that names a filter or an encoding) is refused by name before anything changes,
/// as a switch refuses it. (Git LFS is done: `native_lfs_switch.rs`.)
#[test]
fn a_changed_attribute_file_that_names_a_filter_is_refused_by_name_and_changes_nothing() {
    let on_server = |sandbox: &Sandbox, server: &Path| {
        sandbox.write(server, ".gitattributes", "*.txt filter=scrub\n");
        sandbox.write(server, "a.txt", "a changed\n");
        sandbox.commit(server, "two");
    };
    let pair = pair("pull_ff_filter", on_server, |clone| drop(run(clone, &["config", "filter.scrub.clean", "cat"])));
    let before =
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]));
    let (_, outcome) = engine_pull(&pair.ours);
    let error = outcome.unwrap_err();
    let said = format!("{error:#}");
    assert!(sgd_core::unsupported(&error).is_some() && said.contains("filter"), "{said}");
    assert!(said.contains("commits were fetched") && !said.contains("nothing was changed"), "{said}");
    assert_eq!(
        before,
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]))
    );
    // the files, the index and the branch are as they were; ORIG_HEAD is what Git leaves first
    assert_eq!(orig_head(&pair.ours), Some(run(&pair.ours, &["rev-parse", "HEAD"]).trim().to_string()));
    drop(pair.sandbox);
}

/// A pull in the middle of a revert, or with a setting that makes Git do more than a fast-forward (`merge.autostash`,
/// `submodule.recurse`) or in a sparse checkout, is declined by name before anything but the fetch changes.
fn declined<T>(name: &str, prepare: impl Fn(&Path) -> T, expected: &str) {
    let pair = pair(&format!("pull_ff_declined_{name}"), move_ahead, |clone| drop(prepare(clone)));
    let before =
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]));
    let (_, outcome) = engine_pull(&pair.ours);
    let error = outcome.expect_err(name);
    let said = format!("{error:#}");
    assert!(sgd_core::unsupported(&error).is_some() && said.contains(expected), "{name}: {said}");
    assert_eq!(
        before,
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"])),
        "{name}"
    );
    assert!(orig_head(&pair.ours).is_none(), "{name}");
    drop(pair.sandbox);
}

#[test]
fn a_pull_in_the_middle_of_a_revert_is_declined_by_name() {
    declined(
        "revert",
        |clone| std::fs::write(clone.join(".git/REVERT_HEAD"), run(clone, &["rev-parse", "HEAD"])).unwrap(),
        "middle of another operation",
    );
}

/// Git puts the changes aside, merges and brings them back. Without a changed file there is nothing to put aside.
#[test]
fn a_pull_with_merge_autostash_is_declined_only_when_there_is_something_to_put_aside() {
    const WORDS: &str =
        "Nothing was merged: the remote's commits were fetched, and your files and your branch are unchanged. Commit";
    let on = |clone: &Path| drop(run(clone, &["config", "merge.autoStash", "true"]));
    let edited = |clone: &Path| std::fs::write(clone.join("keep.txt"), "mine\n").unwrap();
    declined("autostash_changed", |clone| (on(clone), edited(clone)).1, WORDS);
    declined("autostash_staged", |clone| (on(clone), edited(clone), run(clone, &["add", "keep.txt"])).1, WORDS);
    // (without a value it is on)
    let bare = |clone: &Path| {
        let config = clone.join(".git/config");
        std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + "[merge]\n\tautostash\n").unwrap();
    };
    declined("autostash_bare", |clone| (bare(clone), edited(clone)).1, WORDS);
    type Before = fn(&Path);
    let rows: [(&str, &str, Before); 4] = [
        ("clean", "merge.autoStash", |_| ()),
        ("untracked", "merge.autoStash", |clone| std::fs::write(clone.join("untracked.txt"), "mine\n").unwrap()),
        // (of a pull that rebases)
        ("rebase", "rebase.autoStash", |clone| std::fs::write(clone.join("keep.txt"), "mine\n").unwrap()),
        ("recurse", "submodule.recurse", |_| ()),
    ];
    for (name, setting, before) in rows {
        let pair = pair(&format!("pull_ff_goes_on_{name}"), move_ahead, |clone| {
            run(clone, &["config", setting, "true"]);
            before(clone);
        });
        assert!(git_pull_stderr(&pair.oracle).0, "{name}");
        engine_pull(&pair.ours).1.unwrap();
        let stands = |clone: &Path| {
            (files_of(clone), run(clone, &["status", "--porcelain", "--branch"]), run(clone, &["stash", "list"]))
        };
        assert_eq!(stands(&pair.ours), stands(&pair.oracle), "{name}");
        drop(pair.sandbox);
    }
}

/// Git verifies the commit then, and refuses one without a signature; so does the engine, which can't verify it. The setting
/// is on without a value, too.
#[test]
fn a_pull_that_has_to_verify_the_signature_is_refused_as_by_git() {
    for (name, text) in [("bare", ""), ("true", " = true"), ("two", " = 2")] {
        let prepare = |clone: &Path| {
            let config = clone.join(".git/config");
            let before = std::fs::read_to_string(&config).unwrap();
            std::fs::write(&config, format!("{before}[merge]\n\tverifysignatures{text}\n")).unwrap();
        };
        let pair = pair(&format!("pull_ff_verify_{name}"), move_ahead, prepare);
        let head = |clone: &Path| run(clone, &["rev-parse", "HEAD"]);
        let before = head(&pair.ours);
        let (worked, said) = git_pull_stderr(&pair.oracle);
        assert!(!worked && said.contains("does not have a GPG signature"), "{name}: {said}");
        assert_eq!(head(&pair.oracle), before);
        drop(pair.sandbox);
        declined(&format!("verify_{name}"), prepare, "merge.verifysignatures is on");
    }
}

/// `branch.<name>.mergeoptions` is what Git's merge reads; `--ff-only` of the command line overrides only `--ff` and
/// `--no-ff`. For each of the others Git does something other than the plain fast-forward (refuses, writes SQUASH_MSG and
/// leaves the branch, stashes and conflicts), so the engine declines by name before it changes anything; for the two it
/// overrides, both pull alike.
#[test]
fn branch_mergeoptions_are_declined_by_name_unless_the_command_line_overrides_them() {
    // (name, the setting, whether the engine goes on, what Git does instead)
    type Check = fn(&Path, bool, &str) -> bool;
    let cases: [(&str, &str, bool, Check); 6] = [
        ("ff", "--ff", true, |_, _, _| true),
        ("noff", "--no-ff", true, |_, _, _| true),
        ("squash", "--squash", false, |git, worked, server_head| {
            worked && run(git, &["rev-parse", "HEAD"]).trim() != server_head && git.join(".git/SQUASH_MSG").exists()
        }),
        ("verify", "--verify-signatures", false, |git, worked, server_head| {
            !worked && run(git, &["rev-parse", "HEAD"]).trim() != server_head
        }),
        ("autostash", "--autostash", false, |git, _, _| run(git, &["status", "--porcelain"]).contains("UU a.txt")),
        ("two", "--no-ff --squash", false, |git, worked, server_head| {
            worked && run(git, &["rev-parse", "HEAD"]).trim() != server_head && git.join(".git/SQUASH_MSG").exists()
        }),
    ];
    for (name, setting, goes_on, git_does_otherwise) in cases {
        let pair = pair(&format!("pull_mergeopts_{name}"), move_ahead, |clone| {
            drop(run(clone, &["config", "branch.main.mergeoptions", setting]));
            if name == "autostash" {
                std::fs::write(clone.join("a.txt"), "local\n").unwrap(); // the pull changes it too
            }
        });
        let server_head = run(&pair.server, &["rev-parse", "HEAD"]).trim().to_string();
        let before =
            (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]));
        let (worked, said) = git_pull_stderr(&pair.oracle);
        let (_, outcome) = engine_pull(&pair.ours);
        if goes_on {
            assert!(worked, "{name}: {said}");
            outcome.unwrap_or_else(|error| panic!("{name}: {error:#}"));
            assert_same_clones(name, &pair.oracle, &pair.ours);
        } else {
            assert!(git_does_otherwise(&pair.oracle, worked, &server_head), "{name}: Git did the plain pull: {said}");
            let error = outcome.expect_err(name);
            let engine_said = format!("{error:#}");
            assert!(
                sgd_core::unsupported(&error).is_some() && engine_said.contains("mergeoptions"),
                "{name}: {engine_said}"
            );
            assert_eq!(
                before,
                (
                    run(&pair.ours, &["rev-parse", "HEAD"]),
                    files_of(&pair.ours),
                    run(&pair.ours, &["ls-files", "--stage"])
                ),
                "{name}"
            );
            assert!(orig_head(&pair.ours).is_none(), "{name}: ORIG_HEAD");
        }
        drop(pair.sandbox);
    }
}

/// A pull with nothing to bring: Git's merge still writes ORIG_HEAD (= HEAD) and announces it.
#[test]
fn an_up_to_date_pull_writes_orig_head_and_announces_it_as_git_does() {
    let pair = pair("pull_uptodate_orig", |_, _| {}, install_hook_log);
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull_with(native_with_shell(), &pair.ours);
    outcome.expect("the engine's pull");
    assert!(orig_head(&pair.oracle).is_some(), "Git wrote no ORIG_HEAD");
    assert_same_clones("up to date", &pair.oracle, &pair.ours);
    assert_same_hooks("up to date", &pair.oracle, &pair.ours);
    assert!(!hook_events(&pair.ours).is_empty());
    drop(pair.sandbox);
}

/// A second pull: ORIG_HEAD exists, and Git announces its update with no old value.
#[test]
fn a_second_pull_announces_orig_head_as_git_does() {
    common::require_git_at_least(2, 56); // the hook calls are those of Git 2.56 (`preparing` first)
    let pair = pair("pull_second_orig", move_ahead, install_hook_log);
    let again = |sandbox: &Sandbox, server: &Path| {
        sandbox.write(server, "b.txt", "b\n");
        sandbox.commit(server, "three");
    };
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull_with(native_with_shell(), &pair.ours);
    outcome.expect("the first pull");
    again(&pair.sandbox, &pair.server);
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull_with(native_with_shell(), &pair.ours);
    outcome.expect("the second pull");
    assert_same_clones("second pull", &pair.oracle, &pair.ours);
    assert_same_hooks("second pull", &pair.oracle, &pair.ours);
    drop(pair.sandbox);
}

/// A fast-forward to a commit with the same tree: Git rewrites the index and tells `post-index-change`.
#[test]
fn a_fast_forward_to_a_commit_with_the_same_tree_runs_the_index_hook_as_git_does() {
    common::require_git_at_least(2, 56); // the hook calls are those of Git 2.56 (`preparing` first)
    let pair = pair(
        "pull_same_tree",
        |_, server| drop(run(server, &["commit", "--quiet", "--allow-empty", "-m", "same tree"])),
        install_hook_log,
    );
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull_with(native_with_shell(), &pair.ours);
    outcome.expect("the engine's pull");
    assert_same_clones("same tree", &pair.oracle, &pair.ours);
    assert_same_hooks("same tree", &pair.oracle, &pair.ours);
    assert!(hook_events(&pair.ours).iter().any(|e| e.starts_with("post-index-change 1 0")));
    drop(pair.sandbox);
}

/// With `advice.resolveConflict=false` Git's cherry-pick refusal is one line.
#[test]
fn the_cherry_pick_refusal_leaves_out_its_advice_when_git_does() {
    let pair = pair("pull_pick_no_advice", move_ahead, |clone| {
        drop(run(clone, &["config", "advice.resolveConflict", "false"]));
        let head = run(clone, &["rev-parse", "HEAD"]);
        std::fs::write(clone.join(".git/CHERRY_PICK_HEAD"), head).unwrap();
    });
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(!worked);
    let (_, outcome) = engine_pull(&pair.ours);
    let ours = format!("{:#}", outcome.unwrap_err());
    assert!(said.ends_with(ours.trim()), "Git said\n{said}\nthe engine said\n{ours}");
    assert!(!ours.contains("Please, commit"), "{ours}");
    drop(pair.sandbox);
}

/// The upstream is a tag (a lightweight one; the annotated one is the next test): the tag is
/// merged and FETCH_HEAD is Git's (review L5: the followed tag was written a second time, also marked for merge, and the
/// pull said "Cannot fast-forward to multiple branches"; whether the tag arrives twice depends on the run, so a single run
/// may pass without the fix).
#[test]
fn a_tag_as_the_upstream_is_fast_forwarded_to_and_written_once_to_fetch_head() {
    let name = "pull_tag_upstream";
    let pair = pair(
        name,
        |sandbox, server| {
            move_ahead(sandbox, server);
            run(server, &["tag", "v1"]);
        },
        |clone| drop(run(clone, &["config", "branch.main.merge", "refs/tags/v1"])),
    );
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{name}: {said}");
    let (_, outcome) = engine_pull(&pair.ours);
    outcome.unwrap_or_else(|error| panic!("{name}: {error:#}"));
    assert_same_clones(name, &pair.oracle, &pair.ours);
    let fetch_head = |clone: &Path| std::fs::read_to_string(clone.join(".git/FETCH_HEAD")).unwrap();
    assert_eq!(fetch_head(&pair.oracle), fetch_head(&pair.ours), "{name}");
    drop(pair.sandbox);
}

/// P1 of the second review: an annotated tag as the upstream. The tag object is not the commit it points at: the engine
/// refused "Diverging branches" where Git fast-forwards to the tagged commit.
#[test]
fn an_annotated_tag_as_the_upstream_is_fast_forwarded_to_the_tagged_commit_as_git_does() {
    let name = "pull_annotated_tag_upstream";
    let pair = pair(
        name,
        |sandbox, server| {
            move_ahead(sandbox, server);
            run(server, &["tag", "-a", "-m", "release one", "v1"]);
        },
        |clone| drop(run(clone, &["config", "branch.main.merge", "refs/tags/v1"])),
    );
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{name}: Git did not fast-forward: {said}");
    let (_, outcome) = engine_pull(&pair.ours);
    outcome.unwrap_or_else(|error| panic!("{name}: {error:#}"));
    assert_same_clones(name, &pair.oracle, &pair.ours);
    assert_eq!(run(&pair.ours, &["rev-parse", "HEAD"]), run(&pair.ours, &["rev-parse", "v1^{commit}"]), "{name}");
    let fetch_head = |clone: &Path| std::fs::read_to_string(clone.join(".git/FETCH_HEAD")).unwrap();
    assert_eq!(fetch_head(&pair.oracle), fetch_head(&pair.ours), "{name}");
    drop(pair.sandbox);
}

/// P2 of the second review: a reference that two refspecs fetch is in FETCH_HEAD once for each refspec, the later ones
/// `not-for-merge`, in either order of the refspecs.
#[test]
fn a_reference_fetched_by_two_refspecs_is_written_to_fetch_head_once_for_each_as_git_does() {
    for (label, first) in [("mirror_after", false), ("mirror_first", true)] {
        let name = format!("pull_two_refspecs_{label}");
        let pair = pair(&name, move_ahead, |clone| {
            let mirror = "+refs/heads/*:refs/remotes/mirror/*";
            if first {
                run(clone, &["config", "--unset-all", "remote.origin.fetch"]);
                run(clone, &["config", "--add", "remote.origin.fetch", mirror]);
                run(clone, &["config", "--add", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
            } else {
                run(clone, &["config", "--add", "remote.origin.fetch", mirror]);
            }
        });
        let (worked, said) = git_pull_stderr(&pair.oracle);
        assert!(worked, "{name}: {said}");
        let (_, outcome) = engine_pull(&pair.ours);
        outcome.unwrap_or_else(|error| panic!("{name}: {error:#}"));
        assert_same_clones(&name, &pair.oracle, &pair.ours);
        let fetch_head = |clone: &Path| std::fs::read_to_string(clone.join(".git/FETCH_HEAD")).unwrap();
        let (oracle, ours) = (fetch_head(&pair.oracle), fetch_head(&pair.ours));
        assert_eq!(oracle, ours, "{name}");
        assert!(oracle.matches("branch 'main' of").count() >= 2, "{name}: Git wrote main once: {oracle}");
        drop(pair.sandbox);
    }
}

/// A refspec that writes the checked-out branch: Git's pull passes --update-head-ok and goes on; the engine says so by
/// name and changes nothing.
#[test]
fn a_fetch_that_would_write_the_checked_out_branch_is_declined_by_name_in_a_pull() {
    let pair = pair("pull_update_head", move_ahead, |clone| {
        drop(run(clone, &["config", "--add", "remote.origin.fetch", "+refs/heads/main:refs/heads/main"]));
    });
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "Git's pull went on: {said}");
    let before =
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]));
    let (_, outcome) = engine_pull(&pair.ours);
    let error = outcome.expect_err("the engine's pull");
    let said = format!("{error:#}");
    assert!(sgd_core::unsupported(&error).is_some() && said.contains("checked out"), "{said}");
    assert_eq!(
        before,
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]))
    );
    drop(pair.sandbox);
}

/// The branch moved while the fetch ran (another program, here a progress callback): Git goes on from "fetch updated the
/// current branch head"; the engine declines by name instead of reporting "up to date" over files of the old commit.
#[test]
fn a_branch_moved_during_the_fetch_is_declined_by_name() {
    let pair = pair("pull_moved_in_fetch", move_ahead, |clone| {
        run(clone, &["checkout", "--quiet", "-b", "side"]);
        std::fs::write(clone.join("side.txt"), "side\n").unwrap();
        run(clone, &["add", "side.txt"]);
        run(clone, &["commit", "--quiet", "-m", "side"]);
        run(clone, &["checkout", "--quiet", "main"]);
    });
    let side = run(&pair.ours, &["rev-parse", "side"]).trim().to_string();
    let git = native();
    let location = git.open(&pair.ours).unwrap();
    let moved = std::cell::Cell::new(false);
    let ours = pair.ours.clone();
    let callback = |_: sgd_core::Progress| {
        if !moved.replace(true) {
            // the branch only, as a program that ignores HEAD.lock would: files and index stay
            run(&ours, &["update-ref", "refs/heads/main", &side]);
        }
    };
    let outcome = git.pull_with_progress(&location, Some(&callback), &Cancel::new(), None);
    assert!(moved.get(), "no progress was reported, the branch was not moved");
    let error = outcome.expect_err("the engine's pull");
    let said = format!("{error:#}");
    assert!(sgd_core::unsupported(&error).is_some() && said.contains("moved while the fetch"), "{said}");
    assert_eq!(run(&pair.ours, &["rev-parse", "main"]).trim(), side, "the engine moved the branch itself");
    drop(pair.sandbox);
}

/// H3 of the review: an entry recorded in the same second as the index is "racily clean" for Git (seconds), though not for
/// libgit2 (nanoseconds). Git smudges such an entry whose content differs when it writes the index, so the change stays
/// visible; the engine's index write must do the same, or a later checkout overwrites the change unseen. Both clones are
/// given the same stat state: `keep.txt` recorded at S+0.1 s, the index written at S+0.5 s, `keep.txt` saved with the same
/// size at S+0.3 s, so both list it in `diff-files` before the pull.
///
/// The pull writes the index through `IndexTxn`, which smudges racy entries with the engine's converter before it
/// commits (review H3).
#[test]
fn a_racily_clean_entry_is_smudged_by_the_pull_as_git_smudges_it() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let set_time = |path: &Path, at: SystemTime| {
        std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(at).unwrap();
    };
    let whole = SystemTime::now() - Duration::from_secs(30);
    let second = UNIX_EPOCH + Duration::from_secs(whole.duration_since(UNIX_EPOCH).unwrap().as_secs());
    let at = |millis: u64| second + Duration::from_millis(millis);
    let racy = |clone: &Path| {
        set_time(&clone.join("keep.txt"), at(100));
        run(clone, &["update-index", "--refresh"]);
        set_time(&clone.join(".git/index"), at(500));
        std::fs::write(clone.join("keep.txt"), "KEEP\n").unwrap(); // the same size as "keep\n"
        set_time(&clone.join("keep.txt"), at(300));
    };
    let pair = pair("pull_racy", move_ahead, racy);
    let changed = |clone: &Path| run(clone, &["diff-files", "--name-only"]);
    assert_eq!(changed(&pair.oracle), changed(&pair.ours));
    assert!(changed(&pair.ours).contains("keep.txt"), "the entry is not racy: {}", changed(&pair.ours));
    let (worked, said) = git_pull_stderr(&pair.oracle);
    assert!(worked, "{said}");
    let (_, outcome) = engine_pull(&pair.ours);
    outcome.expect("the engine's pull");
    assert_same_clones("racy entry", &pair.oracle, &pair.ours);
    assert!(run(&pair.ours, &["status", "--porcelain"]).contains("keep.txt"), "the change was lost");
    drop(pair.sandbox);
}

/// A panic while ORIG_HEAD is written (a thread that dies): the hook that was told `prepared` is told `aborted`, and the
/// repository is as the fetch left it (review I3).
#[test]
fn a_panic_while_orig_head_is_written_tells_the_hook_aborted() {
    let pair = pair("pull_orig_panic", move_ahead, install_hook_log);
    let git = native_with_shell();
    let location = git.open(&pair.ours).unwrap();
    let before =
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]));
    sgd_core::native_write::set_failpoint(Some(Box::new(|name| (name == "pull:orig-head").then_some(true))));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        git.pull_with_progress(&location, None, &Cancel::new(), None)
    }));
    sgd_core::native_write::set_failpoint(None);
    assert!(outcome.is_err(), "the panic was swallowed");
    let events = hook_events(&pair.ours);
    let orig: Vec<&String> = events.iter().filter(|event| event.contains("ORIG_HEAD")).collect();
    assert_eq!(orig.len(), 3, "{events:#?}");
    assert!(orig[0].starts_with("reference-transaction preparing"), "{events:#?}");
    assert!(orig[1].starts_with("reference-transaction prepared"), "{events:#?}");
    assert!(orig[2].starts_with("reference-transaction aborted"), "{events:#?}");
    assert_eq!(
        before,
        (run(&pair.ours, &["rev-parse", "HEAD"]), files_of(&pair.ours), run(&pair.ours, &["ls-files", "--stage"]))
    );
    assert!(orig_head(&pair.ours).is_none());
    no_leftovers("panic", &pair.ours);
    drop(pair.sandbox);
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
