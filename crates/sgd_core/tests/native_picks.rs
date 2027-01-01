//! The reads around a rewrite (commit messages, the cherry-pick in progress, the
//! commits a branch lacks, a remote's URL, the upstream and push URL of a rewrite, the attribute check of line
//! staging) must equal what Git answers.

mod common;
#[path = "common/histories.rs"]
mod histories;

use common::{Sandbox, run, run_input};
use sgd_core::{Cancel, CherryPickState, Git};
use std::collections::{BTreeMap, BTreeSet};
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
}

/// Files whose names mean something else to a pattern or end with a blank, a file that becomes a folder and a folder that becomes
/// a file: the same change on both branches, and another one with the same names. (No checkout: Windows has no such files.)
#[test]
fn names_that_a_pattern_would_read_otherwise_equal_gits_cherry_marks() {
    /// What a commit does in its folder; None deletes the file.
    type Change = &'static [(&'static str, Option<&'static str>)];
    const CASES: [(&str, Change); 9] = [
        ("a star", &[("star*", Some("new"))]),
        ("a star and what it stands for", &[("star*", Some("new")), ("star-1", Some("new"))]),
        ("a set", &[("[ab]", Some("new"))]),
        ("a set and what it stands for", &[("[ab]", Some("new")), ("a", None)]),
        ("a blank at the end", &[("blank ", Some("new"))]),
        ("a blank at the end of a folder", &[("room /file ", Some("new"))]),
        ("marks", &[("!not", Some("new")), ("#mark", None), (":(top)a", Some("new"))]),
        ("a file becomes a folder", &[("thing", None), ("thing/inner", Some("new"))]),
        ("a folder becomes a file", &[("place/inner", None), ("place", Some("new"))]),
    ];
    const FILES: [&str; 12] = [
        "star*",
        "star-1",
        "[ab]",
        "a",
        "b",
        "blank ",
        "blank",
        "room /file ",
        "!not",
        "#mark",
        "thing",
        "place/inner",
    ];
    let text = |word: &str| format!("one\ntwo\n{word}\nfour\n");
    let put = |path: &str, word: &str| format!("M 100644 inline {path}\ndata {}\n{}\n", text(word).len(), text(word));
    let commit = |branch: &str, message: &str, from: &str, changes: &str| {
        let who = "committer A <a@example.com> 1700000000 +0000";
        format!(
            "commit refs/heads/{branch}\nmark :{}\n{who}\ndata {}\n{message}\n{from}{changes}\n",
            if message == "base" { 1 } else { 2 },
            message.len()
        )
    };
    // each case in two folders: one for the change that both branches have, one for the changes that differ
    let mut stream = String::new();
    let folders = |number: usize| [format!("same{number}"), format!("differs{number}")];
    let all: String = (0..CASES.len())
        .flat_map(folders)
        .flat_map(|folder| FILES.map(|file| put(&format!("{folder}/{file}"), "three")))
        .collect();
    stream.push_str(&commit("main", "base", "", &all));
    let mut messages = Vec::new();
    for branch in ["main", "other"] {
        for (number, (what, change)) in CASES.iter().enumerate() {
            for (folder, word) in folders(number).iter().zip(["", branch]) {
                let changes = change.iter().map(|(file, new)| match new {
                    Some(new) => put(&format!("{folder}/{file}"), &format!("{new}{word}")),
                    None => format!("D {folder}/{file}\n"),
                });
                let is_first = messages.len() == CASES.len() * 2;
                let from = if is_first { "from :1\n" } else { "" };
                let message = format!("{branch}: {what}, {folder}");
                stream.push_str(&commit(branch, &message, from, &changes.collect::<String>()));
                messages.push(message);
            }
        }
    }
    let sandbox = Sandbox::new("picks_odd_names");
    let path = sandbox.init("repo");
    // (with that protection Git for Windows takes no name with a star)
    run_input(&path, &stream, &["-c", "core.protectNTFS=false", "fast-import", "--quiet"]);
    let [main, other] = ["main", "other"].map(|branch| run(&path, &["rev-parse", branch]).trim().to_string());
    let built_in = native();
    for (from, to) in [(&main, &other), (&other, &main)] {
        let want = common::oracle::missing(&path, Some(from), to);
        assert_eq!(want.len(), CASES.len(), "Git takes one of the two changes of each case for the same: {want:?}");
        assert_eq!(missing_of(&built_in, &path, Some(from), to), want);
    }
}

