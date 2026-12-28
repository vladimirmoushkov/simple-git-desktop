//! What a person reads when the disk is full. The files of the repository that libgit2 or the app writes go to a file beside
//! them first, so the old one stays whole, and nothing is left behind. The full disk is a limit on the length of files here
//! (its reason is "File too large" and not "No space left on device"), in a process of its own.
#![cfg(unix)]

mod common;

use common::Sandbox;
use git2::{ObjectType, Repository};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Runs `act` where no file can be longer than `limit` bytes.
fn with_a_limit<T>(limit: u64, act: impl FnOnce() -> T) -> T {
    let mut before = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: only this process has the limit, which runs one test; a write that goes past it fails instead of ending it
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut before), 0);
        let limited = libc::rlimit { rlim_cur: limit as libc::rlim_t, rlim_max: before.rlim_max };
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limited), 0);
    }
    let result = act();
    // SAFETY: as above
    unsafe { assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &before), 0) };
    result
}

/// Every file below the folder, with its content.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else {
                found.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
    }
    found
}

/// So many bytes that cannot be made smaller.
fn folders(folder: &Path) -> BTreeSet<PathBuf> {
    let (mut found, mut left) = (BTreeSet::new(), vec![folder.to_path_buf()]);
    while let Some(folder) = left.pop() {
        let inside = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap());
        left.extend(inside.filter(|entry| entry.file_type().unwrap().is_dir()).map(|entry| entry.path()));
        found.insert(folder);
    }
    found
}

fn noise(length: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as u8
    })
    .take(length)
    .collect()
}

type Action = (&'static str, &'static [u64], fn(&Path, u64) -> Result<(), String>);

fn library(folder: &Path, limit: u64, act: impl FnOnce(&Repository) -> Result<(), git2::Error>) -> Result<(), String> {
    let repo = Repository::open(folder).unwrap();
    with_a_limit(limit, || act(&repo)).map_err(|error| error.message().to_string())
}

fn app(
    folder: &Path,
    limit: u64,
    act: impl FnOnce(&sgd_core::Git, &sgd_core::RepositoryLocation) -> anyhow::Result<()>,
) -> Result<(), String> {
    let engine = common::native(Vec::new());
    let place = engine.open(folder).unwrap();
    with_a_limit(limit, || act(&engine, &place)).map_err(|error| format!("{error:#}"))
}

