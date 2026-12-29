//! Names of one branch that differ only in capitals, on a disk that holds only one of them (G3 review L1). Git writes a
//! branch in the index's order and removes what stands in the way, so the last name wins; ours must leave the same
//! files, spelled the same, the same status and the same index entries, with any number of writers. Every expectation is
//! what Git 2.56.1 leaves in its own copy. On a disk that tells capitals apart the same cases must leave every file.

use super::g2fix3_writer::{can_make_links, disk_ignores_case};
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::worktree_writer::set_workers;
use sgd_core::native_write::{set_failpoint, switch_branch_with_notices};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// Enough other files that eight writers have work, and that the clashing names (capitals before `M`, the rest after it)
/// are far apart in the index's order.
const OTHERS: usize = 100;

enum Entry {
    File(&'static str, &'static str),
    Link(&'static str, &'static str),
    Submodule(&'static str),
}
use Entry::{File, Link, Submodule};

struct Case {
    name: &'static str,
    entries: Vec<Entry>,
    /// The paths that end without a file of their own on a disk that ignores capitals, in the index's order.
    lost: Vec<&'static str>,
}

fn case(name: &'static str, entries: Vec<Entry>, lost: &[&'static str]) -> Case {
    Case { name, entries, lost: lost.to_vec() }
}

/// Names that clash have contents of different lengths: two of one length, written within a second, Git's own status can
/// take for each other (it compares the time by the second), so its answer would depend on the clock.
fn cases() -> Vec<Case> {
    vec![
        case("files", vec![File("C.TXT", "five"), File("c.txt", "sixx")], &["C.TXT"]),
        case("equal", vec![File("SAME.txt", "s"), File("same.txt", "s")], &["SAME.txt"]),
        case("file-folder", vec![File("A", "one"), File("a/victim.txt", "two")], &["A"]),
        case("folder-file", vec![File("B/x", "three"), File("b", "four")], &["B/x"]),
        case("folder-link", vec![File("D/x", "seven"), Link("d", "../outside")], &["D/x"]),
        case("link-folder", vec![Link("D", "../outside"), File("d/x", "file")], &["D"]),
        case("link-file", vec![Link("D", "target"), File("d", "file")], &["D"]),
        case("file-link", vec![File("G", "file"), Link("g", "target")], &["G"]),
        case("letters", vec![File("É.txt", "upper"), File("é.txt", "in lower case")], &["É.txt"]),
        // more than the nine
        case(
            "three",
            vec![File("THREE.txt", "1"), File("Three.txt", "22"), File("three.txt", "333")],
            &["THREE.txt", "Three.txt"],
        ),
        case("below-a-lost-folder", vec![File("P/X", "1"), File("P/x", "22"), File("p", "333")], &["P/X", "P/x"]),
        case(
            "below-a-shared-folder",
            vec![File("Q/A/one", "1"), File("Q/a", "22"), File("q/B", "333"), File("q/b", "4444")],
            &["Q/A/one", "q/B"],
        ),
        case("folder-again", vec![File("AB/x", "1"), File("Ab", "22"), File("aB/y", "333")], &["AB/x", "Ab"]),
        case("same-name-in-both", vec![File("F/x", "1"), File("f/x", "22"), File("f/y", "333")], &["F/x"]),
        case("only-the-folder", vec![File("E/x", "1"), File("e/y", "22")], &[]),
        case("letters-in-a-folder", vec![File("Ä/x", "1"), File("Ä/y", "2"), File("ä", "33")], &["Ä/x", "Ä/y"]),
        case("letters-shared-folder", vec![File("Ö/x", "1"), File("ö/y", "22")], &[]),
        case("submodule-folder", vec![Submodule("S"), File("s/x", "1")], &[]),
        case("submodule-file", vec![Submodule("S"), File("s", "1")], &["S"]),
    ]
}

/// `git fast-import` of `stream`, whose trees may hold names this disk cannot hold side by side.
fn import(d: &Path, stream: &str) {
    let mut command = super::common::command();
    command.current_dir(d).args(["-c", "core.ignorecase=false", "fast-import", "--quiet", "--force"]);
    for (name, value) in base_variables() {
        command.env(name, value);
    }
    let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(stream.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success(), "fast-import");
}

