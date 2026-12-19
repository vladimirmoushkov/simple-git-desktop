//! A checkout opened through a junction (Windows) or a symbolic link (elsewhere): the network operations of the built-in
//! engine work on it as Git's own do (review L8 of recheck G2fix4: the fetch failed with "The file exists", because the
//! path was opened as given and not resolved). Fetch, pull, push and a clone into a folder below the link, each compared
//! with what the same operation does in the folder itself. No network: the remote is a local bare repository.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// A junction (Windows) or a symbolic link (elsewhere) at `link` that leads to the folder `target`.
fn link_folder(link: &Path, target: &Path) {
    #[cfg(windows)]
    {
        let plain = |path: &Path| PathBuf::from(path.to_string_lossy().replace('/', "\\"));
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(plain(link))
            .arg(plain(target))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).unwrap();
    }
}

struct World {
    sandbox: Sandbox,
    remote: PathBuf,
    /// A second clone of the remote, which the test moves ahead and pushes from.
    other: PathBuf,
    real: PathBuf,
    link: PathBuf,
}

fn world(name: &str) -> World {
    let sandbox = Sandbox::new(name);
    let remote = sandbox.path(&["remote.git"]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &text(&remote)]);
    let seed = sandbox.init("seed");
    sandbox.write(&seed, "a.txt", "a\n");
    sandbox.commit(&seed, "one");
    run(&seed, &["remote", "add", "origin", &text(&remote)]);
    run(&seed, &["push", "--quiet", "origin", "main"]);
    let (other, real) = (sandbox.path(&["other"]), sandbox.path(&["real"]));
    for clone in [&other, &real] {
        run(&sandbox.root, &["clone", "--quiet", "--no-hardlinks", &text(&remote), &text(clone)]);
    }
    let link = sandbox.path(&["link"]);
    link_folder(&link, &real);
    World { sandbox, remote, other, real, link }
}

fn advance(world: &World, name: &str) {
    world.sandbox.write(&world.other, name, "more\n");
    world.sandbox.commit(&world.other, name);
    run(&world.other, &["push", "--quiet", "origin", "main"]);
}

fn unlink(link: &Path) {
    if std::fs::remove_dir(link).is_err() {
        let _ = std::fs::remove_file(link);
    }
}

#[test]
fn fetch_pull_and_push_work_on_a_checkout_opened_through_a_link() {
    let world = world("junction_network");
    let git = native();
    let location = git.open(&world.link).expect("the checkout opens through the link");

    // fetch
    advance(&world, "b.txt");
    git.fetch(&location, &Cancel::new(), None).unwrap_or_else(|error| panic!("fetch through the link: {error:#}"));
    assert_eq!(
        run(&world.real, &["rev-parse", "origin/main"]).trim(),
        run(&world.other, &["rev-parse", "HEAD"]).trim(),
        "the fetch did not update origin/main"
    );

    // pull
    advance(&world, "c.txt");
    git.pull(&location, None).unwrap_or_else(|error| panic!("pull through the link: {error:#}"));
    assert!(world.real.join("c.txt").exists(), "the pull did not bring c.txt");
    assert_eq!(run(&world.real, &["rev-parse", "HEAD"]).trim(), run(&world.other, &["rev-parse", "HEAD"]).trim());
    assert!(run(&world.real, &["status", "--porcelain"]).trim().is_empty());

    // push
    world.sandbox.write(&world.real, "d.txt", "d\n");
    world.sandbox.commit(&world.real, "d");
    git.push(&location, "main", None, None).unwrap_or_else(|error| panic!("push through the link: {error:#}"));
    assert_eq!(
        run(&world.remote, &["rev-parse", "main"]).trim(),
        run(&world.real, &["rev-parse", "HEAD"]).trim(),
        "the push did not reach the remote"
    );
    unlink(&world.link);
}

#[test]
fn a_clone_into_a_folder_below_a_link_is_made() {
    let world = world("junction_clone");
    let parent = world.sandbox.path(&["parent"]);
    std::fs::create_dir_all(&parent).unwrap();
    let parent_link = world.sandbox.path(&["parent-link"]);
    link_folder(&parent_link, &parent);
    let git = native();
    let target = parent_link.join("cloned");
    git.clone_repository(&text(&world.remote), &target, &Cancel::new(), None)
        .unwrap_or_else(|error| panic!("clone below the link: {error:#}"));
    assert!(parent.join("cloned").join("a.txt").exists(), "the clone is not where the link leads");
    assert_eq!(
        run(&parent.join("cloned"), &["rev-parse", "HEAD"]).trim(),
        run(&world.real, &["rev-parse", "HEAD"]).trim()
    );
    unlink(&parent_link);
    unlink(&world.link);
}
