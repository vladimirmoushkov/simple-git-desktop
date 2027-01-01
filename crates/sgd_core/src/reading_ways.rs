//! A probe, not for joining: the commits of a history read in several ways, each by a handle of its own.
//!
//! The history is that of `tests/history_pages_speed.rs`, three times: in the pack that fast-import wrote (commits, trees and
//! files in turns), in a pack that `git repack` wrote (the commits next to each other), and loose. The ways take turns; the
//! first of a round changes from round to round. Only in this program: the disk is as warm for the last way as for the first.
//!
//! Result lines: `WAY <stored> commits=<n> <way>: median=…ms least=… most=…`.

use crate::native::walk_order;
use crate::object_id::{Format, IdSet};
use crate::pack_commits::{Header, Packs, header};
use git2::{Oid, Repository};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::sync_channel;
use std::time::Instant;

/// All of the history, and what the ways read of it.
const HISTORY: usize = 10_000;
const READ: [usize; 2] = [8_000, 40];
const FILES: usize = 100;

fn git(folder: &Path, args: &[&str], input: Option<&[u8]>) {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .envs([("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_CONFIG_GLOBAL", "/dev/null")])
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        child.stdin.take().unwrap().write_all(input).unwrap();
    }
    assert!(child.wait().unwrap().success(), "git {args:?}");
}

/// The commits of `tests/history_pages_speed.rs`: one file each, and a message of three lines.
fn stream() -> Vec<u8> {
    let path = |file: usize| format!("dir{:03}/sub{}/file{file:05}.txt", file / 100, file % 3);
    let text = |file: usize, version: usize| {
        let line =
            |line| format!("file {file} version {version} line {line}: the quick brown fox jumps over the dog\n");
        (0..8).map(line).collect::<String>()
    };
    let inline = |file: usize, version: usize| {
        let text = text(file, version);
        format!("M 100644 inline {}\ndata {}\n{text}\n", path(file), text.len())
    };
    let mut all = String::new();
    for n in 0..HISTORY {
        let word = if n.is_multiple_of(100) { " needle" } else { "" };
        let message = format!("Change number {n}{word}\n\nIt changes file {} of this repository.\n", n % FILES);
        let files: String =
            if n == 0 { (0..FILES).map(|file| inline(file, 0)).collect() } else { inline(n % FILES, n) };
        all.push_str(&format!(
            "commit refs/heads/main\ncommitter Fixture Committer <committer@example.com> {} +0000\ndata {}\n{message}\n{files}\n",
            1_700_000_000 + n,
            message.len(),
        ));
    }
    all.into_bytes()
}

fn repository(folder: &Path, stored: &str) -> PathBuf {
    let place = folder.join(stored);
    std::fs::create_dir_all(&place).unwrap();
    git(&place, &["init", "--quiet", "--bare", "--initial-branch=main"], None);
    // (fewer objects than this are written loose)
    let limit = format!("fastimport.unpackLimit={}", if stored == "loose" { 1_000_000 } else { 1 });
    git(&place, &["-c", &limit, "fast-import", "--quiet"], Some(&stream()));
    if stored == "packed-again" {
        git(&place, &["repack", "-a", "-d", "-q"], None);
    }
    let packs = std::fs::read_dir(place.join("objects/pack")).map_or(0, |entries| {
        entries.flatten().filter(|entry| entry.path().extension().is_some_and(|ending| ending == "pack")).count()
    });
    assert_eq!(packs, usize::from(stored != "loose"), "{stored}");
    place
}

/// The walk of `native::walk_order` over whatever `read` gives: None ends it. `keep` sees what came with each commit.
fn walk<T>(
    first: Oid,
    wanted: usize,
    mut read: impl FnMut(Oid) -> Option<(Header, T)>,
    keep: impl Fn(&T) -> bool,
) -> Vec<Oid> {
    let mut queue: BinaryHeap<(u64, Reverse<u64>, Oid)> = BinaryHeap::new();
    let mut waiting: HashMap<Oid, (Header, T)> = HashMap::new();
    let (mut seen, mut found, mut sequence) = (IdSet::new(), Vec::new(), 0);
    let mut next = vec![first];
    seen.insert(first);
    loop {
        for id in next.drain(..) {
            let Some(commit) = read(id) else { return found };
            queue.push((commit.0.date, Reverse(sequence), id));
            sequence += 1;
            waiting.insert(id, commit);
        }
        let Some((_, _, id)) = queue.pop() else { return found };
        let (header, text) = waiting.remove(&id).unwrap();
        if keep(&text) {
            found.push(id);
            if found.len() >= wanted {
                return found;
            }
        }
        next.extend(header.parents.into_iter().filter(|parent| seen.insert(*parent)));
    }
}

