//! An object that is in the store proves nothing about what it leads to: a copy, a cleanup or a damaged disk leaves a
//! commit without its folders, or without the commits before it. A fetch, pull or clone gives nothing a reference unless all
//! that it needs is here; what is missing is asked for. Beside Git, which does the same.

mod common;

use common::{Sandbox, command, native, run, run_input};
use sgd_core::Cancel;
use sgd_core::native_write::set_failpoint;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;

/// A server of its own on 127.0.0.1, for the repositories below a folder. It ends with the value.
struct Served {
    process: Child,
    port: u16,
    log: PathBuf,
}

impl Served {
    fn new(root: &Path) -> Served {
        Served::with(root, &[])
    }

    fn with(root: &Path, environment: &[(&str, &str)]) -> Served {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native_transport/http_backend_server.py");
        let python = std::env::var("SGD_TEST_PYTHON")
            .unwrap_or_else(|_| if cfg!(windows) { "python".into() } else { "python3".into() });
        let log = root.join("requests.log");
        let mut process = Command::new(python)
            .arg("-I")
            .arg(script)
            .arg("--git")
            .arg(common::git_executable())
            .arg("--root")
            .arg(root)
            .arg("--log")
            .arg(&log)
            .envs(environment.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the HTTP server (needs Python 3)");
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let port = line.trim().strip_prefix("READY ").and_then(|port| port.parse().ok()).expect("the port");
        Served { process, port, log }
    }

    /// How often the list of references was asked for.
    fn lists(&self) -> usize {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        log.lines().filter(|line| line.starts_with("GET ")).count()
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// `server` has commits 1 to 8 on `main`, all in loose objects, each with files of its own in folders. `base` is at the
/// third, `middle` at the fifth, the annotated tag `noted` at the sixth. The seventh has a submodule.
struct Bench {
    sandbox: Sandbox,
    server: PathBuf,
    count: std::cell::Cell<usize>,
}

fn whole(folder: &Path) -> std::process::Output {
    command().current_dir(folder).args(["fsck", "--connectivity-only", "--no-dangling"]).output().unwrap()
}

fn refs(folder: &Path) -> String {
    run(folder, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"])
}

fn fetch(folder: &Path) -> anyhow::Result<()> {
    let git = native(Vec::new());
    git.fetch(&git.open(folder)?, &Cancel::new(), None).map(|_| ())
}

/// Fetches, and says how many packs came. Each has its `.keep` file until the references are written, and none has one afterwards.
fn fetch_kept(folder: &Path) -> (anyhow::Result<()>, usize) {
    let packs = folder.join(".git/objects/pack");
    let with = move |ending: &str| -> BTreeSet<String> {
        let names = std::fs::read_dir(&packs).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names.filter_map(|name| name.strip_suffix(ending).map(str::to_string)).collect()
    };
    let (before, came) = (with(".pack"), Rc::new(Cell::new(0)));
    let (look, count) = (with.clone(), came.clone());
    set_failpoint(Some(Box::new(move |step| {
        if step == "fetch:references" {
            let new: BTreeSet<String> = look(".pack").difference(&before).cloned().collect();
            assert_eq!(look(".keep"), new);
            count.set(new.len());
        }
        None
    })));
    let ended = fetch(folder);
    set_failpoint(None);
    assert_eq!(with(".keep"), BTreeSet::new());
    (ended, came.get())
}

fn git_fetch(folder: &Path) -> std::process::Output {
    command().current_dir(folder).args(["fetch", "--quiet", "--atomic"]).output().unwrap()
}

fn commit(folder: &Path, number: usize) {
    std::fs::create_dir_all(folder.join("deep/er")).unwrap();
    std::fs::write(folder.join("same.txt"), format!("content {number}\n")).unwrap();
    std::fs::write(folder.join(format!("deep/er/{number}.txt")), format!("deep {number}\n")).unwrap();
    std::fs::write(folder.join(format!("deep/{number}.txt")), format!("not so deep {number}\n")).unwrap();
    run(folder, &["add", "-A"]);
}

impl Bench {
    fn new(name: &str) -> Bench {
        let sandbox = Sandbox::new(name);
        let server = sandbox.path(&["server"]);
        run(&sandbox.root, &["init", "--quiet", "--initial-branch=main", server.to_str().unwrap()]);
        run(&server, &["config", "gc.auto", "0"]);
        for number in 1..=8 {
            commit(&server, number);
            if number == 7 {
                let digits = common::id_digits();
                let link = format!("160000,{},sub", "1234567890abcdef".repeat(4).split_at(digits).0);
                run(&server, &["update-index", "--add", "--cacheinfo", &link]);
            }
            run(&server, &["commit", "--quiet", "-m", &format!("number {number}")]);
            match number {
                3 => drop(run(&server, &["branch", "base"])),
                5 => drop(run(&server, &["branch", "middle"])),
                6 => drop(run(&server, &["tag", "-a", "-m", "noted", "noted"])),
                _ => {}
            }
        }
        Bench { sandbox, server, count: Default::default() }
    }

    fn id(&self, name: &str) -> String {
        run(&self.server, &["rev-parse", name]).trim().to_string()
    }

    /// Two clones of `base` that fetch by `rule`.
    fn pair(&self, rule: &str) -> [PathBuf; 2] {
        self.count.set(self.count.get() + 1);
        ["theirs", "ours"].map(|who| {
            let folder = self.sandbox.path(&[&format!("{who}{}", self.count.get())]);
            let (from, to) = (self.server.to_str().unwrap(), folder.to_str().unwrap());
            run(&self.sandbox.root, &["clone", "--quiet", "--no-local", "--single-branch", "--branch=base", from, to]);
            run(&folder, &["config", "remote.origin.fetch", rule]);
            run(&folder, &["config", "gc.auto", "0"]);
            folder
        })
    }

    fn file(&self, folder: &Path, id: &str) -> PathBuf {
        folder.join(".git/objects").join(&id[..2]).join(&id[2..])
    }

    /// Copies loose objects of the server. `name` ends with `*` for the commit with all that its folder holds.
    fn put(&self, folder: &Path, names: &[&str]) {
        for name in names {
            let mut ids = Vec::new();
            match name.strip_suffix('*') {
                Some(commit) => {
                    ids.push(self.id(commit));
                    ids.push(self.id(&format!("{commit}^{{tree}}")));
                    let all = run(&self.server, &["ls-tree", "-r", "-t", commit]);
                    let lines = all.lines().filter(|line| !line.contains(" commit "));
                    ids.extend(lines.map(|line| line.split_whitespace().nth(2).unwrap().to_string()));
                }
                None => ids.push(self.id(name)),
            }
            for id in ids {
                let to = self.file(folder, &id);
                std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                if !to.exists() {
                    std::fs::copy(self.file(&self.server, &id), to).unwrap();
                }
            }
        }
    }

    fn spoil(&self, folder: &Path, name: &str) {
        let file = self.file(folder, &self.id(name));
        std::fs::remove_file(&file).unwrap();
        std::fs::write(file, "rubbish").unwrap();
    }

    fn drop(&self, folder: &Path, name: &str) {
        std::fs::remove_file(self.file(folder, &self.id(name))).unwrap();
    }
}

const ALL: &str = "+refs/heads/*:refs/remotes/origin/*";
const MAIN: &str = "+refs/heads/main:refs/remotes/origin/main";
const NOTED: &str = "+refs/tags/noted:refs/tags/noted";

/// What is there without a reference: its name, the rule, the objects, those taken away again.
const LEFT_OVER: &[(&str, &str, &[&str], &[&str])] = &[
    ("the commit", MAIN, &["main"], &[]),
    ("the commit and its folder", MAIN, &["main", "main^{tree}"], &[]),
    ("the commit and the one before", MAIN, &["main", "main~1"], &[]),
    ("the commit, all branches", ALL, &["main"], &[]),
    ("two commits, all branches", ALL, &["main", "middle"], &[]),
    ("the tag", NOTED, &["noted"], &[]),
    ("the tag and its commit", NOTED, &["noted", "noted^{commit}"], &[]),
    ("all of the commit, nothing before", MAIN, &["main*"], &[]),
    ("all but a commit in the middle", MAIN, &["main*", "main~1*", "main~2*", "main~3*", "main~4*"], &["main~2"]),
    ("all but a file", MAIN, &["main*", "main~1*", "main~2*", "main~3*", "main~4*"], &["main~2:same.txt"]),
    ("all but a folder", MAIN, &["main*", "main~1*", "main~2*", "main~3*", "main~4*"], &["main~2:deep/er"]),
    ("all but a deep file", MAIN, &["main*", "main~1*", "main~2*", "main~3*", "main~4*"], &["main:deep/er/7.txt"]),
    ("all of it", MAIN, &["main*", "main~1*", "main~2*", "main~3*", "main~4*"], &[]),
];

fn compare_left_over(bench: &Bench, address: &str, served: Option<&Served>) {
    let mut wrong = Vec::new();
    for (case, rule, there, gone) in LEFT_OVER {
        let folders = bench.pair(rule);
        for folder in &folders {
            run(folder, &["config", "remote.origin.url", address]);
            bench.put(folder, there);
            gone.iter().for_each(|name| bench.drop(folder, name));
        }
        let [theirs, ours] = &folders;
        let by_git = git_fetch(theirs);
        assert!(by_git.status.success() && whole(theirs).status.success(), "{case}, Git: {by_git:?}");
        let before = served.map(Served::lists);
        let (ended, came) = fetch_kept(ours);
        // (libgit2 asks a server for the one branch, and then all is asked for; a folder gives both at once)
        if served.is_some() && *case == "the commit, all branches" && came != 2 {
            wrong.push(format!("{case}: {came} packs"));
        }
        if let Err(error) = ended {
            wrong.push(format!("{case}: {error:#}"));
            continue;
        }
        if !whole(ours).status.success() {
            wrong.push(format!("{case}: {:?}", whole(ours)));
        }
        let noted = |folder: &Path| std::fs::read_to_string(folder.join(".git/FETCH_HEAD")).unwrap();
        if noted(ours) != noted(theirs) {
            wrong.push(format!("{case}: FETCH_HEAD\n{}Git:\n{}", noted(ours), noted(theirs)));
        }
        if refs(ours) != refs(theirs) {
            wrong.push(format!("{case}:\n{}Git:\n{}", refs(ours), refs(theirs)));
        }
        if let Some(served) = served {
            let lists = served.lists() - before.unwrap();
            // one repeat; and the tag on a commit that is here takes a connection of its own, as before
            let tag = usize::from(there.contains(&"main~2*") && !gone.contains(&"main~2"));
            let most = 1 + usize::from(*case != "all of it") + tag;
            if lists > most {
                wrong.push(format!("{case}: {lists} connections"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn what_a_present_object_lacks_is_fetched_from_a_folder() {
    let bench = Bench::new("whole_folder");
    compare_left_over(&bench, bench.server.to_str().unwrap(), None);
}

#[test]
fn what_a_present_object_lacks_is_fetched_over_http() {
    let bench = Bench::new("whole_http");
    let served = Served::new(&bench.sandbox.root);
    compare_left_over(&bench, &format!("http://127.0.0.1:{}/server/.git", served.port), Some(&served));
}

/// `git replace` and `info/grafts` give a commit another history; when that is here, all is.
#[test]
fn a_replaced_or_grafted_commit_needs_what_git_reads() {
    let bench = Bench::new("whole_changed");
    for (case, there) in
        [("replaced", &["main"][..]), ("grafted", &["main*"]), ("grafted, a file is missing", &["main*"])]
    {
        let folders = bench.pair(MAIN);
        for folder in &folders {
            bench.put(folder, there);
            if case == "replaced" {
                run(folder, &["replace", &bench.id("main"), &bench.id("base")]);
            } else {
                std::fs::create_dir_all(folder.join(".git/info")).unwrap();
                std::fs::write(folder.join(".git/info/grafts"), format!("{}\n", bench.id("main"))).unwrap();
            }
            if case.ends_with("missing") {
                bench.drop(folder, "main:deep/er/8.txt");
            }
        }
        let [theirs, ours] = &folders;
        let objects = |folder: &Path| run(folder, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
        let before = objects(ours);
        let by_git = git_fetch(theirs);
        assert!(by_git.status.success(), "{case}, Git: {by_git:?}");
        if case == "replaced" {
            // (a fetch does not go on beside replaced objects yet; it says so)
            let unchanged = refs(ours);
            let error = fetch(ours).unwrap_err().to_string();
            assert!(error.contains("has replaced objects"), "{error}");
            assert_eq!(refs(ours), unchanged);
            continue;
        }
        fetch(ours).unwrap_or_else(|error| panic!("{case}: {error:#}"));
        assert_eq!(refs(ours), refs(theirs), "{case}");
        assert_eq!(objects(ours) == before, objects(theirs) == before, "{case}: whether something was fetched");
        assert_eq!(whole(ours).status.code(), whole(theirs).status.code(), "{case}");
    }
}

/// An object that is here and can't be read is named, and no reference is written.
#[test]
fn a_damaged_object_on_the_way_is_named() {
    let bench = Bench::new("whole_damaged");
    for (case, there, bad) in [
        ("the commit", &["main"][..], "main"),
        ("a commit before", &["main*", "main~1"], "main~1"),
        ("a folder", &["main*", "main~1*", "main~2*", "main~3*", "main~4*"], "main~2:deep"),
    ] {
        let [theirs, ours] = bench.pair(MAIN);
        for folder in [&theirs, &ours] {
            // (a tag that is followed would bring good copies)
            run(folder, &["config", "remote.origin.tagOpt", "--no-tags"]);
            bench.put(folder, there);
            bench.spoil(folder, bad);
        }
        let before = refs(&ours);
        let by_git = git_fetch(&theirs);
        assert!(!by_git.status.success(), "{case}, Git: {by_git:?}");
        assert_eq!(refs(&theirs), before, "{case}, Git");
        let error = fetch(&ours).unwrap_err().to_string();
        println!("{case}: {error}");
        assert!(error.contains(&bench.id(bad)) && error.contains("damaged"), "{case}: {error}");
        assert_eq!(refs(&ours), before, "{case}");
    }
}

/// The server's `info/grafts` hides what comes before a commit, and it says nothing about it: its pack lacks that.
#[test]
fn a_server_that_does_not_send_everything_changes_no_reference() {
    let bench = Bench::new("whole_lying");
    let served = Served::new(&bench.sandbox.root);
    let folders = [bench.pair(ALL), bench.pair(ALL)];
    std::fs::create_dir_all(bench.server.join(".git/info")).unwrap();
    std::fs::write(bench.server.join(".git/info/grafts"), format!("{}\n", bench.id("main"))).unwrap();
    let address = format!("http://127.0.0.1:{}/server/.git", served.port);
    for ([theirs, ours], address) in folders.iter().zip([address.as_str(), bench.server.to_str().unwrap()]) {
        for folder in [theirs, ours] {
            run(folder, &["config", "remote.origin.url", address]);
        }
        let before = refs(ours);
        let by_git = git_fetch(theirs);
        assert!(!by_git.status.success(), "{address}, Git: {by_git:?}");
        assert_eq!(refs(theirs), before, "{address}, Git");
        let lists = served.lists();
        let error = fetch(ours).unwrap_err().to_string();
        println!("{address}: {error}");
        assert!(error.contains("did not send all necessary objects"), "{address}: {error}");
        assert!(served.lists() - lists <= 2, "{address}: more than one repeat");
        assert_eq!(refs(ours), before, "{address}");
        // a pull stops there, too
        run(ours, &["config", "branch.base.merge", "refs/heads/main"]);
        let git = native(Vec::new());
        let location = git.open(ours).unwrap();
        git.pull_with_progress(&location, None, &Cancel::new(), None).map(|_| ()).unwrap_err();
        assert_eq!(refs(ours), before, "{address}");
        // and a clone
        let into = bench.sandbox.path(&[&format!("clone{}", served.lists())]);
        let by_git = command()
            .current_dir(&bench.sandbox.root)
            .args(["clone", "--quiet", "--no-local", address, &format!("{}-git", into.display())])
            .output()
            .unwrap();
        assert!(!by_git.status.success(), "{address}, Git: {by_git:?}");
        let error = git.clone_repository(address, &into, &Cancel::new(), None).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("did not send all necessary objects"), "{address}: {error}");
        assert!(!into.join(".git").exists(), "{address}");
    }
}

/// The history of a shallow clone ends where its list says, and of a repository that borrows objects a part is elsewhere.
#[test]
fn a_shallow_history_and_borrowed_objects_are_whole() {
    let bench = Bench::new("whole_shallow");
    let address = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, bench.server.display());
    let address = address.replace('\\', "/");
    let kinds: [(&str, &[&str]); 2] = [("shallow", &["--depth=2", "--no-single-branch"]), ("shared", &["--shared"])];
    let folders = kinds.map(|(kind, options)| {
        let two = ["theirs", "ours"].map(|who| {
            let folder = bench.sandbox.path(&[&format!("{who}-{kind}")]);
            let from = if kind == "shared" { bench.server.to_str().unwrap() } else { &address };
            let last = [from, folder.to_str().unwrap()];
            run(&bench.sandbox.root, &[&["clone", "--quiet"], options, &last].concat());
            folder
        });
        (kind, two)
    });
    commit(&bench.server, 9);
    run(&bench.server, &["commit", "--quiet", "-m", "number 9"]);
    run(&bench.server, &["branch", "another", "main~3"]);
    for (kind, [theirs, ours]) in &folders {
        let by_git = git_fetch(theirs);
        assert!(by_git.status.success(), "{kind}, Git: {by_git:?}");
        fetch(ours).unwrap_or_else(|error| panic!("{kind}: {error:#}"));
        assert_eq!(refs(ours), refs(theirs), "{kind}");
        assert_eq!(whole(ours).status.code(), whole(theirs).status.code(), "{kind}");
    }
}

/// A partial clone lacks what its remote has: only that. A commit from elsewhere without its files is not whole there.
#[test]
fn a_partial_clone_lacks_only_what_its_remote_promised() {
    let bench = Bench::new("whole_partial");
    run(&bench.server, &["config", "uploadpack.allowFilter", "true"]);
    let address = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, bench.server.display());
    let address = address.replace('\\', "/");
    let mut compared = 0;
    for filter in ["blob:none", "tree:0"] {
        for there in [&[][..], &["main"], &["main", "main^{tree}"], &["main", "main~1"]] {
            let folders = ["theirs", "ours"].map(|who| {
                let folder = bench.sandbox.path(&[&format!("{who}-{}-{}", &filter[..4], there.len())]);
                if folder.exists() {
                    std::fs::remove_dir_all(&folder).unwrap();
                }
                let (option, to) = (format!("--filter={filter}"), folder.to_str().unwrap());
                let options = ["--quiet", "--no-checkout", "--single-branch", "--branch=base", &option, &address, to];
                run(&bench.sandbox.root, &[&["clone"], &options[..]].concat());
                run(&folder, &["config", "remote.origin.fetch", ALL]);
                bench.put(&folder, there);
                folder
            });
            let [theirs, ours] = &folders;
            let by_git = git_fetch(theirs);
            fetch(ours).unwrap_or_else(|error| panic!("{filter} {there:?}: {error:#}"));
            assert_eq!(run(ours, &["rev-parse", "origin/main"]).trim(), bench.id("main"), "{filter} {there:?}");
            // (Git 2.56.1 ends with a "BUG:" of its own where a folder is here without what is in it)
            let works = by_git.status.success();
            assert!(
                works || String::from_utf8_lossy(&by_git.stderr).contains("BUG:"),
                "{filter} {there:?}: {by_git:?}"
            );
            compared += usize::from(works);
            if works {
                assert_eq!(refs(ours), refs(theirs), "{filter} {there:?}");
            }
            for folder in folders.iter().skip(usize::from(!works)) {
                let checked = command().current_dir(folder).args(["fsck", "--no-dangling"]).output().unwrap();
                assert!(checked.status.success(), "{filter} {there:?}, {}: {checked:?}", folder.display());
            }
        }
    }
    assert!(compared >= 6, "Git did only {compared} of 8");
}

/// Many new commits are looked at with several threads; what one of them lacks is found there, too.
#[test]
fn one_missing_file_among_many_commits_is_found() {
    let bench = Bench::new("whole_many");
    let mut text = String::new();
    for number in 1..=2_500 {
        text += &format!("commit refs/heads/long\ncommitter P <p@example.com> {} +0000\n", 1_000_000_000 + number * 60);
        text += &format!("data 2\nm\nM 100644 inline d/f{}\ndata 5\n{number:04}\n\n", number % 50);
    }
    run_input(&bench.server, &text, &["fast-import", "--quiet", "--force"]);
    let [_, ours] = bench.pair(ALL);
    // all that the server has, loose and without a reference, but for one file in the middle
    let gone = bench.id("long~1300:d/f0");
    let names = run(&bench.server, &["rev-list", "--objects", "long"]);
    let names: String = names.lines().map(|line| format!("{}\n", line.split(' ').next().unwrap())).collect();
    let pack = command()
        .current_dir(&bench.server)
        .args(["pack-objects", "--quiet", ours.join(".git/objects/pack/pack").to_str().unwrap()])
        .stdin(input(&bench.sandbox, &names.replace(&format!("{gone}\n"), "")))
        .output()
        .unwrap();
    assert!(pack.status.success(), "{pack:?}");
    assert!(!command().current_dir(&ours).args(["cat-file", "-e", &gone]).output().unwrap().status.success());
    fetch(&ours).unwrap();
    assert!(whole(&ours).status.success());
    assert_eq!(run(&ours, &["cat-file", "-t", &gone]).trim(), "blob");
}

fn input(sandbox: &Sandbox, text: &str) -> std::fs::File {
    let path = sandbox.path(&["input"]);
    std::fs::write(&path, text).unwrap();
    std::fs::File::open(path).unwrap()
}

/// A commit that is behind a reference is known, however far, also when what comes before it is missing there already.
#[test]
fn what_the_references_reach_is_not_looked_at_again() {
    let bench = Bench::new("whole_steps");
    let import = |folder: &Path, first: usize, last: usize, branch: &str, from: Option<&str>| {
        let mut text = String::new();
        for number in first..=last {
            text += &format!(
                "commit refs/heads/{branch}\ncommitter P <p@example.com> {} +0000\n",
                1_000_000_000 + number * 60
            );
            text += "data 2\nm\n";
            if let Some(from) = from.filter(|_| number == first) {
                text += &format!("from {from}\n");
            }
            text += &format!("M 100644 inline f{}\ndata 5\n{number:04}\n\n", number % 50);
        }
        run_input(folder, &text, &["fast-import", "--quiet", "--force"]);
    };
    import(&bench.server, 1, 3_000, "long", None);
    let [_, ours] = bench.pair(ALL);
    fetch(&ours).unwrap();
    // many references: nothing new opens nothing
    let mut text = String::new();
    for (number, id) in run(&bench.server, &["rev-list", "long"]).lines().take(2_000).enumerate() {
        text += &format!("create refs/heads/many/{number} {id}\n");
    }
    run_input(&bench.server, &text, &["update-ref", "--stdin"]);
    fetch(&ours).unwrap();
    let steps = |what: &str, most: usize| {
        let before = sgd_core::connectivity_steps_for_tests();
        fetch(&ours).unwrap();
        let steps = sgd_core::connectivity_steps_for_tests() - before;
        println!("{what}: {steps}");
        assert!(steps <= most, "{what}: {steps}");
    };
    steps("nothing new", 0);
    // the tip of another reference under a new name
    run(&bench.server, &["update-ref", "refs/heads/again", "long"]);
    steps("a new name", 0);
    // one commit on a tip: it, its folder and its file
    import(&bench.server, 3_001, 3_001, "long", Some("refs/heads/long^0"));
    steps("one commit", 6);
    assert!(whole(&ours).status.success());
}

/// `last - first + 1` commits, each with a file in a folder: four new objects each.
fn many(folder: &Path, branch: &str, first: usize, last: usize, from: Option<&str>) {
    let mut text = String::new();
    for number in first..=last {
        text +=
            &format!("commit refs/heads/{branch}\ncommitter P <p@example.com> {} +0000\n", 1_000_000_000 + number * 60);
        text += "data 2\nm\n";
        if let Some(from) = from.filter(|_| number == first) {
            text += &format!("from {from}\n");
        }
        text += &format!("M 100644 inline d{}/f{}\ndata 5\n{number:04}\n\n", number % 3, number % 50);
    }
    run_input(folder, &text, &["fast-import", "--quiet", "--force"]);
}

/// With a large pack only what it names and does not have is looked for. A fetch ends as Git's all the same.
#[test]
fn what_a_large_pack_does_not_have_is_looked_for() {
    let bench = Bench::new("whole_large");
    let served = Served::new(&bench.sandbox.root);
    many(&bench.server, "long", 1, 300, None);
    // [the folder, over HTTP], each [Git, ours]
    let folders = [bench.pair(ALL), bench.pair(ALL)];
    let addresses =
        [bench.server.to_str().unwrap().to_string(), format!("http://127.0.0.1:{}/server/.git", served.port)];
    let pairs = || folders.iter().zip(&addresses);
    for ([theirs, ours], address) in pairs() {
        for folder in [theirs, ours] {
            run(folder, &["config", "remote.origin.url", address]);
            assert!(git_fetch(folder).status.success());
        }
    }
    let same = |what: &str| {
        for ([theirs, ours], address) in pairs() {
            assert_eq!(refs(ours), refs(theirs), "{what}, {address}");
        }
    };
    let steps_of = |folder: &Path| {
        let before = sgd_core::connectivity_steps_for_tests();
        let result = fetch(folder);
        (result, sgd_core::connectivity_steps_for_tests() - before)
    };

    // All is there: the new objects themselves, over a thousand, are not read again.
    many(&bench.server, "long", 301, 600, Some("refs/heads/long^0"));
    for ([theirs, ours], address) in pairs() {
        assert!(git_fetch(theirs).status.success(), "{address}");
        let (result, steps) = steps_of(ours);
        result.unwrap();
        println!("all there, {address}: {steps} steps");
        assert!(steps < 100, "{address}: {steps} steps");
        assert!(whole(ours).status.success(), "{address}");
    }
    same("all there");

    // A file is named as a folder. It was here before.
    let good = bench.id("long");
    many(&bench.server, "odd", 601, 900, Some("refs/heads/long^0"));
    let file = bench.id("long:d0/f0");
    let id: Vec<u8> = (0..file.len()).step_by(2).map(|at| u8::from_str_radix(&file[at..at + 2], 16).unwrap()).collect();
    let entry = [b"40000 odd\0", id.as_slice()].concat();
    std::fs::write(bench.sandbox.path(&["entry"]), entry).unwrap();
    let made = command()
        .current_dir(&bench.server)
        .args(["hash-object", "-t", "tree", "-w", "--stdin"])
        .stdin(std::fs::File::open(bench.sandbox.path(&["entry"])).unwrap())
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let folder = String::from_utf8(made.stdout).unwrap().trim().to_string();
    let last = run(&bench.server, &["commit-tree", "-p", "odd", "-m", "odd", &folder]).trim().to_string();
    // (Git's server cannot pack that, so it is given the pack)
    let names = run(&bench.server, &["rev-list", "--objects", "odd", "^long"]);
    let mut names: String = names.lines().map(|line| format!("{}\n", line.split(' ').next().unwrap())).collect();
    names += &format!("{folder}\n{last}\n");
    let pack = command()
        .current_dir(&bench.server)
        .args(["pack-objects", "--quiet", "--stdout"])
        .stdin(input(&bench.sandbox, &names))
        .output()
        .unwrap();
    assert!(pack.status.success(), "{pack:?}");
    let slashes = |path: PathBuf| path.to_str().unwrap().replace('\\', "/");
    let packed = slashes(bench.sandbox.path(&["odd.pack"]));
    std::fs::write(&packed, pack.stdout).unwrap();
    let hook = slashes(bench.sandbox.path(&["give-the-pack"]));
    common::write_hook(&hook, format!("#!/bin/sh\ncat >/dev/null\nexec cat '{packed}'\n")).unwrap();
    // (only the global file is handed on to the server, and only from there Git takes this setting)
    let settings = slashes(bench.sandbox.path(&["giving.gitconfig"]));
    std::fs::write(&settings, format!("[uploadpack]\n\tpackObjectsHook = \"{hook}\"\n[safe]\n\tdirectory = *\n"))
        .unwrap();
    let giving = Served::with(&bench.sandbox.root, &[("GIT_CONFIG_GLOBAL", &settings)]);
    run(&bench.server, &["update-ref", "refs/heads/odd", &last]);
    let over_http = format!("http://127.0.0.1:{}/server/.git", giving.port);
    for ([theirs, ours], address) in folders.iter().zip([&addresses[0], &over_http]) {
        for folder in [theirs, ours] {
            run(folder, &["config", "remote.origin.url", address]);
        }
        let before = refs(ours);
        let by_git = git_fetch(theirs);
        assert!(!by_git.status.success(), "{address}, Git: {by_git:?}");
        println!("a file as a folder, {address}, Git: {}", String::from_utf8_lossy(&by_git.stderr));
        let error = format!("{:#}", fetch(ours).unwrap_err());
        println!("a file as a folder, {address}: {error}");
        if address == &over_http {
            assert!(error.contains(&file) && error.contains("damaged"), "{error}");
        }
        assert_eq!(refs(ours), before, "{address}");
    }
    same("a file as a folder");
    drop(giving);
    run(&bench.server, &["update-ref", "-d", "refs/heads/odd"]);

    // The commit before the new ones is not sent, and the server does not say so.
    many(&bench.server, "other", 1_001, 1_300, None);
    let hidden = run(&bench.server, &["rev-list", "--reverse", "other"]).lines().nth(50).unwrap().to_string();
    std::fs::create_dir_all(bench.server.join(".git/info")).unwrap();
    std::fs::write(bench.server.join(".git/info/grafts"), format!("{hidden}\n")).unwrap();
    for ([theirs, ours], address) in pairs() {
        for folder in [theirs, ours] {
            run(folder, &["config", "remote.origin.url", address]);
        }
        let before = refs(ours);
        let by_git = git_fetch(theirs);
        assert!(!by_git.status.success(), "{address}, Git: {by_git:?}");
        let error = fetch(ours).unwrap_err().to_string();
        assert!(error.contains("did not send all necessary objects"), "{address}: {error}");
        assert_eq!(refs(ours), before, "{address}");
        assert_eq!(run(ours, &["rev-parse", "refs/remotes/origin/long"]).trim(), good, "{address}");
    }
    same("a commit is missing");
}

/// A folder comes as a difference to one that is here, and both name a file that is not. The server cannot know that.
#[test]
fn a_folder_that_differs_from_one_that_lacks_a_file() {
    let bench = Bench::new("whole_thin");
    let served = Served::new(&bench.sandbox.root);
    many(&bench.server, "long", 1, 300, None);
    let folders = bench.pair(ALL);
    let address = format!("http://127.0.0.1:{}/server/.git", served.port);
    let file = bench.id("long:d0/f0");
    for folder in &folders {
        run(folder, &["config", "remote.origin.url", &address]);
        // (every object of its own, to take one away)
        run(folder, &["config", "fetch.unpackLimit", "100000"]);
        assert!(git_fetch(folder).status.success());
        run(folder, &["config", "--unset", "fetch.unpackLimit"]);
        std::fs::remove_file(bench.file(folder, &file)).unwrap();
        assert!(!whole(folder).status.success());
    }
    many(&bench.server, "long", 301, 600, Some("refs/heads/long^0"));
    let [theirs, ours] = &folders;
    let by_git = git_fetch(theirs);
    let result = fetch(ours);
    println!("Git: {by_git:?}\nours: {result:?}");
    assert_eq!(result.is_ok(), by_git.status.success());
    assert_eq!(refs(ours), refs(theirs));
    let there =
        |folder: &Path| command().current_dir(folder).args(["cat-file", "-e", &file]).status().unwrap().success();
    assert_eq!(there(ours), there(theirs));
}

/// A commit of `FORKS`: its name, those before it, its minute, and what it changes: `name=text`, or `-name`.
type Made = (&'static str, &'static [&'static str], usize, &'static [&'static str]);

struct Fork {
    name: &'static str,
    commits: &'static [Made],
    /// The branches of the folder that gets something, before and after. (`""`: not there)
    branches: &'static [(&'static str, &'static str, &'static str)],
    /// What that folder lacks.
    gone: &'static str,
    /// Its history is cut off at this commit.
    cut: &'static str,
    /// The sending side is told by `info/grafts` that this commit has none before it.
    hidden: &'static str,
    /// What Git does.
    good: bool,
}

const FORK: Fork = Fork { name: "", commits: &[], branches: &[], gone: "", cut: "", hidden: "", good: true };

/// `one` alone has the first text of `old`. `side` begins there.
const BEHIND: &[Made] = &[
    ("one", &[], 1, &["old=1", "d/a=1", "d/b=1"]),
    ("two", &["one"], 2, &["old=2", "d/b=2"]),
    ("side", &["one"], 3, &["side=1"]),
    ("merge", &["two", "side"], 4, &[]),
];
const LONGER: &[Made] = &[
    ("first", &[], 1, &["old=0", "d/a=1"]),
    ("one", &["first"], 2, &["old=1"]),
    ("two", &["one"], 3, &["old=2"]),
    ("three", &["two"], 4, &["old=3"]),
    ("side", &["two"], 5, &["side=1"]),
    ("merge", &["three", "side"], 6, &[]),
];

const FORKS: &[Fork] = &[
    Fork { name: "nothing is gone", commits: BEHIND, branches: &[("main", "two", "merge")], ..FORK },
    Fork {
        name: "a file behind the tip",
        commits: BEHIND,
        branches: &[("main", "two", "merge")],
        gone: "one:old",
        ..FORK
    },
    Fork {
        name: "a folder behind the tip",
        commits: BEHIND,
        branches: &[("main", "two", "merge")],
        gone: "one:d",
        ..FORK
    },
    Fork {
        name: "a new branch from behind the tip",
        commits: BEHIND,
        branches: &[("main", "two", "two"), ("new", "", "side")],
        gone: "one:old",
        ..FORK
    },
    Fork {
        name: "only another branch reaches where it began",
        commits: LONGER,
        branches: &[("main", "first", "side"), ("other", "three", "three")],
        gone: "two:old",
        ..FORK
    },
    Fork {
        name: "a second branch that moves is behind where it began",
        commits: LONGER,
        branches: &[("main", "three", "merge"), ("other", "first", "one")],
        gone: "two:old",
        ..FORK
    },
    Fork {
        name: "a branch with a beginning of its own",
        commits: &[
            ("one", &[], 1, &["old=1"]),
            ("two", &["one"], 2, &["old=2"]),
            ("side", &[], 3, &["side=1"]),
            ("merge", &["two", "side"], 4, &[]),
        ],
        branches: &[("main", "two", "merge")],
        gone: "one:old",
        ..FORK
    },
    Fork {
        name: "each commit is older than the one before it",
        commits: &[
            ("first", &[], 9, &["old=0"]),
            ("one", &["first"], 8, &["old=1"]),
            ("two", &["one"], 7, &["old=2"]),
            ("three", &["two"], 6, &["old=3"]),
            ("side", &["one"], 5, &["side=1"]),
            ("merge", &["three", "side"], 4, &[]),
        ],
        branches: &[("main", "three", "merge")],
        gone: "one:old",
        ..FORK
    },
    Fork {
        name: "the history is cut off before where it began",
        commits: LONGER,
        branches: &[("main", "three", "merge")],
        gone: "two:old",
        cut: "one",
        ..FORK
    },
    Fork {
        name: "a commit is not sent",
        commits: &[
            ("one", &[], 1, &["old=1"]),
            ("two", &["one"], 2, &["old=2"]),
            ("lost", &["one"], 3, &["side=1"]),
            ("side", &["lost"], 4, &["side=2"]),
            ("merge", &["two", "side"], 5, &[]),
        ],
        branches: &[("main", "two", "merge")],
        hidden: "side",
        good: false,
        ..FORK
    },
];

fn forked(at: &Path, commits: &[Made]) -> Vec<(&'static str, String)> {
    let mut ids: Vec<(&str, String)> = Vec::new();
    for (name, before, minute, changes) in commits {
        let id = |name: &str| ids.iter().find(|(known, _)| *known == name).unwrap().1.clone();
        // (the first one's files go on; those of the others are added)
        match before.split_first() {
            Some((first, others)) => {
                run(at, &["read-tree", "--reset", "-u", &id(first)]);
                for other in others {
                    let added = run(at, &["diff", "--name-only", "--diff-filter=A", &id(first), &id(other)]);
                    added.lines().for_each(|name| drop(run(at, &["checkout", "-q", &id(other), "--", name])));
                }
            }
            None => drop(run(at, &["rm", "-r", "-q", "-f", "--ignore-unmatch", "."])),
        }
        for change in *changes {
            let (file, text) = change.split_once('=').unwrap();
            let file = at.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!("{change} {text}\n")).unwrap();
        }
        run(at, &["add", "-A"]);
        let tree = run(at, &["write-tree"]);
        let mut text = format!("tree {}\n", tree.trim());
        before.iter().for_each(|name| text += &format!("parent {}\n", id(name)));
        let who = format!("P <p@example.com> {} +0000", 1_000_000_000 + minute * 60);
        text += &format!("author {who}\ncommitter {who}\n\n{name}\n");
        let id = run_input(at, &text, &["hash-object", "-t", "commit", "-w", "--stdin"]).trim().to_string();
        ids.push((name, id));
    }
    ids
}

/// The folder that gets something lacks an object of its past. Git takes for whole what its references reach, and so the
/// push and the fetch of a branch that began there go on. What is new has to be whole. Each case by Git and by us, as a push
/// into a folder and as a fetch.
#[test]
fn a_branch_that_began_behind_a_tip() {
    let mut wrong = Vec::new();
    for (number, case) in FORKS.iter().enumerate() {
        let sandbox = Sandbox::new(&format!("whole_forks_{number}"));
        let source = sandbox.path(&["source"]);
        run(&sandbox.root, &["init", "--quiet", "--initial-branch=unborn", source.to_str().unwrap()]);
        run(&source, &["config", "gc.auto", "0"]);
        let ids = forked(&source, case.commits);
        let id = |name: &str| ids.iter().find(|(known, _)| *known == name).unwrap().1.clone();
        let place = |at: &Path, which: &dyn Fn(&(&str, &'static str, &'static str)) -> &'static str| {
            for branch in case.branches {
                let (name, commit) = (format!("refs/heads/{}", branch.0), which(branch));
                if commit.is_empty() {
                    run(at, &["update-ref", "-d", &name]);
                } else {
                    run(at, &["update-ref", &name, &id(commit)]);
                }
            }
        };
        place(&source, &|(_, before, _)| before);
        let gone = (!case.gone.is_empty()).then(|| {
            let (commit, path) = case.gone.split_once(':').unwrap();
            run(&source, &["rev-parse", &format!("{}:{path}", id(commit))]).trim().to_string()
        });
        let folders = ["pushed-by-git", "pushed-by-us", "fetched-by-git", "fetched-by-us"].map(|name| {
            let folder = sandbox.path(&[name]);
            run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=unborn", folder.to_str().unwrap()]);
            run(&folder, &["config", "gc.auto", "0"]);
            run(&folder, &["config", "fetch.unpackLimit", "1000"]);
            run(&folder, &["remote", "add", "origin", source.to_str().unwrap()]);
            run(&source, &["remote", "add", name, folder.to_str().unwrap()]);
            run(&folder, &["config", "remote.origin.fetch", "+refs/heads/*:refs/heads/*"]);
            run(&folder, &["fetch", "--quiet", "origin"]);
            run(&folder, &["config", "--unset", "fetch.unpackLimit"]);
            if !case.cut.is_empty() {
                std::fs::write(folder.join("shallow"), format!("{}\n", id(case.cut))).unwrap();
            }
            if let Some(id) = &gone {
                std::fs::remove_file(folder.join("objects").join(&id[..2]).join(&id[2..])).unwrap();
            }
            folder
        });
        place(&source, &|(_, _, after)| after);
        if !case.hidden.is_empty() {
            std::fs::create_dir_all(source.join(".git/info")).unwrap();
            std::fs::write(source.join(".git/info/grafts"), format!("{}\n", id(case.hidden))).unwrap();
        }
        for (folder, name) in folders.iter().zip(["push, Git", "push", "fetch, Git", "fetch"]) {
            let before = refs(folder);
            let steps = sgd_core::connectivity_steps_for_tests();
            let done = match name {
                "push, Git" => {
                    let names = case.branches.iter().map(|branch| branch.0);
                    let args: Vec<&str> = ["push", "--quiet", "pushed-by-git"].into_iter().chain(names).collect();
                    let done = command().current_dir(&source).args(args).output().unwrap();
                    done.status.success().then_some(()).ok_or(format!("{done:?}"))
                }
                "fetch, Git" => {
                    let done = git_fetch(folder);
                    done.status.success().then_some(()).ok_or(format!("{done:?}"))
                }
                "push" => case.branches.iter().filter(|branch| branch.1 != branch.2).try_for_each(|branch| {
                    let git = native(Vec::new());
                    let place = git.open(&source).unwrap();
                    let done =
                        git.push_with_progress(&place, branch.0, Some("pushed-by-us"), None, &Cancel::new(), None);
                    done.map(|_| ()).map_err(|error| format!("{error:#}"))
                }),
                _ => fetch(folder).map_err(|error| format!("{error:#}")),
            };
            let steps = sgd_core::connectivity_steps_for_tests() - steps;
            println!("{}, {name}: {done:?}, {steps} steps", case.name);
            let expected = if case.good {
                let mut lines: Vec<String> =
                    case.branches.iter().map(|branch| format!("refs/heads/{} {} \n", branch.0, id(branch.2))).collect();
                lines.sort();
                lines.concat()
            } else {
                before
            };
            if done.is_ok() != case.good || refs(folder) != expected {
                wrong.push(format!("{}, {name}: {done:?}\n{}", case.name, refs(folder)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