/// A commit on `branch` on top of `parent` (and `second`) with `entries` and the other files.
fn commit(branch: &str, parent: &str, second: Option<&str>, entries: &[Entry], others: usize) -> String {
    let mut text = format!(
        "commit refs/heads/{branch}\ncommitter {} <{}> {} +0000\ndata {}\n{branch}\nfrom refs/heads/{parent}^0\n",
        COMMITTER.0,
        COMMITTER.1,
        T0 + 900,
        branch.len()
    );
    if let Some(second) = second {
        text.push_str(&format!("merge refs/heads/{second}\n"));
    }
    let mut blob = |mode: &str, path: &str, content: &str| {
        text.push_str(&format!("M {mode} inline {path}\ndata {}\n{content}\n", content.len()));
    };
    for entry in entries {
        match entry {
            File(path, content) => blob("100644", path, content),
            Link(path, target) => blob("120000", path, target),
            Submodule(_) => {}
        }
    }
    for n in 0..others {
        blob("100644", &format!("M{n:03}.txt"), &format!("other {n}"));
    }
    for entry in entries {
        if let Submodule(path) = entry {
            text.push_str(&format!("M 160000 {} {path}\n", "1".repeat(super::common::id_digits())));
        }
    }
    text.push('\n');
    text
}

/// Every name below `d` as the disk spells it: folders, files with their content, links with their target.
fn disk(d: &Path) -> String {
    fn walk(at: &Path, name: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).unwrap() {
            let entry = entry.unwrap();
            let spelled = format!("{name}{}", entry.file_name().to_string_lossy());
            if spelled == ".git" {
                continue;
            }
            let meta = std::fs::symlink_metadata(entry.path()).unwrap();
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(entry.path()).unwrap().to_string_lossy().replace('\\', "/");
                out.push(format!("{spelled} -> {target}"));
            } else if meta.is_dir() {
                out.push(format!("{spelled}/"));
                walk(&entry.path(), &format!("{spelled}/"), out);
            } else {
                out.push(format!("{spelled} = {}", String::from_utf8_lossy(&std::fs::read(entry.path()).unwrap())));
            }
        }
    }
    let mut out = Vec::new();
    walk(d, "", &mut out);
    out.sort();
    out.join("\n")
}

/// The index's entries: path to (mode, id and stage; modification time; size; flags).
fn index_of(d: &Path) -> BTreeMap<String, (String, String, String, String)> {
    let text = git_ok(d, &["-c", "core.quotepath=false", "ls-files", "-s", "--debug"]);
    let mut out = BTreeMap::new();
    let mut path = String::new();
    for line in text.lines() {
        let field = |name: &str| line.split(['\t', ' ']).skip_while(|part| *part != name).nth(1).map(str::to_string);
        if !line.starts_with(' ') {
            let (what, name) = line.split_once('\t').unwrap();
            path = name.to_string();
            out.insert(path.clone(), (what.to_string(), String::new(), String::new(), String::new()));
        } else if let Some(entry) = out.get_mut(&path) {
            if let Some(time) = field("mtime:") {
                entry.1 = time;
            }
            if let Some(size) = field("size:") {
                entry.2 = size;
                entry.3 = field("flags:").unwrap();
            }
        }
    }
    out
}

fn status(d: &Path) -> String {
    git_ok(d, &["-c", "core.quotepath=false", "status", "--porcelain=v2", "--untracked-files=all"])
}

fn symlinks_on(d: &Path) {
    git_ok(d, &["config", "core.symlinks", "true"]);
}

/// What a command left in a copy: the disk, the index entries, the status.
struct Left {
    disk: String,
    index: BTreeMap<String, (String, String, String, String)>,
    status: String,
}

fn left_in(d: &Path) -> Left {
    Left { disk: disk(d), index: index_of(d), status: status(d) }
}

/// Ours against Git's copy after the same command. An entry whose file the disk does not hold can't be compared by its
/// time and size (Git keeps those of the file it wrote and removed, or a size of 0 when it notices, by the clock); what
/// counts is that ours can never pass for the file that is there.
fn same_as_git(what: &str, git: &Left, ours: &Path, lost: &[&str]) {
    let ours = left_in(ours);
    assert_eq!(ours.disk, git.disk, "{what}: the files (left: ours, right: Git's)");
    let paths = |left: &Left| left.index.keys().cloned().collect::<Vec<_>>();
    assert_eq!(paths(&ours), paths(git), "{what}: the index's paths");
    for (path, entry) in &ours.index {
        let theirs = &git.index[path];
        assert_eq!((&entry.0, &entry.3), (&theirs.0, &theirs.3), "{what}: the index entry of {path}");
        if lost.contains(&path.as_str()) {
            assert_eq!((entry.1.as_str(), entry.2.as_str()), ("0:0", "0"), "{what}: {path} vouches for no file");
        } else if entry.0.starts_with("100") {
            // (a link's size is another matter: on Windows this engine records 0 for every link, Git the length of
            // its target, whether names clash or not)
            assert_eq!(entry.2, theirs.2, "{what}: the size in the index entry of {path}");
            assert_ne!(entry.1, "0:0", "{what}: {path} has the time of its file");
        }
    }
    assert_eq!(ours.status, git.status, "{what}: the status");
}