/// A folder whose tree is missing or damaged stops neither Git nor this while no commit of the two branches changed anything in it.
/// Both stop for one in which a commit did.
#[test]
fn only_a_folder_that_a_commit_changed_has_to_be_readable() {
    for is_missing in [true, false] {
        for (folder, is_changed) in [("still", false), ("moving", true)] {
            let what = format!("{folder}, missing: {is_missing}");
            let sandbox = Sandbox::new(&format!("picks_tree_{folder}_{is_missing}"));
            let path = sandbox.init("repo");
            // (each with another text: two folders of the same content are one tree)
            for file in ["still/a.txt", "moving/a.txt", "top.txt"] {
                sandbox.write(&path, file, &format!("{file}\n"));
            }
            sandbox.commit(&path, "base");
            let tree = run(&path, &["rev-parse", &format!("HEAD:{folder}")]).trim().to_string();
            run(&path, &["checkout", "--quiet", "-b", "other"]);
            sandbox.write(&path, "moving/a.txt", "two\n");
            sandbox.commit(&path, "the same change on the other branch");
            sandbox.write(&path, "top.txt", "two\n");
            let lacking = sandbox.commit(&path, "a change that main lacks");
            run(&path, &["checkout", "--quiet", "main"]);
            sandbox.write(&path, "moving/a.txt", "two\n");
            let main = sandbox.commit(&path, "the change on main");
            histories::damage(&sandbox, &path, &tree, is_missing);

            let range = format!("{main}...{lacking}");
            let mut git = common::command();
            git.current_dir(&path).args(["rev-list", "--cherry-mark", "--right-only", &range, "--"]);
            assert_eq!(git.output().unwrap().status.success(), !is_changed, "Git: {what}");
            if is_changed {
                let built_in = native();
                let location = built_in.open(&path).expect("open");
                assert!(
                    built_in.list_missing_commits(&location, Some(&main), &lacking, &Cancel::new()).is_err(),
                    "{what}"
                );
            } else {
                let want = common::oracle::missing(&path, Some(&main), &lacking);
                assert_eq!(want, BTreeSet::from([lacking.clone()]), "Git: {what}");
                assert_eq!(missing_of(&native(), &path, Some(&main), &lacking), want, "{what}");
            }
        }
    }
}

