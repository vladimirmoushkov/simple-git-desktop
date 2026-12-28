//! The harness itself, and the first read every view starts with: open a checkout and read its status.

mod common;

use common::Sandbox;

#[test]
fn open_and_status_of_a_new_repository() {
    let git = common::native([]);
    let sandbox = Sandbox::new("open_and_status_of_a_new_repository");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "one\n");
    sandbox.commit(&repo, "first");
    sandbox.write(&repo, "a.txt", "two\n");
    sandbox.write(&repo, "b.txt", "new\n");

    let location = git.open(&repo).expect("open");
    let status = git.status(&location).expect("status");
    let mut paths: Vec<_> = status.changes.iter().map(|c| c.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["a.txt", "b.txt"]);
}
