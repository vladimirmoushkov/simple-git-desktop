//! A clone that borrows objects from another repository (`git clone --shared`, `--reference`; `objects/info/alternates`): the
//! diffs of its files and its stashes, beside Git. Both show short ids, and how long those are follows the number of objects:
//! Git counts the borrowed ones, too. Nothing is written into the folder they are borrowed from.

mod common;

use common::{Sandbox, command, oracle, run, run_input};
use sgd_core::{Cancel, DiffKind, DiffRequest, Git};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// With so many objects a short id has eight digits; with half as many, seven.
const EIGHT_DIGITS: usize = 18_000;

/// `count` objects that nothing else has, in one pack (or in a file each).
fn many(repo: &Path, tag: &str, count: usize) {
    let blobs: String = (0..count)
        .map(|number| format!("{tag} {number}\n"))
        .map(|text| format!("blob\ndata {}\n{text}\n", text.len()))
        .collect();
    run_input(repo, &blobs, &["fast-import", "--quiet"]);
}

/// A repository with two commits and `count` objects beside them.
fn source(sandbox: &Sandbox, name: &str, count: usize) -> PathBuf {
    let repo = sandbox.init(name);
    many(&repo, name, count);
    for text in ["one\n", "two\n"] {
        sandbox.write(&repo, "a.txt", text);
        sandbox.commit(&repo, text.trim());
    }
    repo
}

fn text(path: &Path) -> &str {
    path.to_str().expect("a name that is text")
}

fn clone(sandbox: &Sandbox, options: &[&str], from: &str, to: &Path) {
    run(&sandbox.root, &[&["clone", "--quiet"], options, &[from, text(to)]].concat());
}

fn shared(sandbox: &Sandbox, from: &Path, to: &Path) {
    clone(sandbox, &["--shared"], text(from), to);
}

fn borrows_from(repo: &Path) -> PathBuf {
    repo.join(".git/objects/info/alternates")
}

fn files(folder: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let (path, is_folder) = (entry.path(), entry.file_type().unwrap().is_dir());
            if is_folder {
                open.push(path.clone());
            }
            let bytes = (!is_folder).then(|| std::fs::read(&path).unwrap());
            found.insert(path, bytes);
        }
    }
    found
}

fn changed(sandbox: &Sandbox, repo: &Path) {
    sandbox.write(repo, "a.txt", "staged\n");
    run(repo, &["add", "a.txt"]);
    sandbox.write(repo, "a.txt", "in the folder\n");
    sandbox.write(repo, "new.txt", "new\n");
}

fn requests(repo: &Path) -> Vec<DiffRequest> {
    let head = run(repo, &["rev-parse", "HEAD"]).trim().to_string();
    [(DiffKind::Worktree, None), (DiffKind::Index, None), (DiffKind::Commit, Some(head))]
        .map(|(kind, commit)| DiffRequest {
            directory: repo.to_path_buf(),
            path: "a.txt".into(),
            old_path: None,
            kind,
            commit,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        })
        .into()
}

/// The diffs, a stash and a commit in `ours`, which is as `gits` is: as Git has them, with short ids of `digits` digits.
/// `lender`: whose objects are borrowed.
fn check(sandbox: &Sandbox, what: &str, [gits, ours]: [&Path; 2], lender: &Path, digits: usize) {
    changed(sandbox, gits);
    changed(sandbox, ours);
    let lent = files(&lender.join(".git"));
    let git = common::native([]);
    let here = git.open(ours).unwrap();
    for request in requests(ours) {
        let kind = request.kind;
        let shown = git.patch(&here, &request).unwrap_or_else(|error| panic!("{what}, {kind:?}: {error:#}"));
        assert_eq!(shown, oracle::patch(&request).unwrap(), "{what}, {kind:?}");
        let ids = shown.iter().find_map(|line| line.text.strip_prefix("index ")).unwrap();
        assert_eq!(ids.find("..").unwrap(), digits, "{what}, {kind:?}: {ids}");
    }
    stash(&git, ours).unwrap_or_else(|error| panic!("{what}: {error:#}"));
    run(gits, &["stash", "push", "--quiet", "--include-untracked"]);
    for name in ["refs/stash", "refs/stash^2", "refs/stash^3"] {
        let asked = |repo: &Path| run(repo, &["log", "-1", "--format=%T %s", name]);
        assert_eq!(asked(ours), asked(gits), "{what}: {name}");
    }
    sandbox.write(ours, "a.txt", "committed\n");
    run(ours, &["add", "a.txt"]);
    git.commit(&here, "on top", None, None, &Cancel::new()).unwrap_or_else(|error| panic!("{what}: {error:#}"));
    assert!(files(&lender.join(".git")) == lent, "{what}: something was written where the objects come from");
    run(ours, &["fsck", "--strict"]);
}

fn stash(git: &Git, repo: &Path) -> anyhow::Result<()> {
    git.stash(&git.open(repo)?, None, true, &Cancel::new()).map(drop)
}

/// Two clones that `make` makes alike.
fn twins(sandbox: &Sandbox, what: &str, make: impl Fn(&Path)) -> [PathBuf; 2] {
    ["git", "ours"].map(|who| {
        let folder = sandbox.path(&[&format!("{what} {who}")]);
        make(&folder);
        folder
    })
}