/// A folder whose content is that of another one. Git's list takes it as it is, and so does ours, or ours is refused: for
/// a commit that both branches have, the folder is looked at. Nothing is kept of it: a pick of the commit reads it again and
/// changes nothing. That holds for a small folder and for a large one, damaged before the list or after it.
#[test]
fn a_pick_looks_at_the_folder_that_the_list_took_as_it_is() {
    for (files, is_on_both, is_damaged_before) in [
        (1, false, true),
        (1, false, false),
        (1, true, true),
        (200, false, true),
        (200, false, false),
        (200, true, true),
    ] {
        let what = format!("files: {files}, on both: {is_on_both}, before the list: {is_damaged_before}");
        let sandbox = Sandbox::new(&format!("picks_wrong_tree_{files}_{is_on_both}_{is_damaged_before}"));
        let path = sandbox.init("repo");
        for number in 0..files {
            sandbox.write(&path, &format!("folder/file{number:04}.txt"), &format!("{number}\n"));
        }
        sandbox.write(&path, "top.txt", "one\n");
        sandbox.commit(&path, "base");
        run(&path, &["checkout", "--quiet", "-b", "other"]);
        sandbox.write(&path, "folder/file0000.txt", "two\n");
        let changed = sandbox.commit(&path, "a change in the folder");
        sandbox.write(&path, "top.txt", "two\n");
        let tip = sandbox.commit(&path, "a change at the top");
        run(&path, &["checkout", "--quiet", "main"]);
        // (so the folder is another one than that of the commit, whatever it has in common with it)
        sandbox.write(&path, "folder/main.txt", "main\n");
        let mut main = sandbox.commit(&path, "a file on main");
        if is_on_both {
            sandbox.write(&path, "folder/file0000.txt", "two\n");
            main = sandbox.commit(&path, "the same change on main");
        }

        let object = |id: &str| path.join(".git/objects").join(&id[..2]).join(&id[2..]);
        let tree = run(&path, &["rev-parse", &format!("{changed}:folder")]).trim().to_string();
        let damage = || {
            sandbox.write(&path, "wrong.tmp", "WRONG\n");
            let blob = run(&path, &["hash-object", "-w", "wrong.tmp"]).trim().to_string();
            std::fs::remove_file(path.join("wrong.tmp")).unwrap();
            let listed = run(&path, &["ls-tree", &tree]);
            let right = run(&path, &["rev-parse", &format!("{changed}:folder/file0000.txt")]).trim().to_string();
            let wrong = run_input(&path, &listed.replace(&right, &blob), &["mktree"]).trim().to_string();
            assert_ne!(wrong, tree);
            histories::make_writable(&object(&tree));
            std::fs::remove_file(object(&tree)).unwrap();
            std::fs::rename(object(&wrong), object(&tree)).unwrap();
        };
        let built_in = native();
        let location = built_in.open(&path).expect("open");
        let list = || {
            let want = common::oracle::missing(&path, Some(&main), &tip);
            match built_in.list_missing_commits(&location, Some(&main), &tip, &Cancel::new()) {
                Ok(found) => assert_eq!(found.missing.into_iter().collect::<BTreeSet<_>>(), want, "{what}"),
                Err(error) => assert!(is_on_both && is_damaged_before, "{what}: {error:#}"),
            }
        };
        if is_damaged_before {
            damage();
            list();
        } else {
            list();
            damage();
        }

        let options = sgd_core::CherryPickOptions::default();
        let picked = built_in.cherry_pick(&location, &[changed], &options, None, &Cancel::new());
        let error = format!("{:#}", picked.expect_err(&what));
        assert!(error.contains(&tree), "{what}: {error}");
        assert_eq!(head(&path), main, "{what}");
        assert_eq!(run(&path, &["status", "--porcelain"]), "", "{what}");
        assert!(!path.join(".git/CHERRY_PICK_HEAD").exists() && !path.join(".git/index.lock").exists(), "{what}");
    }
}

/// The entries of a commit by their paths: mode and object.
type Entries = BTreeMap<&'static str, (&'static str, String)>;

/// A commit of these entries, made without a checkout: so a link, a mode and a submodule are the same on every system.
fn commit_of(path: &Path, entries: &Entries, parents: &[&str], message: &str) -> String {
    let kind = |mode: &str| if mode == "160000" { "commit" } else { "blob" };
    let lines: String =
        entries.iter().map(|(name, (mode, id))| format!("{mode} {} {id}\t{name}\n", kind(mode))).collect();
    // (an index without a file is written without the object of an empty folder, which libgit2 knows by itself with SHA-1 only)
    let tree = run_input(path, &lines, &["mktree", "--missing"]).trim().to_string();
    let parents = parents.iter().flat_map(|parent| ["-p", *parent]);
    run(path, &["commit-tree", "-m", message].into_iter().chain(parents).chain([tree.as_str()]).collect::<Vec<_>>())
        .trim()
        .to_string()
}