/// A search for a word that no commit has, as `Git::history_search_page` does it for each message (without the typing mistake).
fn has_no_such_word(text: &[u8]) -> bool {
    let begins = text.windows(2).position(|two| two == b"\n\n").map_or(text.len(), |at| at + 2);
    !String::from_utf8_lossy(&text[begins..]).to_lowercase().contains("nowhere")
}

/// The calling thread walks; another one reads the commits it will ask for, in the same order, by a handle of its own.
fn walk_with_a_helper(
    repo: &Repository,
    first: Oid,
    wanted: usize,
    format: Format,
    keep: fn(&[u8]) -> bool,
) -> Vec<Oid> {
    let place = repo.path().to_path_buf();
    let (send, arriving) = sync_channel::<(Oid, Vec<u8>)>(512);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let repo = Repository::open(place).unwrap();
            let odb = repo.odb().unwrap();
            let read = |id| {
                let text = odb.read(id).ok()?.data().to_vec();
                let header = header(&text, format)?;
                // (an error: the caller has what it wanted)
                send.send((id, text)).ok()?;
                Some((header, ()))
            };
            walk(first, usize::MAX, read, |_| true);
        });
        let mut early: HashMap<Oid, Vec<u8>> = HashMap::new();
        let arriving = arriving;
        let read = |id| {
            let text = match early.remove(&id) {
                Some(text) => text,
                None => loop {
                    let (other, text) = arriving.recv().ok()?;
                    if other == id {
                        break text;
                    }
                    early.insert(other, text);
                },
            };
            Some((header(&text, format)?, text))
        };
        walk(first, wanted, read, |text| keep(text))
        // (`arriving` ends here: the helper's next send fails)
    })
}

fn by_the_pack_reader(repo: &Repository, ids: &[Oid], format: Format, threads: usize, checks: bool) -> String {
    let mut packs = Packs::open(&repo.path().join("objects"), format).unwrap();
    packs.threads = threads;
    packs.checks = checks;
    let odb = repo.odb().unwrap();
    let (mut known, mut alone, mut batches, mut bytes) = (HashSet::new(), 0, 0, 0);
    for id in ids {
        let position = packs.find(id).unwrap();
        if known.contains(&position) {
            continue;
        }
        for batch in packs.around(position) {
            batches += 1;
            bytes += batch.texts.len();
            assert!(batch.damaged.is_empty());
            known.extend(batch.commits.iter().map(|found| found.position));
        }
        // (stored as a difference)
        if !known.contains(&position) {
            alone += 1;
            std::hint::black_box(odb.read(*id).unwrap().len());
        }
    }
    format!("{} read in {batches} batches, {alone} alone, {bytes} bytes of text", known.len())
}

