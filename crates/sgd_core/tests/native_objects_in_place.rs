//! The file of a new object is made in the folder where it stays, under a name that `git gc` takes for what it is, and gets its
//! last name there (third_party/libgit2-sys/README.md, patch 155). Where that folder cannot be written, the error is the one
//! that the way over the folder above gives.

mod common;

use common::{Sandbox, run};
use git2::{ObjectFormat, ObjectType, Oid, Repository};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

const FORMATS: [(ObjectFormat, &str); 2] = [(ObjectFormat::Sha1, "sha1"), (ObjectFormat::Sha256, "sha256")];
const DAY: u64 = 24 * 3600;

fn new_repository(sandbox: &Sandbox, name: &str, format: &str) -> PathBuf {
    let folder = sandbox.path(&[name]);
    std::fs::create_dir_all(&folder).unwrap();
    run(&folder, &["init", "-q", &format!("--object-format={format}")]);
    folder
}

/// Bytes that don't get shorter when they are compressed: writing so many takes a while.
fn large(megabytes: usize, seed: u32) -> Vec<u8> {
    let mut state = seed | 1;
    let next = |_| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.to_le_bytes()
    };
    (0..megabytes * 256 * 1024).flat_map(next).collect()
}

fn file_of(folder: &Path, id: Oid) -> PathBuf {
    let id = id.to_string();
    folder.join(".git/objects").join(&id[..2]).join(&id[2..])
}

/// All files below `objects` that are no objects, but for the packs.
fn temporary(folder: &Path) -> Vec<PathBuf> {
    let objects = folder.join(".git/objects");
    let files = |folder: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect()
    };
    let mut found: Vec<PathBuf> =
        files(&objects).into_iter().flat_map(|path| if path.is_dir() { files(&path) } else { vec![path] }).collect();
    found.retain(|path| path.file_name().unwrap().to_string_lossy().starts_with("tmp_"));
    found
}

fn is_readonly(file: &Path) -> bool {
    std::fs::metadata(file).unwrap().permissions().readonly()
}

fn set_old(file: &Path, days: u64) {
    let rights = std::fs::metadata(file).unwrap().permissions();
    let mut open = rights.clone();
    #[allow(clippy::permissions_set_readonly_false)]
    open.set_readonly(false);
    std::fs::set_permissions(file, open).unwrap();
    let time = SystemTime::now() - Duration::from_secs(days * DAY);
    std::fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
    std::fs::set_permissions(file, rights).unwrap();
}

fn age_in_days(file: &Path) -> u64 {
    std::fs::metadata(file).unwrap().modified().unwrap().elapsed().map_or(0, |age| age.as_secs() / DAY)
}

/// As a staging stores a content that it has as a whole. (`Repository::blob` makes a stream of it, whose file begins in `objects`.)
fn write(repository: &Repository, content: &[u8]) -> Result<Oid, git2::Error> {
    repository.odb().unwrap().write(ObjectType::Blob, content)
}

/// Stores `content`; as soon as a temporary file is there, `meanwhile` gets it. None: it was never seen.
fn store(
    folder: &Path,
    content: &[u8],
    meanwhile: impl FnOnce(&Path) + Send,
) -> (Result<Oid, git2::Error>, Option<PathBuf>) {
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let seen = scope.spawn(|| {
            while !is_over.load(Ordering::SeqCst) {
                if let Some(file) = temporary(folder).pop() {
                    meanwhile(&file);
                    return Some(file);
                }
            }
            None
        });
        let stored = write(&Repository::open(folder).unwrap(), content);
        is_over.store(true, Ordering::SeqCst);
        (stored, seen.join().unwrap())
    })
}

fn assert_whole(folder: &Path, id: Oid, content: &[u8], what: &str) {
    let repository = Repository::open(folder).unwrap();
    let store = repository.odb().unwrap();
    let object = store.read(id).unwrap();
    assert!(object.kind() == ObjectType::Blob && object.data() == content, "{what}: another content");
    assert!(is_readonly(&file_of(folder, id)), "{what}: it can be written");
    assert_eq!(temporary(folder), Vec::<PathBuf>::new(), "{what}: something is left");
}