fn object_of(sandbox: &Sandbox, path: &Path, content: &[u8]) -> String {
    sandbox.write_bytes(path, "content.tmp", content);
    let id = run(path, &["hash-object", "-w", "--no-filters", "content.tmp"]).trim().to_string();
    std::fs::remove_file(path.join("content.tmp")).unwrap();
    id
}

/// What `list_missing_commits` says, or why it says nothing.
fn told_of(path: &Path, head: &str, tip: &str) -> Result<BTreeSet<String>, String> {
    let built_in = native();
    let location = built_in.open(path).expect("open");
    let found = built_in.list_missing_commits(&location, Some(head), tip, &Cancel::new());
    found.map(|found| found.missing.into_iter().collect()).map_err(|error| format!("{error:#}"))
}

/// Two commits that take the same files from the same content to the same content are the same change, whatever these files
/// are and whatever the attributes say of them: no patch ID is needed for that, and for some of them only Git can tell one.
/// Where the contents differ, a patch ID is needed, and the answer is Git's or a refusal in the words it always had.
#[test]
fn the_same_change_is_found_for_every_kind_of_file() {
    const BINARY: &str = "a commit changes a binary file";
    const SUBMODULE: &str = "a commit changes a submodule";
    const NOT_PLAIN: &str = "not a plain file";
    let lines = |last: &str| format!("one\ntwo\nthree\nfour\nfive\nsix\n{last}\n");
    for (number, attributes) in
        [None, Some("* -diff\n"), Some("* binary\n"), Some("*.bin diff\n")].into_iter().enumerate()
    {
        let sandbox = Sandbox::new(&format!("picks_same_change_{number}"));
        let path = sandbox.init("repo");
        let blob = |content: &[u8]| object_of(&sandbox, &path, content);
        let (old, new, other) =
            (blob(lines("old").as_bytes()), blob(lines("new").as_bytes()), blob(lines("other").as_bytes()));
        let (old_binary, new_binary, other_binary) = (blob(b"old\0"), blob(b"new\0"), blob(b"other\0"));
        let (to_one, to_two) = (blob(b"a.txt"), blob(b"c.txt"));
        let [one, two, three] = ["1", "2", "3"].map(|digit| digit.repeat(common::id_digits()));
        let empty = blob(b"");
        let mut base: Entries = BTreeMap::from([
            ("a.txt", ("100644", old.clone())),
            ("b.bin", ("100644", old_binary.clone())),
            ("c.txt", ("100644", blob(b"c\n"))),
            ("link", ("120000", to_one.clone())),
            ("sub", ("160000", one.clone())),
        ]);
        if let Some(attributes) = attributes {
            sandbox.write(&path, ".gitattributes", attributes);
            base.insert(".gitattributes", ("100644", blob(attributes.as_bytes())));
        }
        // what a commit does to the files (None: it deletes one); what another one does to the same files; and the words of a
        // refusal where the two are compared. (With `-diff` and `binary` a text is a binary file.)
        type Edit = Vec<(&'static str, Option<(&'static str, String)>)>;
        let text = if matches!(number, 1 | 2) { Some(BINARY) } else { None };
        let kinds: Vec<(&str, Edit, Edit, Option<&str>)> = vec![
            (
                "a text",
                vec![("a.txt", Some(("100644", new.clone())))],
                vec![("a.txt", Some(("100644", other.clone())))],
                text,
            ),
            (
                "a binary file",
                vec![("b.bin", Some(("100644", new_binary.clone())))],
                vec![("b.bin", Some(("100644", other_binary.clone())))],
                if number == 3 { None } else { Some(BINARY) },
            ),
            (
                "a mode",
                vec![("a.txt", Some(("100755", old.clone())))],
                vec![("a.txt", Some(("100755", new.clone())))],
                Some(NOT_PLAIN),
            ),
            (
                "a mode and the text",
                vec![("a.txt", Some(("100755", new.clone())))],
                vec![("a.txt", Some(("100755", other.clone())))],
                Some(NOT_PLAIN),
            ),
            (
                "a file added",
                vec![("added.txt", Some(("100644", new.clone())))],
                vec![("added.txt", Some(("100644", other.clone())))],
                text,
            ),
            (
                "an empty file added",
                vec![("added.txt", Some(("100644", empty.clone())))],
                vec![("added.txt", Some(("100644", other.clone())))],
                text,
            ),
            ("a file deleted", vec![("a.txt", None)], vec![("c.txt", None)], None),
            (
                "a submodule",
                vec![("sub", Some(("160000", two.clone())))],
                vec![("sub", Some(("160000", three)))],
                Some(SUBMODULE),
            ),
            (
                "a submodule added",
                vec![("another", Some(("160000", two.clone())))],
                vec![("another", Some(("160000", one.clone())))],
                Some(SUBMODULE),
            ),
            (
                "a file renamed",
                vec![("a.txt", None), ("moved.txt", Some(("100644", old.clone())))],
                vec![("a.txt", None), ("moved.txt", Some(("100644", new.clone())))],
                text,
            ),
            (
                "a link",
                vec![("link", Some(("120000", to_two.clone())))],
                vec![("link", Some(("120000", new.clone())))],
                Some(NOT_PLAIN),
            ),
            (
                "a link in the place of a file",
                vec![("a.txt", Some(("120000", to_two.clone())))],
                vec![("a.txt", Some(("120000", to_one.clone())))],
                Some(NOT_PLAIN),
            ),
            (
                "several files",
                vec![
                    ("a.txt", Some(("100644", new.clone()))),
                    ("b.bin", Some(("100644", new_binary.clone()))),
                    ("c.txt", None),
                ],
                vec![
                    ("a.txt", Some(("100644", other.clone()))),
                    ("b.bin", Some(("100644", new_binary))),
                    ("c.txt", None),
                ],
                if number == 3 { None } else { Some(BINARY) },
            ),
        ];
        let after = |before: &Entries, edit: &Edit| {
            let mut after = before.clone();
            for (name, entry) in edit {
                match entry {
                    Some(entry) => drop(after.insert(name, entry.clone())),
                    None => drop(after.remove(name)),
                }
            }
            after
        };
        let first = commit_of(&path, &base, &[], "base");
        let on_main = after(&base, &vec![("main.txt", Some(("100644", new.clone())))]);
        let main = commit_of(&path, &on_main, &[&first], "a file of main");
        for (what, edit, other_edit, refusal) in kinds {
            let what = format!("{what}, attributes: {attributes:?}");
            let with_edit = after(&base, &edit);
            let right = commit_of(&path, &with_edit, &[&first], "the change");
            let own = after(&with_edit, &vec![("own.txt", Some(("100644", new.clone())))]);
            let tip = commit_of(&path, &own, &[&right], "a file of its own");

            let head = commit_of(&path, &after(&on_main, &edit), &[&main], "the same change on main");
            let want = common::oracle::missing(&path, Some(&head), &tip);
            assert_eq!(want, BTreeSet::from([tip.clone()]), "Git: {what}");
            assert_eq!(told_of(&path, &head, &tip), Ok(want), "{what}");

            let head = commit_of(&path, &after(&on_main, &other_edit), &[&main], "another change on main");
            let want = common::oracle::missing(&path, Some(&head), &tip);
            assert_eq!(want, BTreeSet::from([right, tip.clone()]), "Git: {what}");
            match (told_of(&path, &head, &tip), refusal) {
                (Ok(found), None) => assert_eq!(found, want, "{what}"),
                (Err(error), Some(words)) => assert!(error.contains(words), "{what}: {error}"),
                (told, _) => panic!("{what}: {told:?}"),
            }
        }
    }
}