/// What is done, how long files may be (none at all, or shorter than what is written), and how. Each has a file to write that
/// is longer than libgit2's buffer, for the second limit.
const ACTIONS: &[Action] = &[
    ("the index", &[0, 20_000], |folder, limit| {
        library(folder, limit, |repo| {
            let mut index = repo.index()?;
            index.remove_path(Path::new("folder/file 7"))?;
            index.write()
        })
    }),
    ("a setting", &[0, 20_000], |folder, limit| {
        library(folder, limit, |repo| repo.config()?.set_str("user.name", "Other"))
    }),
    ("a branch", &[0], |folder, limit| {
        library(folder, limit, |repo| {
            repo.reference("refs/heads/new", repo.head()?.target().unwrap(), true, "").map(|_| ())
        })
    }),
    ("a branch moved", &[0], |folder, limit| {
        library(folder, limit, |repo| {
            let parent = repo.head()?.peel_to_commit()?.parent_id(0)?;
            repo.reference("refs/heads/main", parent, true, "moved").map(|_| ())
        })
    }),
    ("HEAD", &[0], |folder, limit| library(folder, limit, |repo| repo.set_head("refs/heads/side"))),
    ("a packed branch deleted", &[0, 20_000], |folder, limit| {
        library(folder, limit, |repo| repo.find_reference("refs/heads/many/5")?.delete())
    }),
    ("the branches packed", &[0, 20_000], |folder, limit| library(folder, limit, |repo| repo.refdb()?.compress())),
    ("an object", &[0, 20_000], |folder, limit| {
        library(folder, limit, |repo| repo.odb()?.write(ObjectType::Blob, &noise(100_000)).map(|_| ()))
    }),
    ("an object from a stream", &[0, 20_000], |folder, limit| {
        library(folder, limit, |repo| {
            use std::io::Write;
            let mut writer = repo.blob_writer(None)?;
            let text = |error: std::io::Error| git2::Error::from_str(&error.to_string());
            writer.write_all(&noise(100_000)).and_then(|()| writer.flush()).map_err(text)?;
            writer.commit().map(|_| ())
        })
    }),
    ("app: stage", &[0, 20_000], |folder, limit| {
        app(folder, limit, |engine, place| {
            let mut changes = engine.status(place)?.changes;
            changes.retain(|change| change.path == "new");
            engine.stage(place, &changes)
        })
    }),
    // (one that is not held in memory; it is made here, where files may still be long, and is gone when it is over)
    ("app: stage a large file", &[0, 20_000], |folder, limit| {
        let file = folder.join("large");
        std::fs::File::create(&file).unwrap().set_len(257 * 1024 * 1024).unwrap();
        let said = app(folder, limit, |engine, place| {
            let mut changes = engine.status(place)?.changes;
            changes.retain(|change| change.path == "large");
            engine.stage(place, &changes)
        });
        std::fs::remove_file(file).unwrap();
        said
    }),
    ("app: stage, the index", &[20_000], |folder, limit| {
        app(folder, limit, |engine, place| {
            let mut changes = engine.status(place)?.changes;
            changes.retain(|change| change.path == "small");
            engine.stage(place, &changes)
        })
    }),
    ("app: a packed branch deleted", &[0, 20_000], |folder, limit| {
        app(folder, limit, |engine, place| engine.delete_branch(place, "many/5"))
    }),
    // (45 and 100: the branch has the room, and the line of its log has not)
    ("app: a new branch", &[0, 45, 100], |folder, limit| {
        app(folder, limit, |engine, place| engine.create_branch(place, "new"))
    }),
    ("app: a new branch in new folders", &[0, 45, 100], |folder, limit| {
        app(folder, limit, |engine, place| engine.create_branch(place, "a/b/new"))
    }),
    ("app: a new branch in a folder", &[0, 45, 100], |folder, limit| {
        app(folder, limit, |engine, place| engine.create_branch(place, "kept/b/new"))
    }),
    ("app: a new branch whose log is there", &[0, 45, 100], |folder, limit| {
        app(folder, limit, |engine, place| engine.create_branch(place, "logged"))
    }),
    ("app: commit", &[0, 20_000], |folder, limit| {
        app(folder, limit, |engine, place| engine.commit(place, "x", None, None, &sgd_core::Cancel::new()).map(|_| ()))
    }),
    ("app: unstage", &[0, 20_000], |folder, limit| {
        app(folder, limit, |engine, place| {
            let mut changes = engine.status(place)?.changes;
            changes.retain(|change| change.path == "staged");
            engine.unstage(place, &changes)
        })
    }),
    // (the file of the other branch would have room: it is the index that stops the switch, before the file is written)
    ("app: switch, the index", &[20_000], |folder, limit| {
        app(folder, limit, |engine, place| {
            sgd_core::native_write::switch_branch(engine, place, "other", &sgd_core::Cancel::new())
        })
    }),
];

/// How `large`, whose content is stored already, is staged where its object would have no room and the index has: by Git, and
/// by the app.
const STORED: &[Action] = &[
    ("Git", &[1_000_000], |folder, limit| {
        let mut git = common::command();
        git.current_dir(folder).args(["add", "large"]);
        let output = with_a_limit(limit, || git.output().unwrap());
        if output.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&output.stderr).into_owned()) }
    }),
    ("the app", &[1_000_000], |folder, limit| {
        app(folder, limit, |engine, place| {
            let mut changes = engine.status(place)?.changes;
            changes.retain(|change| change.path == "large");
            engine.stage(place, &changes)
        })
    }),
];

/// A new branch whose log is there already, where that has room for a part of the line or for nothing: by Git, by the app,
/// and what this system does with a line that is appended to a file.
const LOGGED: &[Action] = &[
    ("Git", &[], |folder, limit| {
        let mut git = common::command();
        git.current_dir(folder).args(["branch", "logged"]);
        let output = with_a_limit(limit, || git.output().unwrap());
        if output.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&output.stderr).into_owned()) }
    }),
    ("the app", &[], |folder, limit| app(folder, limit, |engine, place| engine.create_branch(place, "logged"))),
    ("the system", &[], |folder, limit| {
        use std::io::Write;
        let mut file = std::fs::File::options().append(true).open(folder.join(LOG)).unwrap();
        let before = file.metadata().unwrap().len();
        let mut said = with_a_limit(limit, || {
            let steps = [1, 2].map(|_| format!("write {:?}", file.write(&[b'x'; 150])));
            let length = file.metadata().unwrap().len();
            format!("{}, {length} bytes, cut {:?}", steps.join(", "), file.set_len(before))
        });
        said += &format!(", {} bytes", file.metadata().unwrap().len());
        file.set_len(before).unwrap();
        Err(said)
    }),
];

const LOG: &str = ".git/logs/refs/heads/logged";

