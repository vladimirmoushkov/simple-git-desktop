//! A probe, not for joining: many files are staged with one pack in place of an object for each. How long is it until the staging is
//! over, with the flushes and the index? It is made of the parts that are there (`Odb::packwriter`), and of a plain writer of packs.
//!
//! Reads lines from standard input as `one_write` does, and answers in the same form:
//! - `stage-packed <folder>`: the pack, and then the engine's own staging, which finds every content there. It reads and hashes each
//!   file a second time, so this is more than a real one would take.
//! - `stage-packed-once <folder>`: each file is read once; the entries go in with what the file was before it was read. There is
//!   none of the engine's lock, checks of names and conversions, so this is less than a real one would take.
//!
//! SHA-1 only, no conversions, no two files with one content.

use anyhow::{Context, ensure};
use flate2::{Compression, write::ZlibEncoder};
use git2::{IndexEntry, IndexTime, ObjectType, OdbLookupFlags, Oid};
use sgd_core::{Change, Git};
use sha1::{Digest, Sha1};
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, UNIX_EPOCH};

unsafe extern "C" {
    fn git_libgit2_opts(option: std::ffi::c_int, ...) -> std::ffi::c_int;
    /// libgit2's count of its flushes (`util/posix.h`).
    #[allow(non_upper_case_globals)]
    static mut p_fsync__cnt: usize;
}

/// `GIT_OPT_ENABLE_FSYNC_GITDIR`: the pack, its index and (not on Windows) their folder are flushed, as Git does it by itself.
const FLUSH: std::ffi::c_int = 19;

struct Content {
    number: usize,
    id: Oid,
    /// The object as it is in a pack: kind and size, then the compressed content.
    packed: Vec<u8>,
    stat: std::fs::Metadata,
}

fn read(folder: &Path, changes: &[Change], number: usize) -> anyhow::Result<Content> {
    let path = folder.join(&changes[number].path);
    let stat = std::fs::symlink_metadata(&path)?;
    let content = std::fs::read(&path)?;
    let id = Oid::hash_object(ObjectType::Blob, &content)?;
    let mut size = content.len();
    // (three bits for the kind, 3 is a blob, and four for the size; then seven for each byte)
    let mut packed = vec![(3 << 4) | (size & 15) as u8];
    size >>= 4;
    while size > 0 {
        *packed.last_mut().unwrap() |= 128;
        packed.push((size & 127) as u8);
        size >>= 7;
    }
    let mut encoder = ZlibEncoder::new(packed, Compression::fast());
    encoder.write_all(&content)?;
    Ok(Content { number, id, packed: encoder.finish()?, stat })
}

/// Writes the pack; what was read, without the packed content.
fn pack(repo: &git2::Repository, folder: &Path, changes: &[Change]) -> anyhow::Result<Vec<Content>> {
    let odb = repo.odb()?;
    let mut writer = odb.packwriter()?;
    let mut sum = Sha1::new();
    let mut waiting = Vec::from(*b"PACK\0\0\0\x02");
    waiting.extend(u32::try_from(changes.len())?.to_be_bytes());
    let mut done = Vec::with_capacity(changes.len());
    let next = AtomicUsize::new(0);
    let (give, take) = std::sync::mpsc::sync_channel::<anyhow::Result<Content>>(256);
    std::thread::scope(|scope| -> anyhow::Result<()> {
        let threads = std::thread::available_parallelism().map_or(2, |count| count.get()).clamp(2, 4);
        for _ in 0..threads {
            let (give, next) = (give.clone(), &next);
            scope.spawn(move || {
                loop {
                    let number = next.fetch_add(1, Ordering::Relaxed);
                    if number >= changes.len() || give.send(read(folder, changes, number)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(give);
        let take = take; // (gone when this ends, so that nobody waits for it)
        for content in &take {
            let mut content = content?;
            // (what every way has to ask; only new contents are measured)
            ensure!(!odb.exists_ext(content.id, OdbLookupFlags::NO_REFRESH), "it is there already");
            waiting.append(&mut content.packed);
            done.push(content);
            if waiting.len() >= 1 << 16 {
                sum.update(&waiting);
                writer.write_all(&waiting)?;
                waiting.clear();
            }
        }
        Ok(())
    })?;
    sum.update(&waiting);
    waiting.extend(sum.finalize());
    writer.write_all(&waiting)?;
    writer.commit().context("the pack")?;
    Ok(done)
}

fn time(time: std::io::Result<std::time::SystemTime>) -> IndexTime {
    let since = time.ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
    IndexTime::new(since.as_secs() as i32, since.subsec_nanos())
}

fn enter(repo: &git2::Repository, changes: &[Change], contents: &[Content]) -> anyhow::Result<()> {
    let mut index = repo.index()?;
    for content in contents {
        let stat = &content.stat;
        index.add(&IndexEntry {
            ctime: time(stat.created()),
            mtime: time(stat.modified()),
            dev: 0,
            ino: 0,
            mode: 0o100_644,
            uid: 0,
            gid: 0,
            file_size: stat.len() as u32,
            id: content.id,
            flags: 0,
            flags_extended: 0,
            path: changes[content.number].path.clone().into_bytes(),
        })?;
    }
    Ok(index.write()?)
}

fn run(git: &Git, operation: &str, folder: &Path) -> anyhow::Result<String> {
    let begun = Instant::now();
    let at = git.open(folder)?;
    let changes: Vec<Change> = git.status(&at)?.changes.into_iter().filter(Change::can_stage).collect();
    let status = begun.elapsed();
    // SAFETY: one thread so far; the option takes one int.
    ensure!(unsafe { git_libgit2_opts(FLUSH, 1 as std::ffi::c_int) } == 0, "no flushes");
    let repo = git2::Repository::open(folder)?;
    let contents = pack(&repo, folder, &changes)?;
    // SAFETY: a counter; the threads above are over.
    let flushes = unsafe { std::ptr::read_volatile(&raw const p_fsync__cnt) };
    ensure!(flushes >= 2, "the pack and its index were not flushed ({flushes})");
    let packed = begun.elapsed();
    match operation {
        "stage-packed" => git.stage(&at, &changes)?,
        "stage-packed-once" => enter(&repo, &changes, &contents)?,
        other => anyhow::bail!("no operation {other}"),
    }
    let ms = |time: std::time::Duration| time.as_millis();
    Ok(format!(
        "status={} pack={} entering={} flushes={flushes}",
        ms(status),
        ms(packed - status),
        ms(begun.elapsed() - packed)
    ))
}

fn main() {
    let variables: Vec<(String, String)> =
        std::env::vars().filter(|(name, _)| name.starts_with("GIT_") || name == "HOME" || name == "PATH").collect();
    let git = Git::native(variables);
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("a line");
        let (operation, folder) = line.split_once(' ').expect("an operation and a folder");
        let begun = Instant::now();
        let done = run(&git, operation, Path::new(folder));
        let taken = begun.elapsed().as_micros();
        match done {
            Ok(text) => println!("{taken} DONE {text}"),
            Err(error) => println!("{taken} STOP {}", format!("{error:#}").replace('\n', "\\n")),
        }
    }
}