#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn the_ways_to_read_a_history() {
    let rounds: usize = std::env::var("SGD_SPEED_REPS").ok().and_then(|text| text.parse().ok()).unwrap_or(9);
    let folder = std::env::temp_dir().join(format!("sgd-reading-ways-{}", std::process::id()));
    println!("WAY threads of this machine: {:?}", std::thread::available_parallelism());
    for stored in ["packed-as-written", "packed-again", "loose"] {
        let begun = Instant::now();
        let place = repository(&folder, stored);
        println!("built {stored} in {:.0} s", begun.elapsed().as_secs_f64());
        for wanted in READ {
            let (tip, ids, format) = {
                let repo = Repository::open(&place).unwrap();
                let tip = repo.head().unwrap().target().unwrap();
                (tip, walk_order(&repo, tip, None, 0, wanted, None).unwrap(), Format::of(&repo).unwrap())
            };
            assert_eq!(ids.len(), wanted);
            type Way<'w> = (&'static str, Box<dyn Fn(&Repository) -> String + 'w>);
            let same = |found: Vec<Oid>| {
                assert!(found == ids);
                String::new()
            };
            let (all, search) = (|_: &[u8]| true, has_no_such_word as fn(&[u8]) -> bool);
            let plain = |repo: &Repository, keep: fn(&[u8]) -> bool| {
                let odb = repo.odb().unwrap();
                let read = |id| {
                    let text = odb.read(id).ok()?;
                    Some((header(text.data(), format)?, text))
                };
                walk(tip, wanted, read, |text| keep(text.data()))
            };
            let mut ways: Vec<Way<'_>> = vec![
                (
                    "find_commit",
                    Box::new(|repo| {
                        for id in &ids {
                            std::hint::black_box(repo.find_commit(*id).unwrap().committer().when());
                        }
                        String::new()
                    }),
                ),
                (
                    "plain object read",
                    Box::new(|repo| {
                        let odb = repo.odb().unwrap();
                        let bytes: usize = ids.iter().map(|id| odb.read(*id).unwrap().len()).sum();
                        format!("{bytes} bytes")
                    }),
                ),
                ("walk of today", Box::new(|repo| same(walk_order(repo, tip, None, 0, wanted, None).unwrap()))),
                (
                    "walk of today, search",
                    Box::new(|repo| {
                        let keep = |message: &str| !message.to_lowercase().contains("nowhere");
                        same(walk_order(repo, tip, None, 0, wanted, Some(&keep)).unwrap())
                    }),
                ),
                ("walk with plain reads", Box::new(|repo| same(plain(repo, all)))),
                ("walk with plain reads, search", Box::new(|repo| same(plain(repo, search)))),
                ("walk with a helper", Box::new(|repo| same(walk_with_a_helper(repo, tip, wanted, format, all)))),
                (
                    "walk with a helper, search",
                    Box::new(|repo| same(walk_with_a_helper(repo, tip, wanted, format, search))),
                ),
            ];
            if stored != "loose" {
                for (name, threads, checks) in [
                    ("pack reader, 1 thread", 1, false),
                    ("pack reader, 2 threads", 2, false),
                    ("pack reader, 4 threads", 4, false),
                    ("pack reader with hash and texts, 1 thread", 1, true),
                    ("pack reader with hash and texts, 2 threads", 2, true),
                    ("pack reader with hash and texts, 4 threads", 4, true),
                ] {
                    let ids = &ids;
                    ways.push((name, Box::new(move |repo| by_the_pack_reader(repo, ids, format, threads, checks))));
                }
            }
            let mut times = vec![Vec::new(); ways.len()];
            let mut told = vec![String::new(); ways.len()];
            for round in 0..=rounds {
                for turn in 0..ways.len() {
                    let way = (round * 5 + turn) % ways.len();
                    let repo = Repository::open(&place).unwrap();
                    let begun = Instant::now();
                    told[way] = ways[way].1(&repo);
                    let took = begun.elapsed().as_secs_f64() * 1e3;
                    // (the first round warms)
                    if round > 0 {
                        times[way].push(took);
                    }
                }
            }
            for (((name, _), mut times), told) in ways.iter().zip(times).zip(told) {
                times.sort_by(f64::total_cmp);
                let (least, median, most) = (times[0], times[times.len() / 2], times[times.len() - 1]);
                let told = if told.is_empty() { told } else { format!(" ({told})") };
                println!(
                    "WAY {stored} commits={wanted} {name}: median={median:.2}ms least={least:.2} most={most:.2}{told}"
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&folder);
}

/// `files` files, then `commits` commits that each change another one.
fn changes(files: usize, commits: usize) -> Vec<u8> {
    let inline = |file: usize, version: usize| {
        let line =
            |line| format!("file {file} version {version} line {line}: the quick brown fox jumps over the dog\n");
        let text: String = (0..8).map(line).collect();
        format!("M 100644 inline dir{:03}/sub{}/file{file:05}.txt\ndata {}\n{text}\n", file / 100, file % 3, text.len())
    };
    let mut all = String::new();
    for n in 0..=commits {
        let what: String =
            if n == 0 { (0..files).map(|file| inline(file, 0)).collect() } else { inline((n * 7) % files, n) };
        all.push_str(&format!(
            "commit refs/heads/main\ncommitter Fixture Committer <committer@example.com> {} +0000\ndata 1\nc\n{what}\n",
            1_700_000_000 + n
        ));
    }
    all.into_bytes()
}

/// `work` for every commit, by `threads` threads: each has a handle of its own and a part of the history that hangs together.
fn by_threads(
    repo: &Repository,
    ids: &[Oid],
    threads: usize,
    work: &(dyn Fn(&Repository, Oid) -> usize + Sync),
) -> usize {
    let place = repo.path();
    let mut parts = ids.chunks(ids.len().div_ceil(threads));
    let own = parts.next().unwrap();
    std::thread::scope(|scope| {
        let helpers: Vec<_> = parts
            .map(|part| {
                scope.spawn(move || {
                    let repo = Repository::open(place).unwrap();
                    part.iter().map(|id| work(&repo, *id)).sum::<usize>()
                })
            })
            .collect();
        own.iter().map(|id| work(repo, *id)).sum::<usize>()
            + helpers.into_iter().map(|helper| helper.join().unwrap()).sum::<usize>()
    })
}

/// Prints the median of what `work` takes, each time with a handle of its own that has read nothing.
fn told(what: &str, place: &Path, rounds: usize, work: &dyn Fn(&Repository)) {
    let mut times = Vec::new();
    for round in 0..=rounds {
        let repo = Repository::open(place).unwrap();
        let begun = Instant::now();
        work(&repo);
        if round > 0 {
            times.push(begun.elapsed().as_secs_f64() * 1e3);
        }
    }
    times.sort_by(f64::total_cmp);
    let (median, least, most) = (times[times.len() / 2], times[0], times[times.len() - 1]);
    println!("WAY {what}: median={median:.2}ms least={least:.2} most={most:.2}");
}

/// How often a folder is asked for when each commit is compared with its parent, and what one reading of it costs: unpacking,
/// the check of its name, the comparison.
fn parts_of_a_reading(place: &Path, files: usize, ids: &[Oid], rounds: usize) {
    let (mut asked, mut once, mut seen, mut texts) = (Vec::new(), Vec::new(), HashSet::new(), Vec::new());
    let repo = Repository::open(place).unwrap();
    let odb = repo.odb().unwrap();
    for (at, id) in ids.iter().enumerate() {
        let commit = repo.find_commit(*id).unwrap();
        let name = crate::native_picks::names_of(&repo, &commit, &|| false).ok().unwrap().unwrap();
        let path = String::from_utf8(name[..name.len() - 1].to_vec()).unwrap();
        let (new, old) = (commit.tree().unwrap(), commit.parent(0).unwrap().tree().unwrap());
        let folders = |tree: &git2::Tree<'_>| {
            let below = |folder: &Path| tree.get_path(folder).unwrap().id();
            let sub = Path::new(&path).parent().unwrap();
            [tree.id(), below(sub.parent().unwrap()), below(sub)]
        };
        for (old, new) in folders(&old).into_iter().zip(folders(&new)) {
            asked.extend([old, new]);
        }
        assert_eq!(asked.len(), 6 * (at + 1));
    }
    for id in &asked {
        if seen.insert(*id) {
            once.push(*id);
            texts.push(odb.read(*id).unwrap().data().to_vec());
        }
    }
    let great = texts.iter().filter(|text| text.len() > 4096).count();
    println!(
        "WAY files={files} folders: {:.2} asked for by a commit, {:.2} different ones, {great} of {} above 4096 bytes, {} bytes each",
        asked.len() as f64 / ids.len() as f64,
        once.len() as f64 / ids.len() as f64,
        once.len(),
        texts.iter().map(Vec::len).sum::<usize>() / texts.len()
    );
    let format = Format::of(&repo).unwrap();
    let told = |what: &str, work: &dyn Fn(&Repository)| told(&format!("files={files} {what}"), place, rounds, work);
    told("folders as asked for today", &|repo| {
        let odb = repo.odb().unwrap();
        asked.iter().for_each(|id| drop(std::hint::black_box(odb.read(*id).unwrap())));
    });
    told("each folder once", &|repo| {
        let odb = repo.odb().unwrap();
        once.iter().for_each(|id| drop(std::hint::black_box(odb.read(*id).unwrap())));
    });
    told("each folder once, without the check of its name", &|repo| {
        let odb = repo.odb().unwrap();
        once.iter().for_each(|id| drop(std::hint::black_box(odb.read_unchecked(*id).unwrap())));
    });
    told("only the check of their names", &|_| {
        for text in &texts {
            std::hint::black_box(format.hash(git2::ObjectType::Tree, text).unwrap());
        }
    });
    // (a handle that has read them: what is left is the comparison, and looking up what it keeps)
    let named = |repo: &Repository| {
        for id in ids {
            let commit = repo.find_commit(*id).unwrap();
            std::hint::black_box(crate::native_picks::names_of(repo, &commit, &|| false).ok().unwrap());
        }
    };
    let repo = Repository::open(place).unwrap();
    named(&repo);
    told("what 500 commits changed, folders in memory", &|_| named(&repo));
}