fn fixture(sandbox: &Sandbox) -> PathBuf {
    let folder = sandbox.init("work");
    let blob = common::run_input(&folder, "one\n", &["hash-object", "-w", "--stdin"]);
    let lines: String = (0..3_000).map(|at| format!("100644 {} 0\tfolder/file {at}\n", blob.trim())).collect();
    common::run_input(&folder, &lines, &["update-index", "--index-info"]);
    common::run(&folder, &["commit", "-q", "-m", "one"]);
    common::run(&folder, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let head = common::run(&folder, &["rev-parse", "HEAD"]);
    let names: String = (0..2_000).map(|at| format!("create refs/heads/many/{at} {}\n", head.trim())).collect();
    common::run_input(&folder, &names, &["update-ref", "--stdin"]);
    common::run(&folder, &["pack-refs", "--all"]);
    common::run(&folder, &["branch", "side"]);
    let tree = format!("100644 blob {}\tof other\n", blob.trim());
    let kept = common::run(&folder, &["ls-tree", "HEAD"]);
    let tree = common::run_input(&folder, &(kept + &tree), &["mktree"]);
    let other = common::run(&folder, &["commit-tree", "-p", "HEAD", "-m", "other", tree.trim()]);
    common::run(&folder, &["branch", "other", other.trim()]);
    common::run(&folder, &["switch", "-q", "-C", "main"]);
    // what other branches left among the logs
    let logs = folder.join(".git/logs/refs/heads");
    std::fs::create_dir(logs.join("kept")).unwrap();
    std::fs::copy(logs.join("main"), logs.join("logged")).unwrap();
    // a file of settings that is longer than the buffer
    let config = folder.join(".git/config");
    let long: String = (0..1_000).map(|at| format!("\tkey{at} = the value of a setting\n")).collect();
    let text = std::fs::read_to_string(&config).unwrap() + "[long]\n" + &long;
    std::fs::write(&config, text).unwrap();
    // staged, for a commit, and one to stage
    common::run_input(&folder, &format!("100644 {} 0\tstaged\n", blob.trim()), &["update-index", "--index-info"]);
    sandbox.write_bytes(&folder, "new", &noise(100_000));
    sandbox.write(&folder, "small", "small\n");
    folder
}

/// Run by the test below, in a process of its own.
#[test]
fn an_action_where_files_are_short() {
    let Some(folder) = std::env::var_os("NO_SPACE_FOLDER") else {
        return;
    };
    let number = |name: &str| std::env::var(name).unwrap().parse::<u64>().unwrap();
    let (at, limit) = (number("NO_SPACE_ACTION"), number("NO_SPACE_LIMIT"));
    let said = ACTIONS.iter().chain(STORED).chain(LOGGED).nth(at as usize).unwrap().2(Path::new(&folder), limit);
    println!("SAID|{}", said.map_or_else(|error| error.replace('\n', " / "), |()| "done".to_string()));
}

/// Does the action `at` of `ACTIONS`, `STORED` and `LOGGED` in a process of its own, and gives what it said.
fn done_where_files_are_short(folder: &Path, at: usize, limit: u64) -> String {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "an_action_where_files_are_short", "--nocapture"])
        .env("NO_SPACE_FOLDER", folder)
        .env("NO_SPACE_ACTION", at.to_string())
        .env("NO_SPACE_LIMIT", limit.to_string())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let said = text.lines().find_map(|line| line.split("SAID|").nth(1));
    said.unwrap_or_else(|| panic!("{output:?}")).to_string()
}

