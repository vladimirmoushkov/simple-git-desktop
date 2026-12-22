//! G3 review L1: two paths of one move that differ only in capitals, on a disk that holds only one of them. The second
//! one is always told "differs only in capitals", never "made by another program", whatever the number of writers:
//! the twins are written by one worker, in the index's order, so 8 writers end exactly as 1 does. Git 2.56.1 does the
//! same switch in its own copy; its outcome is recorded next to ours.

use super::g2fix3_writer::disk_ignores_case;
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::switch_branch_with_notices;
use sgd_core::native_write::worktree_writer::set_workers;
use std::path::Path;

const PAIRS: usize = 60;
const OTHERS: usize = 300;

/// A branch `twins` on top of `main` with PAIRS pairs `Twin<n>.txt` / `twin<n>.txt` (different content) and OTHERS
/// plain files, made as a tree object (the disk could not hold both names of a pair).
fn add_twins_branch(d: &Path) {
    use git2::{ObjectType, Repository, Signature, Time};
    let repo = Repository::open(d).unwrap();
    let mut entries: Vec<(String, git2::Oid)> = Vec::new();
    for n in 0..PAIRS {
        entries.push((format!("Twin{n}.txt"), repo.blob(format!("upper {n}\n").as_bytes()).unwrap()));
        entries.push((format!("twin{n}.txt"), repo.blob(format!("lower {n}\n").as_bytes()).unwrap()));
    }
    for n in 0..OTHERS {
        entries.push((format!("other{n}.txt"), repo.blob(format!("other {n}\n").as_bytes()).unwrap()));
    }
    let base = repo.revparse_single("main").unwrap().peel_to_tree().unwrap();
    for entry in base.iter() {
        entries.push((entry.name().unwrap().to_string(), entry.id()));
    }
    // a tree's entries are in byte order
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    entries.dedup_by(|a, b| a.0 == b.0);
    let mut raw = Vec::new();
    for (name, id) in &entries {
        raw.extend_from_slice(format!("100644 {name}\0").as_bytes());
        raw.extend_from_slice(id.as_bytes());
    }
    let tree = repo.find_tree(repo.odb().unwrap().write(ObjectType::Tree, &raw).unwrap()).unwrap();
    let parent = repo.revparse_single("main").unwrap().peel_to_commit().unwrap();
    let who = Signature::new("Fixture Committer", "committer@example.com", &Time::new(T0 + 960, 0)).unwrap();
    repo.commit(Some("refs/heads/twins"), &who, &who, "twins", &tree, &[&parent]).unwrap();
}

/// What a switch to `twins` leaves: the notices (sorted), the content of each pair's one file, and Git's status.
fn outcome(d: &Path, notices: &[String]) -> (Vec<String>, Vec<String>, String) {
    let mut notices = notices.to_vec();
    notices.sort();
    let contents = (0..PAIRS).map(|n| read(d, &format!("twin{n}.txt"))).collect();
    (notices, contents, git_ok(d, &["status", "--porcelain"]))
}

#[test]
fn twins_end_the_same_with_one_writer_and_with_eight() {
    let mut seen = Vec::new();
    for (turn, writers) in [1usize, 8, 1, 8].into_iter().enumerate() {
        let sb = Sandbox::new(&format!("l1_twins_{turn}"));
        let pair = Pair::new(&sb);
        if !disk_ignores_case(&pair.native) {
            evidence("l1 twins", "not run: this disk tells capitals apart");
            return;
        }
        pair.both(add_twins_branch);
        if turn == 0 {
            // Git's own switch, in its copy
            let git = git_try(&pair.git, &["switch", "-q", "twins"]);
            let git_status = git_ok(&pair.git, &["status", "--porcelain"]);
            evidence(
                "l1 twins",
                format!(
                    "git switch ok={}; twin0.txt holds {:?}; status lines {}",
                    git.ok(),
                    read(&pair.git, "twin0.txt"),
                    git_status.lines().count()
                ),
            );
        }
        set_workers(Some(writers));
        let notices = switch_branch_with_notices(&native(), &pair.location(), "twins", &Cancel::new());
        set_workers(None);
        let notices = notices.expect("the switch finishes");
        assert!(notices.iter().all(|n| !n.contains("another program") && !n.contains("changed while")), "{notices:?}");
        let capitals = notices.iter().filter(|n| n.contains("differs only in capitals")).count();
        assert_eq!(capitals, PAIRS, "{writers} writers: one capitals notice for each pair: {notices:?}");
        // the first of each pair in the index's order (capitals sort first) is the one on the disk
        for n in 0..PAIRS {
            assert_eq!(read(&pair.native, &format!("twin{n}.txt")), format!("upper {n}\n"), "{writers} writers");
        }
        seen.push((writers, outcome(&pair.native, &notices)));
    }
    for (writers, answer) in &seen[1..] {
        assert_eq!(answer, &seen[0].1, "{writers} writers end as 1 writer does");
    }
}