/// The two steps of `native_picks::missing_commits` that look at every commit by itself: what 500 commits changed, and the
/// patch IDs of 40 of them. By one thread, as today, and by more; the time of a thread's own handle is in it.
#[test]
#[ignore = "a measurement, not a check: run it with --ignored"]
fn the_ways_to_read_what_commits_changed() {
    use crate::native_picks::{names_of, patch_of};
    const COMMITS: usize = 500;
    let rounds: usize = std::env::var("SGD_SPEED_REPS").ok().and_then(|text| text.parse().ok()).unwrap_or(9);
    let folder = std::env::temp_dir().join(format!("sgd-changed-ways-{}", std::process::id()));
    // (with 20,000 files the topmost folder has more than 4096 bytes: libgit2 keeps no such tree)
    for files in [1_000, 10_000, 20_000] {
        let place = folder.join(files.to_string());
        std::fs::create_dir_all(&place).unwrap();
        git(&place, &["init", "--quiet", "--bare", "--initial-branch=main"], None);
        git(&place, &["-c", "fastimport.unpackLimit=1", "fast-import", "--quiet"], Some(&changes(files, COMMITS)));
        let ids = {
            let repo = Repository::open(&place).unwrap();
            walk_order(&repo, repo.head().unwrap().target().unwrap(), None, 0, COMMITS, None).unwrap()
        };
        parts_of_a_reading(&place, files, &ids, rounds);
        let named = |repo: &Repository, id: Oid| {
            names_of(repo, &repo.find_commit(id).unwrap(), &|| false).ok().unwrap().unwrap().len()
        };
        let patched = |repo: &Repository, id: Oid| {
            let commit = repo.find_commit(id).unwrap();
            let names = names_of(repo, &commit, &|| false).ok().unwrap().unwrap();
            patch_of(repo, &commit, &names).ok().unwrap().as_bytes().len()
        };
        let mut times = [const { Vec::new() }; 6];
        for round in 0..=rounds {
            for turn in 0..times.len() {
                let way = (round * 5 + turn) % times.len();
                let threads = [1, 2, 4][way % 3];
                let repo = Repository::open(&place).unwrap();
                // (the walk before these steps has read the commits)
                ids.iter().for_each(|id| drop(repo.find_commit(*id).unwrap()));
                let begun = Instant::now();
                let found = match way < 3 {
                    true => by_threads(&repo, &ids, threads, &named),
                    false => by_threads(&repo, &ids[..40], threads, &patched),
                };
                let took = begun.elapsed().as_secs_f64() * 1e3;
                assert!(found > 0);
                if round > 0 {
                    times[way].push(took);
                }
            }
        }
        for (way, mut times) in times.into_iter().enumerate() {
            times.sort_by(f64::total_cmp);
            let what = if way < 3 { "what 500 commits changed" } else { "the patch IDs of 40 commits" };
            println!(
                "WAY files={files} {what}, threads={}: median={:.2}ms least={:.2} most={:.2}",
                [1, 2, 4][way % 3],
                times[times.len() / 2],
                times[0],
                times[times.len() - 1]
            );
        }
    }
    let _ = std::fs::remove_dir_all(&folder);
}