/// The notices name exactly the paths left out, and say why.
fn names_the_lost(what: &str, notices: &[String], lost: &[&str]) {
    let mut named: Vec<&str> = notices
        .iter()
        .map(|n| n.split_once(" differs only in capitals").unwrap_or_else(|| panic!("{what}: {n}")).0)
        // ("B/x is in B, which": the folder is what differs)
        .map(|n| n.split_once(" is in ").map_or(n, |(path, _)| path))
        .collect();
    named.sort();
    assert_eq!(named, lost, "{what}: {notices:?}");
}

fn back_to_main(d: &Path, clean: &str) {
    git_ok(d, &["switch", "-q", "-f", "main"]);
    if disk(d) != clean {
        git_ok(d, &["clean", "-q", "-ffdx"]);
        assert_eq!(disk(d), clean, "the copy is as it was");
    }
}

fn switch(pair: &Pair, branch: &str, writers: usize) -> Result<Vec<String>, String> {
    set_workers(Some(writers));
    let answer = switch_branch_with_notices(&native(), &pair.location(), branch, &Cancel::new());
    set_workers(None);
    answer.map_err(|error| format!("{error:#}"))
}

#[test]
fn clashing_names_end_as_git_leaves_them_with_one_writer_and_with_eight() {
    let sb = Sandbox::new("l1_twins");
    let pair = Pair::new(&sb);
    let ignores = disk_ignores_case(&pair.native);
    let links = can_make_links(&sb.root);
    write(&sb.root, "outside/keep.txt", "theirs\n");
    let outside = disk(&sb.path("outside"));
    let cases = cases();
    let stream: String = cases.iter().map(|c| commit(c.name, "main", None, &c.entries, OTHERS)).collect();
    pair.both(|d| {
        symlinks_on(d);
        import(d, &stream);
    });
    let (clean, clean_git) = (disk(&pair.native), disk(&pair.git));
    let mut sizes = Vec::new();
    for case in &cases {
        if !links && case.entries.iter().any(|entry| matches!(entry, Link(..))) {
            evidence("l1 twins", format!("{}: not run, this account cannot make links", case.name));
            continue;
        }
        let lost: &[&str] = if ignores { &case.lost } else { &[] };
        let git = git_try(&pair.git, &["switch", "-q", case.name]);
        assert!(git.ok() && git.stderr.is_empty(), "{}: Git switches without a word: {}", case.name, git.text());
        let theirs = left_in(&pair.git);
        sizes.extend(lost.iter().map(|path| format!("{path} {}", theirs.index[*path].2)));
        for (turn, writers) in [1, 8, 8, 1].into_iter().enumerate() {
            let what = format!("{}, {writers} writers, turn {turn}", case.name);
            let notices = switch(&pair, case.name, writers).unwrap_or_else(|error| panic!("{what}: {error}"));
            names_the_lost(&what, &notices, lost);
            same_as_git(&what, &theirs, &pair.native, lost);
            assert_eq!(disk(&sb.path("outside")), outside, "{what}: the folder outside");
            back_to_main(&pair.native, &clean);
        }
        back_to_main(&pair.git, &clean_git);
    }
    evidence(
        "l1 twins",
        format!(
            "{} cases, this disk ignores capitals: {ignores}; sizes Git keeps for the lost: {sizes:?}",
            cases.len()
        ),
    );
}