#[test]
fn an_object_is_made_in_the_folder_where_it_stays() {
    let sandbox = Sandbox::new("objects_in_place");
    let content = large(24, 7);
    for (format, name) in FORMATS {
        let other = new_repository(&sandbox, &format!("other-{name}"), name);
        let expected = Repository::open(&other).unwrap().blob(&content).unwrap();
        assert_eq!(expected.object_format(), format, "fixture");

        // the folder isn't there; it is; another program puts the same object there in the middle
        for case in ["no folder", "a folder", "the same object meanwhile"] {
            let what = format!("{name}, {case}");
            let folder = new_repository(&sandbox, &what.replace([' ', ','], "-"), name);
            let last = file_of(&folder, expected);
            if case != "no folder" {
                std::fs::create_dir(last.parent().unwrap()).unwrap();
            }
            let (stored, seen) = store(&folder, &content, |_| {
                if case.starts_with("the same") {
                    std::fs::copy(file_of(&other, expected), &last).unwrap();
                    set_old(&last, 100);
                    assert!(is_readonly(&last), "fixture");
                }
            });
            assert_eq!(stored.unwrap(), expected, "{what}");
            assert_whole(&folder, expected, &content, &what);
            let Some(seen) = seen else {
                common::not_run(&format!("{what}: the temporary file was gone before it was seen"));
                continue;
            };
            let its_name = seen.file_name().unwrap().to_string_lossy().into_owned();
            println!("EVIDENCE|a new object|{what}: made as {its_name}, {} days old", age_in_days(&last));
            assert_eq!(seen.parent(), last.parent(), "{what}");
            assert!(its_name.starts_with("tmp_obj_git2_"), "{what}: {its_name}");
            // (the one that is there gives way to the new one, which has the same content)
            assert_eq!(age_in_days(&last), 0, "{what}");
        }
    }
}

/// What a stopped program leaves goes with `git gc`, once it is old enough.
#[test]
fn git_removes_what_a_stopped_write_leaves() {
    let sandbox = Sandbox::new("objects_in_place_gc");
    let folder = new_repository(&sandbox, "repository", "sha1");
    let (stored, seen) = store(&folder, &large(24, 9), |_| {});
    let Some(seen) = seen else { return common::not_run("the temporary file was gone before it was seen") };
    let young = seen.with_file_name("tmp_obj_git2_0123456789abcdef");
    for file in [&seen, &young] {
        std::fs::write(file, "half of it").unwrap();
    }
    set_old(&seen, 20);
    run(&folder, &["gc", "-q"]);
    assert_eq!(temporary(&folder), [young]);
    run(&folder, &["cat-file", "-e", &stored.unwrap().to_string()]);
}

/// An object that is there, read-only as it always is, becomes young when its content is staged again, and nothing else of it
/// changes: with Git and here.
#[test]
fn an_object_that_is_there_is_only_made_young() {
    let sandbox = Sandbox::new("objects_in_place_there");
    let mut found = Vec::new();
    for with_git in [true, false] {
        let folder = new_repository(&sandbox, if with_git { "git" } else { "ours" }, "sha1");
        let id: Oid = {
            sandbox.write(&folder, "a.txt", "a content\n");
            run(&folder, &["hash-object", "-w", "a.txt"]).trim().parse().unwrap()
        };
        let file = file_of(&folder, id);
        set_old(&file, 100);
        let before = std::fs::read(&file).unwrap();
        if with_git {
            run(&folder, &["add", "a.txt"]);
        } else {
            let git = common::native([]);
            let at = git.open(&folder).unwrap();
            git.stage(&at, &git.status(&at).unwrap().changes).unwrap();
        }
        assert_eq!(run(&folder, &["ls-files", "-s"]).split(' ').nth(1), Some(id.to_string().as_str()));
        found.push((
            age_in_days(&file),
            is_readonly(&file),
            std::fs::read(&file).unwrap() == before,
            temporary(&folder),
        ));
    }
    println!("EVIDENCE|an object that is there|{found:?}");
    assert_eq!(found[0], found[1]);
}

