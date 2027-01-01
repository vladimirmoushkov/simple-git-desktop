//! Files that are too large to be held (more than 256 MiB) and that Git does not convert. While one is compressed it is read
//! a second time, to see whether its content is there. Where a test hears the steps (`set_failpoint`), the look comes first
//! and the writing after it.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, Git, native_write::set_failpoint};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use support::*;

const LEN: u64 = 257 * 1024 * 1024;

/// The look whether a content is there: for exactly the bytes that were said, in whatever parts they come. One that grows while it
/// is read, or never ends, is not found, and is read to one byte more. No part asks for more than that byte, so a small content
/// costs no clearing of memory for a large one.
#[test]
fn a_content_is_found_by_exactly_its_bytes() {
    const MIB: usize = 1024 * 1024;
    let sb = Sandbox::new("content_found");
    let repo = git2::Repository::init(sb.path("work")).unwrap();
    let odb = repo.odb().unwrap();
    for size in [0, 1, 5, MIB - 1, MIB, MIB + 1, 2 * MIB + 5] {
        let content = vec![b'x'; size];
        let id = odb.write(git2::ObjectType::Blob, &content).unwrap();
        for (grown, part) in [0, 1, 2, 3 * MIB].into_iter().flat_map(|grown| [7000, 4 * MIB].map(|part| (grown, part)))
        {
            let mut left = size + grown;
            let (mut asked, mut largest) = (0, 0);
            let mut read = |buffer: &mut [u8]| {
                assert!(buffer.iter().all(|byte| *byte == 0));
                let count = buffer.len().min(left).min(part);
                (asked, largest) = (asked + count, largest.max(buffer.len()));
                buffer[..count].fill(b'x');
                left -= count;
                Ok(count)
            };
            let found = odb.freshen_content(git2::ObjectType::Blob, size as u64, &mut read).unwrap().unwrap();
            let what = format!("{size} bytes and {grown} more, {part} at a time");
            assert_eq!(found, (grown == 0).then_some(id), "{what}");
            assert_eq!(asked, size + grown.min(1), "{what}");
            assert!(largest <= size + 1, "{what}: {largest} asked at once");
        }
        let mut short = std::io::Read::take(std::io::repeat(b'x'), size as u64);
        let mut read = |buffer: &mut [u8]| std::io::Read::read(&mut short, buffer);
        let found = odb.freshen_content(git2::ObjectType::Blob, size as u64 + 1, &mut read).unwrap().unwrap();
        assert_eq!(found, None, "{size} bytes, one too few");
    }
    let mut read = |_: &mut [u8]| Err(std::io::Error::other("no more"));
    let failed = odb.freshen_content(git2::ObjectType::Blob, 5, &mut read).unwrap();
    assert_eq!(failed.unwrap_err().to_string(), "no more");
}