/// What the user has under a clashing name stays as it is, whatever the order of the writes: Git and ours both refuse,
/// or both take what is unchanged and tracked.
#[test]
fn what_the_user_has_under_a_clashing_name_is_never_written_over() {
    let sb = Sandbox::new("l1_mine");
    let pair = Pair::new(&sb);
    if !disk_ignores_case(&pair.native) {
        evidence("l1 mine", "not run: this disk tells capitals apart");
        return;
    }
    write(&sb.root, "outside/keep.txt", "theirs\n");
    let outside = disk(&sb.path("outside"));
    let both = [File("C.TXT", "five"), File("c.txt", "sixx")];
    let stream = commit("files", "main", None, &both, OTHERS)
        + &commit("folder", "main", None, &[File("B/x", "three"), File("b", "four")], OTHERS)
        + &commit("inside", "main", None, &[File("D/x", "seven"), File("d/y", "eight")], OTHERS)
        // `C.txt` is tracked here, and `taken` replaces it by two other spellings
        + &commit("tracked", "main", None, &[File("C.txt", "old")], 0)
        + &commit("taken", "main", None, &both, OTHERS);
    pair.both(|d| {
        symlinks_on(d);
        import(d, &stream);
    });
    let clean = disk(&pair.native);
    let link = |d: &Path| {
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir("../outside", d.join("d")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../outside", d.join("d")).unwrap();
    };
    type Mine<'a> = &'a dyn Fn(&Path);
    let mut setups: Vec<(&str, &str, &str, Mine<'_>, bool)> = vec![
        ("an untracked file", "main", "files", &|d| write(d, "C.txt", "mine"), false),
        ("an untracked file spelled as the one that is lost", "main", "files", &|d| write(d, "C.TXT", "mine"), false),
        ("an untracked file spelled as the one that stays", "main", "files", &|d| write(d, "c.txt", "mine"), false),
        ("an untracked file in the folder", "main", "folder", &|d| write(d, "B/mine.txt", "mine"), false),
        ("an edited file", "tracked", "taken", &|d| write(d, "C.txt", "mine"), false),
        ("an unchanged file", "tracked", "taken", &|_| {}, true),
    ];
    if can_make_links(&sb.root) {
        setups.push(("a link to a folder outside", "main", "inside", &link, false));
    }
    for (what, from, to, mine, goes) in setups {
        pair.both(|d| {
            git_ok(d, &["switch", "-q", from]);
            mine(d);
        });
        let before = (disk(&pair.native), status(&pair.native), index_of(&pair.native));
        let git = git_try(&pair.git, &["switch", "-q", to]);
        evidence("l1 mine", format!("{what}: Git says {}", git.text().replace('\n', " / ")));
        for writers in [1, 8] {
            let answer = switch(&pair, to, writers);
            assert_eq!(disk(&sb.path("outside")), outside, "{what}: the folder outside");
            if goes {
                assert!(git.ok(), "{what}: {}", git.text());
                names_the_lost(what, &answer.unwrap(), &["C.TXT"]);
                same_as_git(what, &left_in(&pair.git), &pair.native, &["C.TXT"]);
                git_ok(&pair.native, &["switch", "-q", "-f", from]);
                continue;
            }
            let said = answer.expect_err(what);
            evidence("l1 mine", format!("{what}: ours says {}", said.replace('\n', " / ")));
            let after = (disk(&pair.native), status(&pair.native), index_of(&pair.native));
            assert_eq!(after, before, "{what}, {writers} writers: nothing changed");
        }
        assert_eq!(git.ok(), goes, "{what}: Git's answer: {}", git.text());
        assert_eq!(disk(&sb.path("outside")), outside, "{what}: the folder outside, after Git");
        pair.both(|d| back_to_main(d, &clean));
    }
}

/// A file somebody makes between the proof and the write, under the name that is about to be written or under the one
/// that loses its place, stays with its content, and both paths are named.
#[test]
fn a_file_made_during_the_switch_under_a_clashing_name_stays() {
    for spelled in ["C.TXT", "c.txt", "C.txt"] {
        let sb = Sandbox::new("l1_between");
        let pair = Pair::new(&sb);
        if !disk_ignores_case(&pair.native) {
            evidence("l1 between", "not run: this disk tells capitals apart");
            return;
        }
        import(&pair.native, &commit("files", "main", None, &[File("C.TXT", "five"), File("c.txt", "sixx")], 3));
        let mine = pair.native.join(spelled);
        set_failpoint(Some(Box::new(move |name| {
            if name == "worktree:writes" {
                std::fs::write(&mine, "mine").unwrap();
            }
            None
        })));
        let notices = switch(&pair, "files", 1);
        set_failpoint(None);
        let notices = notices.expect("the switch goes on");
        assert!(disk(&pair.native).contains(&format!("{spelled} = mine")), "{spelled}: {}", disk(&pair.native));
        for path in ["C.TXT", "c.txt"] {
            assert!(notices.iter().any(|n| n.starts_with(path)), "{spelled}: {path} is named: {notices:?}");
        }
        let changed = git_ok(&pair.native, &["status", "--porcelain"]);
        assert_eq!(changed, " M C.TXT\n M c.txt\n", "{spelled}: both show as changed");
    }
}

/// The clashing names of the tests of the other writes, and the ones a disk that ignores capitals leaves out.
const CLASHING: [Entry; 4] = [File("B/x", "three"), File("C.TXT", "five"), File("b", "four"), File("c.txt", "sixx")];
const LEFT_OUT: [&str; 2] = ["B/x", "C.TXT"];

/// A fast-forward, by a merge and by a pull, writes through the same writer.
#[test]
fn a_fast_forward_leaves_clashing_names_as_git_does() {
    let sb = Sandbox::new("l1_forward");
    let pair = Pair::new(&sb);
    let lost: &[&str] = if disk_ignores_case(&pair.native) { &LEFT_OUT } else { &[] };
    let server = sb.path("server.git");
    git_ok(&sb.root, &["clone", "-q", "--bare", &pair.git.to_string_lossy(), &server.to_string_lossy()]);
    import(&server, &commit("main", "main", None, &CLASHING, OTHERS));
    pair.both(|d| {
        import(d, &commit("files", "main", None, &CLASHING, OTHERS));
        git_ok(d, &["remote", "add", "origin", &server.to_string_lossy().replace('\\', "/")]);
        git_ok(d, &["config", "branch.main.remote", "origin"]);
        git_ok(d, &["config", "branch.main.merge", "refs/heads/main"]);
    });
    let clean = disk(&pair.native);
    let head = git_ok(&pair.native, &["rev-parse", "HEAD"]).trim().to_string();
    let back = |d: &Path| {
        git_ok(d, &["reset", "-q", "--hard", &head]);
        git_ok(d, &["clean", "-q", "-ffdx"]);
        assert_eq!(disk(d), clean);
    };
    let engine = native_dated(T0 + 990);

    git_dated_ok(&pair.git, T0 + 990, &["merge", "-q", "--ff", "--no-edit", "files"]);
    let theirs = left_in(&pair.git);
    for writers in [1, 8, 8] {
        set_workers(Some(writers));
        let answer = engine.merge_branch(&pair.location(), "main", &head, "files", None, &Cancel::new());
        set_workers(None);
        answer.expect("a merge");
        same_as_git("a merge", &theirs, &pair.native, lost);
        back(&pair.native);
    }
    back(&pair.git);

    git_dated_ok(&pair.git, T0 + 990, &["pull", "-q", "--ff-only", "--no-rebase"]);
    let theirs = left_in(&pair.git);
    for writers in [1, 8, 8] {
        set_workers(Some(writers));
        let answer = engine.pull_noticing(&pair.location(), None, &Cancel::new(), None);
        set_workers(None);
        names_the_lost("a pull", &answer.expect("a pull"), lost);
        same_as_git("a pull", &theirs, &pair.native, lost);
        back(&pair.native);
    }
}

/// A stash with clashing names and a merge of two sides are refused by name before anything is written (Git does both).
#[test]
fn a_stash_and_a_merge_of_two_sides_with_clashing_names_are_refused_and_change_nothing() {
    let sb = Sandbox::new("l1_refused");
    let pair = Pair::new(&sb);
    let d = &pair.native;
    if !disk_ignores_case(d) {
        evidence("l1 refused", "not run: this disk tells capitals apart");
        return;
    }
    let stream = commit("files", "main", None, &CLASHING, 0)
        + &commit("side", "main", None, &[File("side.txt", "s")], 0)
        // a stash as `git stash` makes it: the index's commit, and the working folder's on top of both
        + &commit("stash-index", "main", None, &[], 0)
        + &commit("stash-work", "main", Some("stash-index"), &CLASHING, 0);
    import(d, &stream);
    git_ok(d, &["switch", "-q", "side"]);
    let side = git_ok(d, &["rev-parse", "HEAD"]).trim().to_string();
    git_dated_ok(d, T0 + 995, &["stash", "store", "-m", "clash", "refs/heads/stash-work"]);
    let engine = native_dated(T0 + 996);
    let stash = engine.stashes(&pair.location()).unwrap().remove(0);
    let before = snapshot(d);
    let stash = engine.apply_stash(&pair.location(), &stash, false, &Cancel::new()).map(|_| ());
    let merge = engine.merge_branch(&pair.location(), "side", &side, "files", None, &Cancel::new());
    for (what, answer) in [("stash", stash), ("merge", merge)] {
        let said = format!("{:#}", answer.expect_err(what));
        assert!(said.contains("only in capitals"), "{what}: {said}");
    }
    assert_eq!(snapshot(d), before, "nothing changed");
}