#[test]
fn diffs_and_a_stash_are_as_gits_where_objects_are_borrowed() {
    let sandbox = Sandbox::new("borrowed");
    let lender = source(&sandbox, "lender", EIGHT_DIGITS);
    let half = source(&sandbox, "half", EIGHT_DIGITS / 2);
    let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, text(&lender).replace('\\', "/"));
    let check = |what: &str, lender: &Path, digits: usize, make: &dyn Fn(&Path)| {
        let [gits, ours] = twins(&sandbox, what, make);
        check(&sandbox, what, [&gits, &ours], lender, digits);
    };
    check("shared", &lender, 8, &|folder| shared(&sandbox, &lender, folder));
    check("shared, fewer", &half, 7, &|folder| shared(&sandbox, &half, folder));
    check("reference", &lender, 8, &|folder| {
        clone(&sandbox, &[&format!("--reference={}", text(&lender))], &url, folder);
    });
    check("relative", &lender, 8, &|folder| {
        shared(&sandbox, &lender, folder);
        std::fs::write(borrows_from(folder), "# where from\n../../../lender/.git/objects\n").unwrap();
    });
    // half of them each
    let middle = sandbox.path(&["middle"]);
    shared(&sandbox, &half, &middle);
    many(&middle, "middle", EIGHT_DIGITS / 2);
    check("two steps", &middle, 8, &|folder| shared(&sandbox, &middle, folder));
    check("two steps, the first", &half, 8, &|folder| shared(&sandbox, &middle, folder));
    // a pack that is there twice counts twice, a folder that is named twice once
    check("both have the pack", &half, 8, &|folder| {
        shared(&sandbox, &half, folder);
        for (path, bytes) in files(&half.join(".git/objects/pack")) {
            let to = folder.join(".git/objects/pack").join(path.file_name().unwrap());
            std::fs::write(to, bytes.unwrap()).unwrap();
        }
    });
    check("named twice", &half, 7, &|folder| {
        shared(&sandbox, &half, folder);
        let named = std::fs::read_to_string(borrows_from(folder)).unwrap();
        std::fs::write(borrows_from(folder), format!("{named}{named}../../../half/.git/objects\n")).unwrap();
    });
}

/// Git says that such a folder is not there, and goes on.
#[test]
fn a_folder_to_borrow_from_that_is_gone_is_passed_over() {
    let sandbox = Sandbox::new("borrowed_gone");
    for (count, digits) in [(EIGHT_DIGITS / 2, 7), (EIGHT_DIGITS, 8)] {
        let lender = source(&sandbox, &format!("lender {digits}"), count);
        let gone = sandbox.path(&["gone", "objects"]);
        let [gits, ours] = twins(&sandbox, &format!("gone {digits}"), |folder| {
            shared(&sandbox, &lender, folder);
            let named = std::fs::read_to_string(borrows_from(folder)).unwrap();
            std::fs::write(borrows_from(folder), format!("{}\n{named}", text(&gone))).unwrap();
        });
        let said = command().current_dir(&gits).args(["rev-parse", "--short", "HEAD"]).output().unwrap();
        assert!(said.status.success() && String::from_utf8_lossy(&said.stderr).contains("gone"), "{said:?}");
        check(&sandbox, &format!("gone, {digits}"), [&gits, &ours], &lender, digits);
    }
}

/// Two borrowed objects whose ids begin alike, each in a file of its own: a short id has a digit more than they share.
#[test]
fn a_short_id_is_told_from_the_borrowed_ones() {
    let sandbox = Sandbox::new("borrowed_alike");
    let lender = sandbox.init("lender");
    run(&lender, &["config", "fastimport.unpackLimit", "100000"]);
    many(&lender, "loose", 2_000);
    let listed = run(&lender, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
    let ids: Vec<&str> = listed.lines().collect();
    let alike = |pair: &&[&str]| pair[0][..4] == pair[1][..4];
    let one = ids.windows(2).find(alike).expect("two that begin alike")[0];
    let shares = |id: &&&str| id[..4] == one[..4];
    assert!(ids.iter().filter(shares).count() > 1);
    let content = run(&lender, &["cat-file", "blob", one]);
    for text in ["before\n", content.as_str()] {
        sandbox.write(&lender, "a.txt", text);
        sandbox.commit(&lender, "loose");
    }
    let ours = sandbox.path(&["ours"]);
    shared(&sandbox, &lender, &ours);
    run(&ours, &["config", "core.abbrev", "4"]);
    let request = requests(&ours).pop().unwrap();
    let git = common::native([]);
    let shown = git.patch(&git.open(&ours).unwrap(), &request).unwrap();
    assert_eq!(shown, oracle::patch(&request).unwrap());
    let ids = shown.iter().find_map(|line| line.text.strip_prefix("index ")).unwrap();
    let short = ids.split("..").nth(1).unwrap().split(' ').next().unwrap();
    assert!(short.len() > 4 && one.starts_with(short), "{ids}: {one}");
}

/// Its several files are not read, so nobody knows how many objects there are: refused by name.
#[test]
fn an_index_of_many_packs_in_several_files_stops_a_diff_and_a_stash() {
    let sandbox = Sandbox::new("borrowed_layers");
    let repo = source(&sandbox, "repo", 200);
    run(&repo, &["repack", "--quiet", "-d"]);
    run(&repo, &["multi-pack-index", "write", "--incremental"]);
    changed(&sandbox, &repo);
    let git = common::native([]);
    let here = git.open(&repo).unwrap();
    let before = files(&repo);
    let error = stash(&git, &repo).unwrap_err().to_string();
    assert!(error.contains("an incremental multi-pack index") && error.contains("nothing was changed"), "{error}");
    let error = git.patch(&here, &requests(&repo)[0]).unwrap_err().to_string();
    assert!(error.contains("an incremental multi-pack index"), "{error}");
    assert!(files(&repo) == before, "nothing was changed");
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