/// Writes `text` into the file, `at` bytes from its start; the rest of it is empty (and takes no room on the disk).
fn put(file: &Path, at: u64, text: &str) {
    let mut file = std::fs::File::options().write(true).create(true).truncate(false).open(file).unwrap();
    file.set_len(LEN).unwrap();
    file.seek(SeekFrom::Start(at)).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn work_with(sb: &Sandbox, name: &str, format: &str) -> PathBuf {
    let work = sb.path(name);
    std::fs::create_dir(&work).unwrap();
    git_ok(&work, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
    for (key, value) in [("user.name", "T"), ("user.email", "t@example.com"), ("gc.auto", "0")] {
        git_ok(&work, &["config", key, value]);
    }
    write(&work, "first", "first\n");
    git_ok(&work, &["add", "first"]);
    git_ok(&work, &["commit", "-q", "-m", "first"]);
    put(&work.join("large"), LEN / 2, "one\n");
    work
}

/// Stages all changes; `at_step` hears the steps of the large file. The steps, and what the engine answered.
fn stage(
    engine: &Git,
    work: &Path,
    cancel: &Cancel,
    mut at_step: impl FnMut(&str) + 'static,
) -> (Vec<String>, anyhow::Result<()>) {
    let at = location(work);
    let changes = engine.status(&at).unwrap().changes;
    assert_eq!(changes.len(), 1);
    let steps = Arc::new(Mutex::new(Vec::new()));
    let heard = steps.clone();
    set_failpoint(Some(Box::new(move |step| {
        if matches!(step, "stage:hash" | "stage:found" | "stage:write") {
            heard.lock().unwrap().push(step.to_string());
            at_step(step);
        }
        None
    })));
    let done = engine.stage_cancellable(&at, &changes, cancel);
    set_failpoint(None);
    let steps = steps.lock().unwrap().clone();
    (steps, done)
}

fn object(work: &Path, id: &str) -> PathBuf {
    work.join(".git/objects").join(&id[..2]).join(&id[2..])
}

/// The objects that are being written, or were left half written.
fn half_objects(work: &Path) -> Vec<PathBuf> {
    let objects = work.join(".git/objects");
    let below = std::fs::read_dir(&objects).unwrap().flatten().map(|entry| entry.path()).filter(|path| path.is_dir());
    let files =
        below.chain([objects.clone()]).flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten().flatten());
    files
        .map(|file| file.path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("tmp_obj"))
        .collect()
}

/// Nothing is left of the staging: no half object, no lock, and nobody who still reads the file (on Windows it could not be
/// renamed).
fn assert_no_half_object(work: &Path) {
    #[cfg(target_os = "linux")]
    {
        let open =
            std::fs::read_dir("/proc/self/fd").unwrap().flatten().filter_map(|fd| std::fs::read_link(fd.path()).ok());
        assert_eq!(open.filter(|path| *path == work.join("large")).count(), 0, "the file is still open");
    }
    let left = half_objects(work);
    assert!(left.is_empty(), "{left:?}");
    assert!(lock_files(work).is_empty());
}

#[test]
fn a_large_content_that_is_there_is_not_compressed_again() {
    let sb = Sandbox::new("large_again");
    for format in ["sha1", "sha256"] {
        let work = work_with(&sb, format, format);
        let id = git_ok(&work, &["hash-object", "large"]).trim().to_string();
        let staged = || git_ok(&work, &["rev-parse", ":large"]).trim().to_string();
        let engine = native();
        let (steps, done) = stage(&engine, &work, &Cancel::new(), |_| ());
        done.unwrap();
        assert_eq!((steps, staged()), (vec!["stage:hash".to_string(), "stage:write".into()], id.clone()), "{format}");
        git_ok(&work, &["fsck", "--full", "--strict"]);
        // (its file is a hundred days old)
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(100 * 24 * 3600);
        let file = object(&work, &id);
        let mut rights = std::fs::metadata(&file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        std::fs::set_permissions(&file, rights).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
        git_ok(&work, &["rm", "-q", "--cached", "large"]);
        let (steps, done) = stage(&engine, &work, &Cancel::new(), |_| ());
        done.unwrap();
        assert_eq!((steps, staged()), (vec!["stage:hash".to_string(), "stage:found".into()], id), "{format}: again");
        let age = std::fs::metadata(&file).unwrap().modified().unwrap().elapsed().unwrap_or_default();
        assert!(age.as_secs() < 24 * 3600, "{format}: it stayed old");
        assert_no_half_object(&work);
    }
}

/// What is there for a large content is empty, or zeros: the look for the content finds it by its name, and the index then asks what
/// is in it. (The rows of small contents, beside Git's answer: `native_staging_objects`.)
#[test]
fn a_damaged_object_that_is_there_for_a_large_content_stops_the_staging() {
    let sb = Sandbox::new("large_damaged");
    let work = work_with(&sb, "work", "sha1");
    let id = git_ok(&work, &["hash-object", "large"]).trim().to_string();
    let file = object(&work, &id);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let before = index_bytes(&work);
    for bytes in [vec![], vec![0; 5000]] {
        std::fs::write(&file, &bytes).unwrap();
        let (_, done) = stage(&native(), &work, &Cancel::new(), |_| ());
        let said = format!("{:#}", done.unwrap_err());
        evidence("a damaged object was there", format!("a large content, {} bytes: {said}", bytes.len()));
        assert!(said.contains("'large'") && said.contains(&id), "{said}");
        assert!(index_bytes(&work) == before, "the index changed");
        assert_no_half_object(&work);
    }
}

/// The id is that of what was written. A file that has another length by then is refused.
#[test]
fn a_large_file_that_changes_between_the_two_readings() {
    let sb = Sandbox::new("large_changes");
    let work = work_with(&sb, "same_length", "sha1");
    let first = git_ok(&work, &["hash-object", "large"]);
    let file = work.join("large");
    let (steps, done) = stage(&native(), &work, &Cancel::new(), move |step| {
        if step == "stage:write" {
            put(&file, LEN / 2, "two\n");
        }
    });
    done.unwrap();
    assert_eq!(steps.len(), 2);
    let second = git_ok(&work, &["hash-object", "large"]);
    assert_ne!(first, second, "fixture");
    assert_eq!(git_ok(&work, &["rev-parse", ":large"]), second);
    assert!(!object(&work, first.trim()).exists());
    git_ok(&work, &["fsck", "--full", "--strict"]);

    for changes_at in ["stage:hash", "stage:write"] {
        let work = work_with(&sb, &changes_at.replace(':', "_"), "sha1");
        let (before, file) = (index_bytes(&work), work.join("large"));
        let (steps, done) = stage(&native(), &work, &Cancel::new(), move |step| {
            if step == changes_at {
                let longer = std::fs::File::options().write(true).open(&file).unwrap();
                longer.set_len(LEN + 10).unwrap();
            }
        });
        assert_eq!(steps.len(), 2, "{changes_at}");
        let said = format!("{:#}", done.unwrap_err());
        assert!(said.contains("large") && said.contains("changed while it was read"), "{changes_at}: {said}");
        assert!(index_bytes(&work) == before, "{changes_at}: the index changed");
        assert_no_half_object(&work);
    }
}

#[test]
fn cancel_is_heard_while_a_large_file_is_read_and_while_it_is_written() {
    let sb = Sandbox::new("large_cancel");
    for heard_at in ["stage:hash", "stage:write"] {
        let work = work_with(&sb, &heard_at.replace(':', "_"), "sha1");
        let before = index_bytes(&work);
        let id = git_ok(&work, &["hash-object", "large"]);
        let cancel = Cancel::new();
        let person = cancel.clone();
        let (steps, done) = stage(&native(), &work, &cancel, move |step| {
            if step == heard_at {
                person.cancel();
            }
        });
        assert_eq!(steps.last().map(String::as_str), Some(heard_at));
        assert!(sgd_core::is_cancelled(&done.unwrap_err()), "{heard_at}");
        assert!(index_bytes(&work) == before, "{heard_at}: the index changed");
        assert!(!object(&work, id.trim()).exists(), "{heard_at}: it was written to the end");
        assert_no_half_object(&work);
    }
}

/// The same without a test that hears the steps: both at once.
#[test]
fn the_look_for_a_large_content_goes_on_beside_the_writing() {
    let sb = Sandbox::new("large_beside");
    let work = work_with(&sb, "work", "sha1");
    let (engine, at) = (native(), location(&work));
    let id = git_ok(&work, &["hash-object", "large"]);
    for times in ["new", "there", "there again"] {
        let changes = engine.status(&at).unwrap().changes;
        engine.stage(&at, &changes).unwrap();
        assert_eq!(git_ok(&work, &["rev-parse", ":large"]), id, "{times}");
        assert_no_half_object(&work);
        git_ok(&work, &["rm", "-q", "--cached", "large"]);
    }
    git_ok(&work, &["fsck", "--full", "--strict"]);

    // a person cancels while a new content is written
    put(&work.join("large"), LEN / 2, "two\n");
    let id = git_ok(&work, &["hash-object", "large"]);
    let (before, cancel) = (index_bytes(&work), Cancel::new());
    let changes = engine.status(&at).unwrap().changes;
    let done = std::thread::scope(|scope| {
        let staging = scope.spawn(|| engine.stage_cancellable(&at, &changes, &cancel));
        while !staging.is_finished() && half_objects(&work).is_empty() {
            std::thread::yield_now();
        }
        let was_writing = !half_objects(&work).is_empty();
        cancel.cancel();
        assert!(was_writing, "fixture: nobody saw it being written");
        staging.join().unwrap()
    });
    assert!(sgd_core::is_cancelled(&done.unwrap_err()));
    assert!(index_bytes(&work) == before, "the index changed");
    assert!(!object(&work, id.trim()).exists());
    assert_no_half_object(&work);
}

/// The file changes right after its content was found in the store: the index names what was found, and the file shows as
/// changed.
#[test]
fn a_large_file_that_changes_after_its_content_was_found() {
    let sb = Sandbox::new("large_found");
    let work = work_with(&sb, "work", "sha1");
    let first = git_ok(&work, &["hash-object", "-w", "large"]);
    let file = work.join("large");
    let (steps, done) = stage(&native(), &work, &Cancel::new(), move |step| {
        if step == "stage:found" {
            put(&file, LEN / 2, "two\n");
        }
    });
    done.unwrap();
    assert_eq!(steps, ["stage:hash", "stage:found"]);
    assert_eq!(git_ok(&work, &["rev-parse", ":large"]), first);
    git_ok(&work, &["fsck", "--full", "--strict"]);
    assert_eq!(git_ok(&work, &["status", "--porcelain"]), "AM large\n");
    assert_no_half_object(&work);
}

/// Another program writes into the file all the time, while it is read by two: whatever the index names is whole.
#[test]
fn a_large_file_that_is_never_still_is_staged_whole_or_not_at_all() {
    let sb = Sandbox::new("large_restless");
    let work = work_with(&sb, "work", "sha1");
    git_ok(&work, &["hash-object", "-w", "large"]);
    let (engine, at) = (native(), location(&work));
    let changes = engine.status(&at).unwrap().changes;
    let is_over = std::sync::atomic::AtomicBool::new(false);
    let mut names = Vec::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for turn in 0u64.. {
                if is_over.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                // (the first content, which is in the store, comes back every other time)
                put(&work.join("large"), LEN / 2, if turn % 2 == 0 { "two\n" } else { "one\n" });
                put(&work.join("large"), LEN - 9, if turn % 2 == 0 { "end\n" } else { "\0\0\0\0" });
                std::thread::sleep(std::time::Duration::from_millis(turn % 90));
            }
        });
        for _ in 0..8 {
            engine.stage(&at, &changes).unwrap();
            names.push(git_ok(&work, &["rev-parse", ":large"]));
            git_ok(&work, &["rm", "-q", "-f", "--cached", "large"]);
        }
        is_over.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    for name in &names {
        assert_eq!(git_ok(&work, &["cat-file", "-s", name.trim()]).trim(), LEN.to_string());
    }
    git_ok(&work, &["fsck", "--full", "--strict"]); // (it reads every object and compares its name)
    names.sort();
    names.dedup();
    evidence("a restless large file", format!("{} contents", names.len()));
    assert_no_half_object(&work);
}