/// Folders that cannot be written: where Git stores the object, it is stored here, and the reason of an error is told as ever.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_written_is_told() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("objects_in_place_refused");
    let set = |folder: &Path, mode| std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    let cases = [
        // (the folder of the object is there; its rights; those of `objects`; what is told)
        ("both can be written", Some(0o755), 0o755, None),
        ("the last one cannot", Some(0o555), 0o755, Some("failed to rename lockfile to")),
        ("the one above cannot", Some(0o755), 0o555, None),
        ("the one above cannot, no last one", None, 0o555, Some("failed to create temporary file")),
    ];
    let mut wrong = Vec::new();
    for (case, last_rights, above, told) in cases {
        for with_git in [true, false] {
            let folder = new_repository(&sandbox, &format!("{}-{with_git}", case.replace([' ', ','], "-")), "sha1");
            sandbox.write(&folder, "a.txt", "a content\n");
            let id: Oid = run(&folder, &["hash-object", "a.txt"]).trim().parse().unwrap();
            let last = file_of(&folder, id);
            if let Some(rights) = last_rights {
                std::fs::create_dir(last.parent().unwrap()).unwrap();
                set(last.parent().unwrap(), rights);
            }
            set(&folder.join(".git/objects"), above);
            if std::fs::write(folder.join(".git/objects/probe"), "").is_ok() == (above == 0o555) {
                set(&folder.join(".git/objects"), 0o755);
                return common::not_run("folders without the right to write: this account writes everywhere");
            }
            let said = if with_git {
                let mut git = common::command();
                let done = git.current_dir(&folder).args(["hash-object", "-w", "a.txt"]).output().unwrap();
                if done.status.success() { None } else { Some(String::from_utf8_lossy(&done.stderr).into_owned()) }
            } else {
                write(&Repository::open(&folder).unwrap(), b"a content\n")
                    .err()
                    .map(|error| error.message().to_string())
            };
            set(&folder.join(".git/objects"), 0o755);
            println!(
                "EVIDENCE|{case}|git {with_git}|{}",
                said.clone().unwrap_or_default().replace(&*folder.to_string_lossy(), "")
            );
            let is_right = match (&said, told) {
                (None, None) => last.exists(),
                (Some(_), Some(_)) if with_git => !last.exists(),
                (Some(said), Some(told)) => said.contains(told) && said.contains("Permission denied") && !last.exists(),
                _ => false,
            };
            if !is_right || !temporary(&folder).is_empty() {
                wrong.push(format!("{case}, git {with_git}: {said:?}, left {:?}", temporary(&folder)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Where Windows refuses the right to rename an open file, or the renaming itself, the file is closed first, as on other systems.
#[cfg(windows)]
#[test]
fn an_object_is_stored_where_an_open_file_cannot_be_renamed() {
    unsafe extern "C" {
        static mut git_win32__movable: std::ffi::c_long;
    }
    if std::env::var_os("SGD_MOVABLE").is_none() {
        // (the switch is the process's)
        let done = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "an_object_is_stored_where_an_open_file_cannot_be_renamed", "--nocapture"])
            .env("SGD_MOVABLE", "1")
            .output()
            .unwrap();
        print!("{}", String::from_utf8_lossy(&done.stdout));
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        return;
    }
    let sandbox = Sandbox::new("objects_in_place_movable");
    for (number, (format, name)) in FORMATS.into_iter().enumerate() {
        for (bits, case) in [(3, "nothing refused"), (2, "the right refused"), (1, "the renaming refused")] {
            let what = format!("{name}, {case}");
            let folder = new_repository(&sandbox, &what.replace([' ', ','], "-"), name);
            for turn in 0..4 {
                // (only a file that is flushed gets its last name before it is closed)
                let is_flushed = turn < 2;
                run(&folder, &["config", "core.fsyncObjectFiles", if is_flushed { "true" } else { "false" }]);
                let repository = Repository::open(&folder).unwrap();
                // SAFETY: no other thread of this process writes.
                unsafe { git_win32__movable = bits };
                let content = format!("content {number} {turn}\n");
                let content = content.as_bytes();
                // (a stream's file goes from one folder to another)
                let id = if turn % 2 == 1 { repository.blob(content) } else { write(&repository, content) }.unwrap();
                assert_eq!(id.object_format(), format, "{what}");
                // SAFETY: as above.
                let was_renamed_open = unsafe { git_win32__movable } & 4 != 0;
                assert_eq!(was_renamed_open, bits == 3 && is_flushed, "{what}, turn {turn}");
                assert_whole(&folder, id, content, &what);
            }
            run(&folder, &["fsck", "--full", "--strict"]);
        }
    }
}
