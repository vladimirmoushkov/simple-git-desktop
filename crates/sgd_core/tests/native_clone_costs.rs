//! One clone in a process of its own, for `tools/nogit/clone-files.py`, which measures it from outside (time, processor time,
//! peak memory) beside Git's. Not a check: it runs only when it is asked for with `--ignored`, and does nothing without the
//! two variables. `SIMPLE_GIT_DESKTOP_CLONE_CHECKOUT` chooses who writes the files, as in the app.

mod common;

use sgd_core::{Cancel, Progress};
use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[test]
#[ignore = "one clone for tools/nogit/clone-files.py"]
fn one_clone() {
    let (Some(from), Some(to)) = (std::env::var_os("SGD_CLONE_FROM"), std::env::var_os("SGD_CLONE_TO")) else {
        println!("nothing was asked for");
        return;
    };
    let engine = common::native(Vec::new());
    let from = from.into_string().unwrap();
    let begun = Instant::now();
    // The files begin after the last word about anything else: what comes before the first file belongs to them.
    let before = Cell::new(begun.elapsed());
    let progress = |progress: Progress| {
        if progress.phase != "Updating files" {
            before.set(begun.elapsed());
        }
    };
    let result = engine.clone_repository_noticing(&from, &PathBuf::from(to), Some(&progress), &Cancel::new(), None);
    let all = begun.elapsed();
    let (_, notes) = result.unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    println!("CLONE all {:.4} files {:.4}", all.as_secs_f64(), (all - before.get()).as_secs_f64());
}

/// The pack `SGD_PACK` stored as a fetch stores it, in pieces of the size the network gives, into the new folder `SGD_PACK_TO`
/// (`SGD_PACK_ODB`: a repository with the bases of a thin pack). `git index-pack --stdin` does the same work.
/// `SGD_PACK_STOP`: the progress says stop after so many seconds; how long that takes, and the longest time without progress.
#[test]
#[ignore = "one pack for a measurement"]
fn one_pack() {
    use std::io::Write;
    let (Some(from), Some(to)) = (std::env::var_os("SGD_PACK"), std::env::var_os("SGD_PACK_TO")) else {
        println!("nothing was asked for");
        return;
    };
    let from = std::fs::read(from).unwrap();
    std::fs::create_dir_all(&to).unwrap();
    let repo = std::env::var_os("SGD_PACK_ODB").map(|repo| git2::Repository::open(repo).unwrap());
    let odb = repo.as_ref().map(|repo| repo.odb().unwrap());
    let verify = std::env::var_os("SGD_PACK_VERIFY").is_some();
    let stop = std::env::var("SGD_PACK_STOP").ok().map(|after| Duration::from_secs_f64(after.parse().unwrap()));
    // (when progress was said last, the longest time without it, when stop was said)
    let (last, longest, stopped) = (Cell::new(Duration::ZERO), Cell::new(Duration::ZERO), Cell::new(None));
    let begun = Instant::now();
    let mut indexer = git2::Indexer::new(odb.as_ref(), std::path::Path::new(&to), 0, verify).unwrap();
    if let Some(stop) = stop {
        let (last, longest, stopped) = (&last, &longest, &stopped);
        indexer.progress(move |_| {
            let now = begun.elapsed();
            longest.set(longest.get().max(now - last.replace(now)));
            if now >= stop && stopped.get().is_none() {
                stopped.set(Some(now));
            }
            now < stop
        });
    }
    let mut read = Duration::ZERO;
    let stored = (|| -> Result<String, Box<dyn std::error::Error>> {
        for piece in from.chunks(65515) {
            indexer.write_all(piece)?;
        }
        read = begun.elapsed();
        Ok(indexer.commit()?.to_string())
    })();
    let all = begun.elapsed();
    if stop.is_some() {
        let left = std::fs::read_dir(&to).unwrap().count();
        println!(
            "STOP {:?} ended {:.4} after it; longest without progress {:.4}, since the last {:.4}; {left} files; {:?}",
            stopped.get(),
            stopped.get().map_or(0.0, |at| (all - at).as_secs_f64()),
            longest.get().as_secs_f64(),
            (all - last.get()).as_secs_f64(),
            stored.map_err(|error| error.to_string())
        );
        return;
    }
    let name = stored.unwrap();
    println!(
        "PACK all {:.4} read {:.4} rest {:.4} {name}",
        all.as_secs_f64(),
        read.as_secs_f64(),
        (all - read).as_secs_f64()
    );
}