/// A content that is stored needs no room: a file with it that is not held in memory is staged on a full disk, too.
#[test]
fn a_large_content_that_is_stored_is_staged_on_a_full_disk() {
    let mut wrong = Vec::new();
    for (at, (who, limits, _)) in STORED.iter().enumerate() {
        let sandbox = Sandbox::new("no_space_stored");
        let folder = fixture(&sandbox);
        std::fs::write(folder.join("large"), noise(8 * 1024 * 1024)).unwrap();
        let file = std::fs::File::options().write(true).open(folder.join("large")).unwrap();
        file.set_len(257 * 1024 * 1024).unwrap();
        let id = common::run(&folder, &["hash-object", "-w", "large"]);
        let stored = std::fs::metadata(folder.join(".git/objects").join(&id[..2]).join(id[2..].trim())).unwrap().len();
        assert!(stored > limits[0], "fixture: the object is short");
        let said = done_where_files_are_short(&folder, ACTIONS.len() + at, limits[0]);
        println!("EVIDENCE|{who}|{said}");
        if said != "done" || common::run(&folder, &["ls-files", "-s", "large"]).split(' ').nth(1) != Some(id.trim()) {
            wrong.push(format!("{who}: {said}"));
            continue;
        }
        let half = |path: &PathBuf| path.file_name().unwrap().to_string_lossy().starts_with("tmp_obj");
        assert!(!files(&folder.join(".git")).keys().any(half), "{who}: a half object is left");
        common::run(&folder, &["fsck", "--no-dangling"]);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Whether the log `after` is the log `before` with nothing but the beginning of a line behind it, which is not whole.
fn has_a_part_of_a_line(before: &[u8], after: &[u8]) -> bool {
    let id = "0".repeat(40);
    after.strip_prefix(before).is_some_and(|part| {
        !part.contains(&b'\n') && part.iter().take(40).copied().eq(id.bytes().take(part.len())) && part.len() < 200
    })
}

/// A log that was there keeps the part of the line that had room, as with Git, and the branch is not made. (How much goes in
/// is the system's: Linux compares its limit with the length of the file, and macOS with the length of what is written.)
#[test]
fn a_log_that_was_there_keeps_a_part_of_the_line_as_with_git() {
    let mut wrong = Vec::new();
    // (`None`: 30 bytes more than the log has)
    for limit in [Some(0), Some(45), Some(100), None] {
        let mut logs = Vec::new();
        for (at, (who, ..)) in LOGGED.iter().enumerate() {
            let sandbox = Sandbox::new("no_space_logged");
            let folder = fixture(&sandbox);
            let before = std::fs::read(folder.join(LOG)).unwrap();
            let limit = limit.unwrap_or(before.len() as u64 + 30);
            let said = done_where_files_are_short(&folder, ACTIONS.len() + STORED.len() + at, limit);
            let after = std::fs::read(folder.join(LOG)).unwrap();
            println!("EVIDENCE|{who}|limit {limit}|log {} to {} bytes|{said}", before.len(), after.len());
            if *who == "the system" {
                continue;
            }
            // (a system that lets the whole line in makes the branch)
            let is_refused = said != "done";
            let is_there = folder.join(".git/refs/heads/logged").exists();
            if is_refused == is_there || is_refused && !has_a_part_of_a_line(&before, &after) {
                wrong.push(format!("{who}, {limit}: {said}, the branch is there: {is_there}"));
            }
            logs.push(is_refused.then_some(after.len() - before.len()));
        }
        if logs[0] != logs[1] || cfg!(target_os = "linux") && limit.is_none() && logs[0] != Some(30) {
            wrong.push(format!("{limit:?}: {logs:?} bytes more"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_file_that_cannot_be_written_leaves_the_old_one_and_the_reason_is_said() {
    let reason = std::io::Error::from_raw_os_error(libc::EFBIG).to_string();
    let reason = reason.split(" (").next().unwrap().to_string();
    let (mut wrong, mut cases) = (Vec::new(), 0);
    for (at, (what, limits, _)) in ACTIONS.iter().enumerate() {
        for limit in *limits {
            let sandbox = Sandbox::new("no_space");
            let folder = fixture(&sandbox);
            let before = files(&folder);
            let logs = folders(&folder.join(".git/logs"));
            let said = done_where_files_are_short(&folder, at, *limit);
            println!("EVIDENCE|{what}|{limit}|{said}");
            if what.starts_with("app: ") && logs != folders(&folder.join(".git/logs")) {
                wrong.push(format!("{what}, {limit}: the folders of the logs are others"));
            }
            cases += 1;
            if !said.contains(&reason) {
                wrong.push(format!("{what}, {limit}: said {said:?}"));
            }
            let after = files(&folder);
            for path in before.keys().chain(after.keys()).filter(|path| before.get(*path) != after.get(*path)) {
                // (an object that nothing names yet is no harm, when it is whole: `fsck` below)
                let is_object = path.parent().and_then(Path::file_name).is_some_and(|name| name.len() == 2);
                if is_object && !before.contains_key(path) {
                    continue;
                }
                let short = path.strip_prefix(&folder).unwrap();
                // (the log of a branch is written, or goes, before the branch itself: a new branch that failed in the
                // library leaves an empty one, and a packed branch that could not be deleted has lost its own. The app
                // takes away the log of a branch that it could not make; where only the log has no room, Git leaves it.)
                if short.starts_with(".git/logs/refs") && !what.starts_with("app: a new branch") {
                    println!("EVIDENCE|{what}|{limit}|{}|{:?}", short.display(), after.get(path).map(Vec::len));
                    continue;
                }
                // (a log that was there: the test above compares it with Git's)
                let log = before.get(path).zip(after.get(path)).filter(|_| short == Path::new(LOG));
                if log.is_some_and(|(before, after)| has_a_part_of_a_line(before, after)) {
                    println!("EVIDENCE|{what}|{limit}|{LOG}|{:?}", log.map(|(old, new)| (old.len(), new.len())));
                    continue;
                }
                let short = short.display();
                let line =
                    format!("{what}, {limit}: {short} {}", if before.contains_key(path) { "changed" } else { "left" });
                if !wrong.contains(&line) {
                    wrong.push(line);
                }
            }
            common::run(&folder, &["fsck", "--no-dangling"]);
        }
    }
    println!("EVIDENCE|{cases} cases");
    assert!(cases > 15 && wrong.is_empty(), "{}", wrong.join("\n"));
}
