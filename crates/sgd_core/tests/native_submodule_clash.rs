//! A submodule whose files differ only in capitals (G3 review L1): its first checkout, and the move to another recorded
//! commit, leave what Git leaves on a disk that holds only one of the names. The cases themselves are in
//! `native_local_writes/l1_twins.rs`; a submodule's clone from disk needs `protocol.file.allow=always` in the global
//! configuration, which that binary doesn't have.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::native_write::worktree_writer::set_workers;
use sgd_core::{Cancel, Git};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Enough files that eight writers have work.
const OTHERS: usize = 100;

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The files (as the disk spells them, with their content), the index's entries and the status.
fn state(checkout: &Path) -> String {
    common::cache_tree::assert_right(checkout);
    fn walk(at: &Path, name: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(at).unwrap() {
            let entry = entry.unwrap();
            let spelled = format!("{name}{}", entry.file_name().to_string_lossy());
            if spelled == ".git" {
                continue;
            }
            if entry.path().is_dir() {
                walk(&entry.path(), &format!("{spelled}/"), out);
            } else {
                out.push(format!("{spelled} = {}", std::fs::read_to_string(entry.path()).unwrap()));
            }
        }
    }
    let mut files = Vec::new();
    walk(checkout, "", &mut files);
    files.sort();
    let head = run(checkout, &["rev-parse", "HEAD"]);
    let index = run(checkout, &["ls-files", "-s"]);
    let status = run(checkout, &["status", "--porcelain=v2"]);
    format!("{}\n{head}\n{index}\n{status}", files.join("\n"))
}

#[test]
fn a_submodule_with_clashing_names_is_checked_out_as_git_does() {
    let _ = common::git_executable();
    let home = PathBuf::from(std::env::var_os("HOME").expect("the test home"));
    // added to what the test home has (the identity of the commits)
    let config = home.join(".gitconfig");
    let original = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{original}[protocol \"file\"]\n\tallow = always\n")).unwrap();
    let sandbox = Sandbox::new("submodule_clash");
    let library = sandbox.init("library");
    sandbox.write(&library, "a.txt", "a\n");
    sandbox.commit(&library, "one");
    let base = run(&library, &["rev-parse", "HEAD"]).trim().to_string();
    let mut stream =
        format!("commit refs/heads/clash\ncommitter T <t@example.com> 1700000000 +0000\ndata 0\nfrom {base}\n");
    let clashing = [("B/x", "three"), ("C.TXT", "five"), ("b", "four"), ("c.txt", "in lower case")];
    let others: Vec<String> = (0..OTHERS).map(|n| format!("M{n:03}.txt")).collect();
    for (path, content) in clashing.into_iter().chain(others.iter().map(|name| (name.as_str(), "other"))) {
        stream.push_str(&format!("M 100644 inline {path}\ndata {}\n{content}\n", content.len()));
    }
    let mut child = common::command()
        .current_dir(&library)
        .args(["-c", "core.ignorecase=false", "fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stream.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success(), "fast-import");
    let clash = run(&library, &["rev-parse", "clash"]).trim().to_string();

    let superproject = sandbox.init("super");
    for path in ["new", "moved"] {
        run(&superproject, &["submodule", "add", "--quiet", &text(&library), path]);
    }
    let record = |checkout: &Path, path: &str, id: &str| {
        run(checkout, &["update-index", "--cacheinfo", &format!("160000,{id},{path}")]);
    };
    record(&superproject, "new", &clash);
    record(&superproject, "moved", &base);
    run(&superproject, &["commit", "--quiet", "-m", "submodules"]);
    let copy = |name: &str| {
        let path = sandbox.path(&[name]);
        run_with(&[], &sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&superproject), &text(&path)]);
        run(&path, &["submodule", "--quiet", "update", "--init", "--", "moved"]);
        record(&path, "moved", &clash);
        path
    };
    let oracle = copy("oracle");
    run(&oracle, &["submodule", "--quiet", "update", "--init", "--", "new", "moved"]);
    let names = std::fs::read_dir(oracle.join("new")).unwrap().flatten();
    let one = names.filter(|e| e.file_name().eq_ignore_ascii_case("c.txt")).count() == 1;
    println!("this disk holds {} of the two names", if one { "one" } else { "both" });

    for writers in [1, 8] {
        let ours = copy(&format!("ours-{writers}"));
        let git: Git = common::native(Vec::new());
        let location = git.open(&ours).unwrap();
        set_workers(Some(writers));
        let first = git.initialize_submodules(&location, &["new".to_string()], None, &Cancel::new());
        let moved = git.check_out_recorded_submodules(&location, &["moved".to_string()], None, &Cancel::new());
        set_workers(None);
        for (what, answer) in [("the first checkout", first), ("the move", moved)] {
            if !one {
                answer.expect(what);
                continue;
            }
            // finished as Git finishes it, and the files left out are said the one way an update can: as its text
            let said = format!("{:#}", answer.expect_err(what));
            let named = said.lines().filter_map(|l| l.split_once(" differs only in capitals")).map(|l| l.0);
            // ("B/x is in B, which": the folder is what differs)
            let named: Vec<&str> = named.map(|l| l.split_once(" is in ").map_or(l, |(path, _)| path)).collect();
            assert_eq!(named, ["B/x", "C.TXT"], "{what}: {said}");
            assert!(said.contains("The update is done"), "{what}: {said}");
        }
        for path in ["new", "moved"] {
            assert_eq!(state(&ours.join(path)), state(&oracle.join(path)), "{path}, {writers} writers (right: Git's)");
        }
    }
}

#[test]
fn where_capitals_do_not_count() {
    common::again_on_both_disks_that_ignore_capitals(&[]);
}