/// First commits, commits that change nothing, merges, and a change that is taken back and made again: what counts as the
/// same change is what Git takes for it.
#[test]
fn first_empty_merged_and_repeated_commits_are_the_same_change_where_git_says_so() {
    let sandbox = Sandbox::new("picks_same_edges");
    let path = sandbox.init("repo");
    let binary = |text: &str| ("100644", object_of(&sandbox, &path, format!("{text}\0").as_bytes()));
    let files = |pairs: &[(&'static str, &str)]| -> Entries {
        pairs.iter().map(|(name, text)| (*name, binary(text))).collect()
    };
    let commit = |pairs: &[(&'static str, &str)], parents: &[&str], message: &str| {
        commit_of(&path, &files(pairs), parents, message)
    };
    let compared = |what: &str, head: &str, tip: &str, missing: &[&String]| {
        let want = common::oracle::missing(&path, Some(head), tip);
        assert_eq!(want, missing.iter().map(|id| id.to_string()).collect(), "Git: {what}");
        assert_eq!(told_of(&path, head, tip), Ok(want), "{what}");
    };

    // (the same tree and another message: two commits)
    let (one, two) = (commit(&[("a", "x")], &[], "one"), commit(&[("a", "x")], &[], "two"));
    compared("two first commits with the same files", &one, &two, &[]);
    let (none, nothing) = (commit(&[], &[], "nothing"), commit(&[], &[], "nothing either"));
    compared("two first commits without a file", &none, &nothing, &[]);
    let later = commit(&[("a", "x")], &[&nothing], "the first file");
    compared("a first commit and a later one that adds the same", &one, &later, &[&nothing]);
    compared("the same the other way round", &later, &one, &[]);

    let base = commit(&[("a", "x"), ("k", "1")], &[], "base");
    let own = commit(&[("a", "x"), ("k", "1"), ("m", "m")], &[&base], "own");
    let empty_one = commit(&[("a", "x"), ("k", "1")], &[&base], "empty one");
    let empty_two = commit(&[("a", "x"), ("k", "1")], &[&empty_one], "empty two");
    let empty_main = commit(&[("a", "x"), ("k", "1"), ("m", "m")], &[&own], "empty on main");
    compared("empty commits, none on the other side", &own, &empty_two, &[&empty_one, &empty_two]);
    compared("empty commits on both sides", &empty_main, &empty_two, &[]);

    let side = commit(&[("a", "y"), ("k", "1")], &[&base], "a on a side branch");
    let changed = commit(&[("a", "x"), ("k", "2")], &[&base], "k");
    let merge = commit(&[("a", "y"), ("k", "2")], &[&changed, &side], "merge");
    let picked = commit(&[("a", "y"), ("k", "1"), ("m", "m")], &[&own], "a on main");
    let main_merge = commit(&[("a", "y"), ("k", "1"), ("m", "m")], &[&own, &side], "merge on main");
    compared("a merge that changes what a commit changes", &picked, &merge, &[&merge, &changed]);
    compared("two merges with the same change", &main_merge, &merge, &[&merge, &changed]);

    let back = commit(&[("a", "x"), ("k", "1")], &[&side], "back");
    let again = commit(&[("a", "y"), ("k", "1")], &[&back], "again");
    // (the one that takes it back has other contents and the same name: only its patch ID could tell it from the others)
    let told = told_of(&path, &picked, &again);
    assert!(told.as_ref().is_err_and(|error| error.contains("a commit changes a binary file")), "{told:?}");
    let head = commit(&[("a", "x"), ("k", "1"), ("m", "m")], &[&picked], "back on main");
    compared("changed, taken back and changed again", &head, &again, &[]);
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

/// Where attributes say that a text has no comparison, two commits that change it the same way are not the same change for Git
/// as soon as the file differs elsewhere. In which places they count is Git's answer, too: in the checkout (the file need not be
/// tracked), in `info/attributes` and in `core.attributesFile`, but not where only the index or only the commit has them. The
/// index of the checkout is not written for the question.
#[test]
fn attributes_count_for_the_same_change_where_git_reads_them() {
    for (place, counts) in [
        ("nowhere", false),
        ("the checkout", true),
        ("the checkout, untracked", true),
        ("a folder of the checkout", true),
        ("a folder of the checkout, untracked", true),
        ("only the index", false),
        ("the index and the commit", false),
        ("only the commit", false),
        ("a folder, the index and the commit", false),
        ("a folder that a sparse checkout leaves out", false),
        ("info/attributes", true),
        ("core.attributesFile", true),
    ] {
        let sandbox = Sandbox::new("picks_attributes");
        let path = sandbox.init("repo");
        let text = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n7\n{last}\n");
        let (top, folder) = (".gitattributes", "sub/.gitattributes");
        let (rule, rule_of_folder) = ("sub/a.txt -diff\n", "a.txt -diff\n");
        let commit = |message: &str| {
            run(&path, &["add", "-A"]);
            run(&path, &["commit", "-q", "-m", message]);
        };
        sandbox.write(&path, "kept/k.txt", "k\n");
        sandbox.write(&path, "sub/a.txt", &text("first", "old"));
        match place {
            "the checkout" | "the index and the commit" | "only the commit" => drop(sandbox.write(&path, top, rule)),
            place if place.starts_with("a folder") && !place.ends_with("untracked") => {
                drop(sandbox.write(&path, folder, rule_of_folder))
            }
            _ => {}
        }
        commit("base");
        run(&path, &["checkout", "-q", "-b", "side"]);
        sandbox.write(&path, "sub/a.txt", &text("first", "new"));
        commit("the change");
        run(&path, &["checkout", "-q", "main"]);
        sandbox.write(&path, "sub/a.txt", &text("another first", "old"));
        commit("elsewhere in the file");
        sandbox.write(&path, "sub/a.txt", &text("another first", "new"));
        commit("the change on main");
        match place {
            "the checkout, untracked" => drop(sandbox.write(&path, top, rule)),
            "a folder of the checkout, untracked" => drop(sandbox.write(&path, folder, rule_of_folder)),
            "only the index" => {
                sandbox.write(&path, top, rule);
                run(&path, &["add", top]);
                std::fs::remove_file(path.join(top)).unwrap();
            }
            "the index and the commit" => std::fs::remove_file(path.join(top)).unwrap(),
            "only the commit" => drop(run(&path, &["rm", "-q", top])),
            "a folder, the index and the commit" => std::fs::remove_file(path.join(folder)).unwrap(),
            "a folder that a sparse checkout leaves out" => {
                run(&path, &["sparse-checkout", "set", "--cone", "kept"]);
                assert!(!path.join(folder).exists());
            }
            "info/attributes" => drop(sandbox.write(&path, ".git/info/attributes", rule)),
            "core.attributesFile" => {
                sandbox.write(&path, ".git/of-mine", rule);
                run(&path, &["config", "core.attributesFile", path.join(".git/of-mine").to_str().unwrap()]);
            }
            _ => {}
        }
        let id = |name: &str| run(&path, &["rev-parse", name]).trim().to_string();
        let (head, tip) = (id("main"), id("side"));
        let want = common::oracle::missing(&path, Some(&head), &tip);
        assert_eq!(!want.is_empty(), counts, "Git: {place}");
        let index = || std::fs::read(path.join(".git/index")).unwrap();
        let before = index();
        match told_of(&path, &head, &tip) {
            Ok(found) if !counts => assert_eq!(found, want, "{place}"),
            Err(error) if counts => assert!(error.contains("a commit changes a binary file"), "{place}: {error}"),
            told => panic!("{place}: {told:?}"),
        }
        assert!(before == index(), "{place}: the index was written");
    }
}
