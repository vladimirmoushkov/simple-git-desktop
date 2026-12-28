//! G2 fix round, part 2: the reads that only had a command route (commit messages, the cherry-pick in progress, the
//! commits a branch lacks, a remote's URL, the upstream and push URL of a rewrite, the attribute check of line
//! staging) must equal what the command Git answers, with no program started by the built-in engine.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, CherryPickState, Git};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    common::native(Vec::new())
}

/// Git, allowed to fail (a conflicting cherry-pick stops with a non-zero exit).
fn run_failing(directory: &Path, args: &[&str]) {
    let mut command = common::command();
    command.current_dir(directory).args(args).env("LC_ALL", "C").env("GIT_EDITOR", "true");
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let _ = command.status();
}

fn head(path: &Path) -> String {
    run(path, &["rev-parse", "HEAD"]).trim().to_string()
}

#[test]
fn commit_messages_equal_gits() {
    let sandbox = Sandbox::new("picks_messages");
    let path = sandbox.init("repo");
    let mut ids = Vec::new();
    for (number, message) in [
        "one line",
        "subject\n\nbody line\n\n\n",
        "windows\r\nline breaks\r\n",
        "unicode: déjà vu — “quotes”\n\nmore",
        "  leading spaces\n",
    ]
    .into_iter()
    .enumerate()
    {
        sandbox.write(&path, &format!("f{number}.txt"), "x\n");
        run(&path, &["add", "-A"]);
        let file = sandbox.path(&[&format!("msg{number}.txt")]);
        std::fs::write(&file, message).unwrap();
        run(&path, &["commit", "--quiet", "--cleanup=verbatim", "-F", file.to_str().unwrap()]);
        ids.push(head(&path));
    }
    ids.reverse();
    let want = common::oracle::messages(&path, &ids).expect("git's messages");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    let got = built_in.read_messages(&location, &ids, &Cancel::new()).expect("the built-in messages");
    assert_eq!(want, got);
    // An ID that is not a commit is an error in both.
    let missing = vec!["0123456789012345678901234567890123456789".to_string()];
    assert!(common::oracle::messages(&path, &missing).is_none());
    assert!(built_in.read_messages(&location, &missing, &Cancel::new()).is_err());
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

fn conflicting_sequence(sandbox: &Sandbox, name: &str, commits: usize) -> PathBuf {
    let path = sandbox.init(name);
    sandbox.write(&path, "shared.txt", "base\n");
    sandbox.write(&path, "other.txt", "base\n");
    sandbox.commit(&path, "base");
    run(&path, &["checkout", "--quiet", "-b", "feature"]);
    for number in 0..commits {
        sandbox.write(&path, "shared.txt", &format!("feature {number}\n"));
        sandbox.write(&path, &format!("n{number}.txt"), "n\n");
        sandbox.commit(&path, &format!("feature change {number}\n\nA body for {number}."));
    }
    run(&path, &["checkout", "--quiet", "main"]);
    sandbox.write(&path, "shared.txt", "main changed\n");
    sandbox.commit(&path, "main change");
    path
}

/// The state against what Git's files and history say of it.
fn assert_as_git(got: &CherryPickState, want: &common::oracle::Pick, path: &Path, what: &str) {
    assert_eq!(got.pick_head, want.pick_head, "{what}");
    assert_eq!(got.current, want.current, "{what}");
    assert_eq!(got.remaining, want.remaining, "{what}");
    assert_eq!(got.applied, want.applied, "{what}");
    assert_eq!(got.original_head, want.original_head, "{what}");
    assert_eq!((got.record_origin, got.mainline, got.no_commit), (want.record_origin, None, false), "{what}");
    assert_eq!(got.head, common::oracle::id(path, "HEAD"), "{what}");
    assert_eq!(got.branch.as_deref(), Some("main"), "{what}");
    assert_eq!(got.unread, None, "{what}");
}

#[test]
fn a_cherry_pick_in_progress_is_read_as_git_reads_it() {
    let sandbox = Sandbox::new("picks_state");
    for (name, commits) in [("single", 1), ("sequence", 3)] {
        let path = conflicting_sequence(&sandbox, name, commits);
        let ids: Vec<String> =
            run(&path, &["rev-list", "--reverse", "main..feature"]).lines().map(String::from).collect();
        let mut args = vec!["cherry-pick", "-x"];
        args.extend(ids.iter().map(String::as_str));
        run_failing(&path, &args);
        let want = common::oracle::cherry_pick(&path).expect("in progress");
        let built_in = native();
        let got = built_in
            .read_cherry_pick_state(&built_in.open(&path).unwrap())
            .expect("the built-in read")
            .expect("in progress");
        assert_as_git(&got, &want, &path, name);
        assert!(got.current.is_some(), "{name}: {got:?}");
        assert!(built_in.cli_attempts().is_empty(), "{name}: {:?}", built_in.cli_attempts());
    }
    // A sequence that applied its first commits (applied is not empty) and then stopped.
    let sandbox2 = Sandbox::new("picks_state_applied");
    let path = sandbox2.init("repo");
    sandbox2.write(&path, "shared.txt", "base\n");
    sandbox2.commit(&path, "base");
    run(&path, &["checkout", "--quiet", "-b", "feature"]);
    sandbox2.write(&path, "a.txt", "a\n");
    sandbox2.commit(&path, "adds a");
    sandbox2.write(&path, "b.txt", "b\n");
    sandbox2.commit(&path, "adds b");
    sandbox2.write(&path, "shared.txt", "feature\n");
    sandbox2.commit(&path, "changes shared");
    sandbox2.write(&path, "c.txt", "c\n");
    sandbox2.commit(&path, "adds c");
    run(&path, &["checkout", "--quiet", "main"]);
    sandbox2.write(&path, "shared.txt", "main\n");
    sandbox2.commit(&path, "main shared");
    let ids: Vec<String> = run(&path, &["rev-list", "--reverse", "main..feature"]).lines().map(String::from).collect();
    let mut args = vec!["cherry-pick"];
    args.extend(ids.iter().map(String::as_str));
    run_failing(&path, &args);
    let want = common::oracle::cherry_pick(&path).expect("in progress");
    let built_in = native();
    let got = built_in.read_cherry_pick_state(&built_in.open(&path).unwrap()).unwrap().expect("in progress");
    assert_as_git(&got, &want, &path, "applied");
    assert_eq!(got.applied.len(), 2, "{got:?}");
    assert_eq!(got.remaining.len(), 1, "{got:?}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// A small generator that prints its seed, so a failure can be repeated (`SGD_PICKS_SEED=<n>`).
struct Random(u64);

impl Random {
    fn from_environment() -> (Random, u64) {
        let seed = std::env::var("SGD_PICKS_SEED").ok().and_then(|text| text.parse().ok()).unwrap_or_else(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7)
        });
        (Random(seed ^ 0x9E37_79B9_7F4A_7C15), seed)
    }
    fn next(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

fn missing_of(git: &Git, path: &Path, head: Option<&str>, tip: &str) -> BTreeSet<String> {
    let location = git.open(path).expect("open");
    let found = git
        .list_missing_commits(&location, head, tip, &Cancel::new())
        .unwrap_or_else(|error| panic!("missing commits: {error:#}"));
    assert!(found.complete);
    found.missing.into_iter().collect()
}

/// Commits on two branches, some of them the same change made twice (a cherry-pick, a rebuilt commit), some on the same
/// files with other text, a merge and a commit with several files: the commits one lacks that the other has.
#[test]
fn the_commits_a_branch_lacks_equal_gits_cherry_marks() {
    let (mut random, seed) = Random::from_environment();
    println!("SGD_PICKS_SEED={seed}");
    let cases = 18;
    let mut excluded = 0usize;
    for case in 0..cases {
        let sandbox = Sandbox::new(&format!("picks_missing_{case}"));
        let path = sandbox.init("repo");
        for number in 0..6 {
            sandbox.write(&path, &format!("base{number}.txt"), &format!("base {number}\nsecond\nthird\n"));
        }
        sandbox.commit(&path, "base");
        run(&path, &["checkout", "--quiet", "-b", "other"]);
        run(&path, &["checkout", "--quiet", "main"]);
        let mut counter = 0;
        for _ in 0..(6 + random.next(8)) {
            counter += 1;
            let branch = if random.next(2) == 0 { "main" } else { "other" };
            run(&path, &["checkout", "--quiet", branch]);
            match random.next(6) {
                // A new file, then the same change made on the other branch (a cherry-pick, or the file again).
                0 | 1 => {
                    let name = format!("n{counter}.txt");
                    sandbox.write(&path, &name, &format!("new {counter}\nline\n"));
                    let id = sandbox.commit(&path, &format!("add {name}"));
                    if random.next(2) == 0 {
                        let target = if branch == "main" { "other" } else { "main" };
                        run(&path, &["checkout", "--quiet", target]);
                        if random.next(2) == 0 {
                            run(&path, &["cherry-pick", &id]);
                        } else {
                            // The same path with other text: the same files, another change.
                            sandbox.write(&path, &name, &format!("different {counter}\nline\n"));
                            sandbox.commit(&path, &format!("add {name} differently"));
                        }
                    }
                }
                // A change to an existing file, picked onto the other branch when it applies.
                2 | 3 => {
                    let name = format!("base{}.txt", random.next(6));
                    let mut text = std::fs::read_to_string(path.join(&name)).unwrap();
                    text.push_str(&format!("added {counter}\n"));
                    sandbox.write(&path, &name, &text);
                    let id = sandbox.commit(&path, &format!("edit {name}"));
                    if random.next(2) == 0 {
                        let target = if branch == "main" { "other" } else { "main" };
                        run(&path, &["checkout", "--quiet", target]);
                        run_failing(&path, &["cherry-pick", &id]);
                        if !run(&path, &["status", "--porcelain"]).trim().is_empty() {
                            run(&path, &["cherry-pick", "--abort"]);
                        }
                    }
                }
                // A commit with several files.
                4 => {
                    sandbox.write(&path, &format!("m{counter}a.txt"), "a\n");
                    sandbox.write(&path, &format!("m{counter}b.txt"), "b\n");
                    sandbox.commit(&path, "two files");
                }
                // A merge of the other branch.
                _ => {
                    let other = if branch == "main" { "other" } else { "main" };
                    run_failing(&path, &["merge", "--no-edit", other]);
                    if !run(&path, &["status", "--porcelain"]).trim().is_empty() {
                        run(&path, &["merge", "--abort"]);
                    }
                }
            }
        }
        let main = run(&path, &["rev-parse", "main"]).trim().to_string();
        let other = run(&path, &["rev-parse", "other"]).trim().to_string();
        let built_in = native();
        for (from, to) in [(&main, &other), (&other, &main)] {
            let want = common::oracle::missing(&path, Some(from), to);
            let got = missing_of(&built_in, &path, Some(from), to);
            assert_eq!(want, got, "case {case}, seed {seed}: {from}...{to}");
            let plain = run(&path, &["rev-list", "--count", &format!("{from}..{to}")]).trim().parse::<usize>().unwrap();
            excluded += plain - want.len();
        }
        let want = common::oracle::missing(&path, None, &main);
        assert!(!want.is_empty(), "case {case}, seed {seed}: main has commits");
        let got = missing_of(&built_in, &path, None, &main);
        assert_eq!(want, got, "case {case}, seed {seed}: no head");
        assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
    }
    assert!(excluded > 0, "seed {seed}: no case had a commit Git marks as already there, so nothing was proved");
}

#[test]
fn a_remote_and_the_remote_rewrite_equal_gits() {
    let sandbox = Sandbox::new("picks_remotes");
    let origin = sandbox.init("origin-work");
    sandbox.write(&origin, "a.txt", "a\n");
    sandbox.commit(&origin, "one");
    let bare = sandbox.path(&["origin.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", origin.to_str().unwrap(), bare.to_str().unwrap()]);
    let path = sandbox.path(&["clone"]);
    run(&sandbox.root, &["clone", "--quiet", bare.to_str().unwrap(), path.to_str().unwrap()]);
    sandbox.write(&path, "b.txt", "b\n");
    sandbox.commit(&path, "two");
    sandbox.write(&path, "c.txt", "c\n");
    let local = sandbox.commit(&path, "three");
    run(&path, &["config", "remote.second.url", "https://user@git.example.com/team/work.git"]);
    run(&path, &["config", "--add", "remote.second.url", "https://other.example.com/x.git"]);
    run(&path, &["config", "remote.third.url", "git@git.example.com:team/work.git"]);
    let built_in = native();
    for name in ["origin", "second", "third", "absent"] {
        let want = common::oracle::remote(&path, name);
        let got = built_in.get_remote(&built_in.open(&path).unwrap(), name);
        match (want, got) {
            (Some(want), Ok(got)) => assert_eq!(want, got, "{name}"),
            (None, Err(_)) if name == "absent" => {}
            (want, got) => panic!("{name}: Git {want:?}, built in {got:?}"),
        }
    }
    let rewrite = |git: &Git, branch: &str, commit: &str| {
        git.prepare_remote_rewrite(&git.open(&path).unwrap(), branch, commit, &Cancel::new())
            .map_err(|error| format!("{error:#}"))
    };
    let agree = |branch: &str, commit: &str| {
        let want = common::oracle::rewrite(&path, branch, commit);
        assert!(want.is_some(), "Git's side prepares {branch}");
        assert_eq!(rewrite(&built_in, branch, commit).ok(), want);
    };
    // The app's rule refuses, in its own words (Git has no such command).
    let refused = |branch: &str, commit: &str, words: &str| {
        assert_eq!(common::oracle::rewrite(&path, branch, commit), None, "{words}");
        let got = rewrite(&built_in, branch, commit);
        assert!(got.as_ref().is_err_and(|said| said.contains(words)), "{words}: {got:?}");
    };
    agree("main", &local);
    // A push URL of its own, two of them, and a branch without an upstream.
    run(&path, &["config", "remote.origin.pushurl", "https://push.example.com/a.git"]);
    agree("main", &local);
    run(&path, &["config", "--add", "remote.origin.pushurl", "https://push.example.com/b.git"]);
    refused("main", &local, "a single push URL");
    run(&path, &["config", "--unset-all", "remote.origin.pushurl"]);
    run(&path, &["branch", "lonely"]);
    refused("lonely", &local, "Choose a branch tracking a remote branch.");
    // Too far apart: six commits ahead.
    for number in 0..6 {
        sandbox.write(&path, &format!("far{number}.txt"), "x\n");
        sandbox.commit(&path, &format!("far {number}"));
    }
    let far = head(&path);
    refused("main", &far, "up to 5 commits");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// `url.<base>.insteadOf` and `pushInsteadOf` rules, matching this remote or not (another host's, or one a test home
/// holds for its own use): the rewrite is offered with the push URL Git names. A rule without a value stops Git, so it is
/// refused.
#[test]
fn url_rules_give_the_remote_rewrite_gits_push_url() {
    let sandbox = Sandbox::new("picks_url_rules");
    let origin = sandbox.init("origin-work");
    sandbox.write(&origin, "a.txt", "a\n");
    sandbox.commit(&origin, "one");
    let bare = sandbox.path(&["origin.git"]);
    run(&sandbox.root, &["clone", "--quiet", "--bare", origin.to_str().unwrap(), bare.to_str().unwrap()]);
    let path = sandbox.path(&["clone"]);
    run(&sandbox.root, &["clone", "--quiet", bare.to_str().unwrap(), path.to_str().unwrap()]);
    sandbox.write(&path, "b.txt", "b\n");
    let local = sandbox.commit(&path, "two");
    let address = run(&path, &["config", "remote.origin.url"]).trim().to_string();
    let built_in = native();
    let rewrite = |git: &Git| {
        git.prepare_remote_rewrite(&git.open(&path).unwrap(), "main", &local, &Cancel::new())
            .map_err(|error| format!("{error:#}"))
    };
    let agree = |case: &str| {
        let want = common::oracle::rewrite(&path, "main", &local);
        assert!(want.is_some(), "{case}");
        assert_eq!(rewrite(&built_in).ok(), want, "{case}");
    };
    run(&path, &["config", "url.https://elsewhere.example.com/.insteadOf", "elsewhere:"]);
    run(&path, &["config", "url.git@push.example.com:.pushInsteadOf", "https://elsewhere.example.com/"]);
    agree("rules that match nothing");
    run(&path, &["config", "url.https://mirror.example.com/.insteadOf", &address]);
    agree("an insteadOf rule that matches");
    run(&path, &["config", "url.https://push.example.com/.pushInsteadOf", &address]);
    agree("a pushInsteadOf rule that matches as well");
    run(&path, &["config", "remote.origin.pushurl", "elsewhere:team/work.git"]);
    agree("a push URL of its own, rewritten");
    let config = path.join(".git").join("config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("[url \"https://broken.example.com/\"]\n\tinsteadOf\n");
    std::fs::write(&config, text).unwrap();
    let got = rewrite(&built_in);
    assert!(got.as_ref().is_err_and(|error| error.contains("missing value")), "{got:?}");
    let page = built_in.get_remote_page_for(&built_in.open(&path).unwrap(), "origin");
    assert!(page.as_ref().is_err_and(|error| format!("{error:#}").contains("missing value")), "{page:?}");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

#[test]
fn the_attribute_check_of_line_staging_equals_gits() {
    let sandbox = Sandbox::new("picks_line_blocker");
    let path = sandbox.init("repo");
    run(&path, &["config", "diff.zip.textconv", "cat"]);
    run(&path, &["config", "diff.plain.xfuncname", "^x"]);
    run(&path, &["config", "filter.special.clean", "cat"]);
    sandbox.write(
        &path,
        ".gitattributes",
        "\"my file.dat\" filter=lfs\n*.zipped diff=zip\n*.plain diff=plain\n*.noted filter=lfs # note\n!neg.dat filter=lfs\n\
         *.unset -filter\nsub/** filter=special\n",
    );
    for name in ["my file.dat", "a.zipped", "a.plain", "a.noted", "neg.dat", "b.unset", "sub/deep.txt", "plain.txt"] {
        sandbox.write(&path, name, "text\n");
    }
    sandbox.commit(&path, "files");
    let built_in = native();
    let mut blocked = 0;
    for name in ["my file.dat", "a.zipped", "a.plain", "a.noted", "neg.dat", "b.unset", "sub/deep.txt", "plain.txt"] {
        let want = common::oracle::line_blocker(&path, name);
        let got = built_in.line_staging_blocker(&built_in.open(&path).unwrap(), name).expect("the built-in check");
        assert_eq!(want.is_some(), got.is_some(), "{name}: {want:?} {got:?}");
        if let (Some(driver), Some(said)) = (&want, &got) {
            assert!(said.contains(&format!("“{driver}”")), "{name}: {said}");
        }
        blocked += usize::from(want.is_some());
    }
    assert_eq!(blocked, 3, "the quoted pattern, the textconv driver and the subfolder rule block");
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// G2 recheck N2: two branches change one binary file differently. libgit2 gives both commits one patch ID (their
/// text is "Binary files differ"), and the binary flag it reads is not set until the patch is loaded, so the commit
/// was reported as already contained. Git tells the two apart and lists it. The built-in answer is Git's, or a
/// refusal that names the binary file; it is never a wrong list.
#[test]
fn n2_two_changes_of_one_binary_file_are_not_the_same_change() {
    let sandbox = Sandbox::new("picks_binary");
    let path = sandbox.init("repo");
    sandbox.write_bytes(&path, "logo.png", b"\x89PNG\r\n\x1a\n\0base\0\0");
    sandbox.write(&path, "readme.txt", "r\n");
    sandbox.commit(&path, "base");
    run(&path, &["checkout", "--quiet", "-b", "other"]);
    sandbox.write_bytes(&path, "logo.png", b"\x89PNG\r\n\x1a\n\0other\0\0");
    sandbox.commit(&path, "other logo");
    run(&path, &["checkout", "--quiet", "main"]);
    sandbox.write_bytes(&path, "logo.png", b"\x89PNG\r\n\x1a\n\0main-\0\0");
    sandbox.commit(&path, "main logo");
    let main = run(&path, &["rev-parse", "main"]).trim().to_string();
    let other = run(&path, &["rev-parse", "other"]).trim().to_string();
    let want = common::oracle::missing(&path, Some(&main), &other);
    assert_eq!(want.len(), 1, "Git lists the other branch's logo commit: {want:?}");
    let built_in = native();
    let location = built_in.open(&path).expect("open");
    match built_in.list_missing_commits(&location, Some(&main), &other, &Cancel::new()) {
        Ok(found) => assert_eq!(found.missing.into_iter().collect::<BTreeSet<_>>(), want, "a wrong list"),
        Err(error) => assert!(format!("{error:#}").contains("binary"), "{error:#}"),
    }
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

/// G2 recheck N5: with several `branch.<name>.merge` values Git tracks the first it reads, libgit2 answers with the
/// last. The status's upstream and its counts equal Git's, for values in one file and in two.
#[test]
fn n5_the_first_merge_value_names_the_upstream() {
    let sandbox = Sandbox::new("picks_merge_values");
    let path = sandbox.init("repo");
    sandbox.write(&path, "a.txt", "a\n");
    sandbox.commit(&path, "one");
    run(&path, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    sandbox.write(&path, "b.txt", "b\n");
    sandbox.commit(&path, "two");
    run(&path, &["update-ref", "refs/remotes/origin/dev", "HEAD"]);
    sandbox.write(&path, "c.txt", "c\n");
    sandbox.commit(&path, "three");
    run(&path, &["config", "remote.origin.url", "https://example.com/none.git"]);
    run(&path, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    run(&path, &["config", "branch.main.remote", "origin"]);
    run(&path, &["config", "branch.main.merge", "refs/heads/main"]);
    run(&path, &["config", "--add", "branch.main.merge", "refs/heads/dev"]);
    let describe =
        |status: &sgd_core::RepositoryStatus| format!("{:?} {} {}", status.upstream, status.ahead, status.behind);
    let want = describe(&common::oracle::recursive_status(&path).unwrap());
    assert!(want.contains("origin/main"), "Git tracks the first value: {want}");
    let built_in = native();
    let got = describe(&built_in.status(&built_in.open(&path).unwrap()).unwrap());
    assert_eq!(want, got);
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
    // The value of the global file comes before the local one (Git reads the global file first).
    let global = sandbox.path(&["global-config"]);
    std::fs::write(&global, "[branch \"main\"]\n\tmerge = refs/heads/dev\n").unwrap();
    run(&path, &["config", "include.path", global.to_str().unwrap()]);
    let want = describe(&common::oracle::recursive_status(&path).unwrap());
    let got = describe(&built_in.status(&built_in.open(&path).unwrap()).unwrap());
    assert_eq!(want, got, "a value from an included file");
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
