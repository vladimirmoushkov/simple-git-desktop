//! Git replaces the packs of a checkout that the app has read and still watches. Where Windows does not let it delete a pack
//! that is mapped, Git tries for 71 ms, asks in a terminal whether to try again, and otherwise leaves the old pack behind.
//! (Windows Server 2025 with NTFS deletes it all the same.) The watch, the engine and Git are the real ones.

#[path = "../../sgd_core/tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Sandbox, command, run};
use sgd_app::platform::PlatformFileWatcher;
use sgd_workspace::platform::FileWatcher;
use sgd_workspace::workflow::CheckoutWatch;

fn packs(checkout: &Path) -> Vec<PathBuf> {
    let folder = checkout.join(".git").join("objects").join("pack");
    let mut packs: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "pack" || extension == "idx"))
        .collect();
    packs.sort();
    packs
}

/// The old packs that this program still has mapped, deleted or not.
#[cfg(target_os = "linux")]
fn mapped(old: &[PathBuf]) -> usize {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    old.iter().filter(|pack| maps.contains(&*pack.to_string_lossy())).count()
}

/// What `git args` left of the old packs beside an engine with idle handles.
fn old_packs_after(sandbox: &Sandbox, name: &str, args: &[&str], released: bool) -> Vec<PathBuf> {
    let checkout = sandbox.init(name);
    sandbox.write(&checkout, "a.txt", "one\n");
    sandbox.write(&checkout, "b.txt", "two\n");
    sandbox.commit(&checkout, "packed");
    run(&checkout, &["repack", "-a", "-d", "-q"]);
    let old = packs(&checkout);
    assert_eq!(old.len(), 2, "{old:?}");
    let git = common::native([]);
    let location = git.open(&checkout).unwrap();
    let watch = CheckoutWatch::new(Some(Arc::new(PlatformFileWatcher) as Arc<dyn FileWatcher>));
    if released {
        let git = git.clone();
        watch.on_packs_change(move |objects| git.release_objects(objects));
    }
    watch.watch(&location);
    let started = Instant::now();
    while !watch.is_watching(&location) {
        assert!(started.elapsed() < Duration::from_secs(10), "the watch did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    let read = || {
        git.status(&location).unwrap();
        let page = git.history_page(&location, "HEAD", 0, 10).unwrap();
        assert!(!git.commit_files(&location, &page.items.last().unwrap().id, None).unwrap().is_empty());
        page.items.len()
    };
    sandbox.write(&checkout, "a.txt", "three\n");
    sandbox.commit(&checkout, "loose");
    let commits = read();
    #[cfg(target_os = "linux")]
    assert!(mapped(&old) > 0, "the engine holds the pack that it has read");
    let begun = Instant::now();
    let answer = command().current_dir(&checkout).args(args).stdin(Stdio::null()).output().unwrap();
    let took = begun.elapsed();
    let left: Vec<PathBuf> = packs(&checkout).into_iter().filter(|pack| old.contains(pack)).collect();
    let stderr = String::from_utf8_lossy(&answer.stderr);
    eprintln!(
        "EVIDENCE|packs|{args:?}, handles released: {released}: {} ms, old files left {} of {}, stderr {stderr:?}",
        took.as_millis(),
        left.len(),
        old.len()
    );
    assert!(answer.status.success(), "{args:?}: {answer:?}");
    assert_eq!(stderr, "", "{args:?}");
    // Linux deletes a file that is mapped: there the engine's own maps say whether it was let go.
    #[cfg(target_os = "linux")]
    {
        let started = Instant::now();
        while released && mapped(&old) > 0 {
            assert!(started.elapsed() < Duration::from_secs(5), "{args:?}: an idle engine still holds the old pack");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(mapped(&old) == 0, released, "{args:?}: what the test is there to see");
    }
    assert_eq!(read(), commits, "and the engine reads on");
    watch.stop();
    left
}

#[test]
fn git_deletes_the_old_packs_beside_an_idle_engine() {
    let sandbox = Sandbox::new("pack-release");
    for (number, args) in [&["repack", "-a", "-d", "-q"][..], &["gc", "--quiet"]].into_iter().enumerate() {
        let left = old_packs_after(&sandbox, &format!("released-{number}"), args, true);
        assert!(left.is_empty(), "{args:?} left {left:?}");
        // Without the release it depends on the Windows whether the old pack stays; the line above says what it was.
        let left = old_packs_after(&sandbox, &format!("kept-{number}"), args, false);
        assert!(cfg!(windows) || left.is_empty(), "{args:?} left {left:?}");
    }
}
