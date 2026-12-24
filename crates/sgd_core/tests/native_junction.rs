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

/// The address `../x` typed in a folder that is a link, with an `x` beside the link and another beside the folder it leads
/// to: Git says which one is cloned, what the clone remembers, and where the next fetch goes. (Windows resolves `..` behind
/// a junction by the name; what both did is printed.)
#[test]
fn a_clone_from_an_address_beside_a_link_is_the_one_git_makes() {
    let sandbox = Sandbox::new("junction_beside");
    let sources = ["near", "far"].map(|side| {
        let source = sandbox.init(&format!("{side}/x"));
        sandbox.write(&source, "a.txt", side);
        sandbox.commit(&source, side);
        source
    });
    let base = sandbox.path(&["near", "base"]);
    std::fs::create_dir_all(sandbox.path(&["far", "folder"])).unwrap();
    link_folder(&base, &sandbox.path(&["far", "folder"]));
    let git = native();
    for (number, typed) in ["../x", "./../x/"].iter().enumerate() {
        let [ours, theirs] = ["ours", "theirs"].map(|side| base.join(format!("{side}{number}")));
        // (`PWD`, as a shell gives it: the folder by the name it was entered with)
        let shell = [("PWD", base.to_str().unwrap())];
        common::run_with(&shell, &base, &["clone", "--quiet", typed, theirs.file_name().unwrap().to_str().unwrap()]);
        let place = git.clone_repository(typed, &ours, &Cancel::new(), None).expect("clone");
        let ask = |what: &[&str]| [&ours, &theirs].map(|clone| run(clone, what).trim().to_string());
        let cloned = ask(&["log", "-1", "--format=%s"]);
        let address = ask(&["config", "remote.origin.url"]);
        println!("EVIDENCE|{typed} beside a link|ours, Git's: {cloned:?} {address:?}");
        assert_eq!(cloned[0], cloned[1], "the folder that is cloned");
        assert_eq!(address[0], address[1], "the address");
        for source in &sources {
            sandbox.write(source, "a.txt", &format!("more {number}"));
            sandbox.commit(source, &format!("{} again {number}", source.parent().unwrap().display()));
        }
        git.fetch(&place, &Cancel::new(), None).expect("fetch");
        run(&theirs, &["fetch", "--quiet"]);
        let fetched = ask(&["log", "-1", "--format=%s", "origin/main"]);
        assert_eq!(fetched[0], fetched[1], "the folder that is fetched from");
        assert!(fetched[0].contains("again"), "{fetched:?}");
    }
    unlink(&base);
}
