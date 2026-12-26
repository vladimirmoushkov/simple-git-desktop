//! Probe, not for joining. On macOS a name can stay behind when its file is renamed while somebody looks at the name: the
//! old name still leads to the file (one inode, links 1), the folder does not list it, creating it says "exists" and removing
//! it says "not there". Which looks make such a ghost, how often, for whom it is there, and what takes it away.
//!
//! Only the standard library: `rustc --edition 2024 --test -O ghost_probe.rs`. Only folders below the temporary folder.
#![cfg(unix)]

use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn openat(folder: i32, path: *const std::ffi::c_char, flags: i32, ...) -> i32;
    fn close(file: i32) -> i32;
    #[cfg(target_os = "macos")]
    fn fcntl(file: i32, command: i32, ...) -> i32;
    #[cfg(target_os = "macos")]
    fn renameatx_np(
        from_folder: i32,
        from: *const std::ffi::c_char,
        to_folder: i32,
        to: *const std::ffi::c_char,
        flags: u32,
    ) -> i32;
}

#[cfg(target_os = "macos")]
const WRITE_CREATE_NEW: i32 = 0x1 | 0x200 | 0x800;
#[cfg(not(target_os = "macos"))]
const WRITE_CREATE_NEW: i32 = 0o1 | 0o100 | 0o200;

/// A file that is replaced through a lock beside it.
#[derive(Clone)]
struct Store {
    folder: PathBuf,
    list: PathBuf,
    lock: PathBuf,
    text: Vec<u8>,
}

impl Store {
    fn new(folder: PathBuf, name: &str, text: Vec<u8>) -> Store {
        std::fs::create_dir_all(&folder).unwrap();
        let (list, lock) = (folder.join(name), folder.join(format!("{name}.lock")));
        std::fs::write(&list, &text).unwrap();
        Store { folder, list, lock, text }
    }

    /// Both names lead to one file with one link.
    fn ghost(&self) -> bool {
        let of = |path: &Path| std::fs::symlink_metadata(path).ok().map(|data| (data.dev(), data.ino()));
        of(&self.lock).is_some_and(|lock| Some(lock) == of(&self.list))
    }

    fn listed(&self) -> bool {
        std::fs::read_dir(&self.folder)
            .unwrap()
            .any(|entry| Some(entry.unwrap().file_name().as_os_str()) == self.lock.file_name())
    }

    fn look(&self) -> String {
        let tell = |path: &Path| match std::fs::symlink_metadata(path) {
            Ok(data) => format!("inode {} links {} size {}", data.ino(), data.nlink(), data.len()),
            Err(error) => format!("os error {:?}", error.raw_os_error()),
        };
        format!("lock [{}] listed {}, file [{}]", tell(&self.lock), self.listed(), tell(&self.list))
    }

    fn whole(&self) -> bool {
        std::fs::read(&self.list).is_ok_and(|text| text == self.text)
    }

    fn inode(&self) -> Option<u64> {
        std::fs::symlink_metadata(&self.list).ok().map(|data| data.ino())
    }
}

fn create_new(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// What the second party does with the name of the lock, again and again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Second {
    /// `lstat`, as `exists()` does with `stat`.
    Look,
    /// A look, and then a tenth of a millisecond of nothing.
    LookNowAndThen,
    OpenToRead,
    /// Tries to take the lock, and gives it back.
    Create,
    /// Looks until the lock is there, then tries to take it, as the reftable test does.
    LookThenCreate,
    /// Reads the folder's list and asks after each name, as a program that shows the folder does.
    ReadFolder,
    /// Looks at the file, not at the lock.
    LookAtTheFile,
}

/// Replaces the file again and again until a ghost is there, or for `limit`. The rounds it took, and whether one is there.
fn replace_until_a_ghost(
    store: &Store,
    second: Second,
    flushed: bool,
    limit: Duration,
    stop: &AtomicBool,
) -> (u64, bool) {
    let over = AtomicBool::new(false);
    let taken = AtomicU64::new(0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let take = || {
                if create_new(&store.lock).is_ok() {
                    let _ = std::fs::remove_file(&store.lock);
                    taken.fetch_add(1, Ordering::Relaxed);
                }
            };
            while !over.load(Ordering::Relaxed) {
                match second {
                    Second::Look => drop(std::fs::symlink_metadata(&store.lock)),
                    Second::LookNowAndThen => {
                        drop(std::fs::symlink_metadata(&store.lock));
                        std::thread::sleep(Duration::from_micros(100));
                    }
                    Second::OpenToRead => drop(File::open(&store.lock)),
                    Second::Create => take(),
                    Second::LookThenCreate => {
                        while !store.lock.exists() && !over.load(Ordering::Relaxed) {
                            std::hint::spin_loop();
                        }
                        take();
                    }
                    Second::ReadFolder => {
                        for entry in std::fs::read_dir(&store.folder).unwrap().flatten() {
                            drop(std::fs::symlink_metadata(entry.path()));
                        }
                    }
                    Second::LookAtTheFile => drop(std::fs::symlink_metadata(&store.list)),
                }
            }
        });
        let begun = Instant::now();
        let (mut rounds, mut found) = (0, false);
        while begun.elapsed() < limit && !stop.load(Ordering::Relaxed) {
            let Ok(mut file) = create_new(&store.lock) else {
                // the second party has it, or
                if store.ghost() {
                    found = true;
                    break;
                }
                continue;
            };
            file.write_all(&store.text).unwrap();
            if flushed {
                file.sync_all().unwrap();
            }
            drop(file);
            std::fs::rename(&store.lock, &store.list).unwrap();
            rounds += 1;
            if store.ghost() {
                found = true;
                break;
            }
        }
        over.store(true, Ordering::Relaxed);
        (rounds, found)
    })
}

/// A store with a ghost in it: several pairs of threads, each in a folder of its own, until the first has one.
fn a_ghost(top: &Path, second: Second, limit: Duration) -> Option<Store> {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let make = || {
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        Store::new(top.join(format!("way-{number}")), "list", format!("the text of {number}\n").into_bytes())
    };
    if std::env::var_os("GHOST_FAKE").is_some() {
        // (elsewhere there are none: a second name, so that the ways below run at all)
        let store = make();
        std::fs::hard_link(&store.list, &store.lock).unwrap();
        return Some(store);
    }
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let pairs: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    let store = make();
                    let (_, found) = replace_until_a_ghost(&store, second, false, limit, &stop);
                    found.then(|| {
                        stop.store(true, Ordering::Relaxed);
                        store
                    })
                })
            })
            .collect();
        let found: Vec<Store> = pairs.into_iter().filter_map(|pair| pair.join().unwrap()).collect();
        // (it must be there with nobody at it)
        found.into_iter().find(Store::ghost)
    })
}

fn c(path: &Path) -> CString {
    CString::new(path.as_os_str().as_bytes()).unwrap()
}

fn answer(code: i32) -> std::io::Result<()> {
    if code < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

fn spare(store: &Store) -> PathBuf {
    store.folder.join("spare")
}

type Way = (&'static str, fn(&Store) -> std::io::Result<()>);

const WAYS: &[Way] = &[
    ("nothing, a second later", |_| {
        std::thread::sleep(Duration::from_secs(1));
        Ok(())
    }),
    ("a1 hard link of the file to a new name", |s| std::fs::hard_link(&s.list, spare(s))),
    ("a2 hard link of the file to a new name, then unlink of that name", |s| {
        std::fs::hard_link(&s.list, spare(s))?;
        std::fs::remove_file(spare(s))
    }),
    ("b the file renamed and back", |s| {
        std::fs::rename(&s.list, spare(s))?;
        std::fs::rename(spare(s), &s.list)
    }),
    ("c chmod to the same mode", |s| {
        let mode = std::fs::metadata(&s.list)?.permissions().mode();
        std::fs::set_permissions(&s.list, std::fs::Permissions::from_mode(mode))
    }),
    ("d opened for writing and closed", |s| OpenOptions::new().write(true).open(&s.list).map(drop)),
    ("d2 the times set to what they are", |s| {
        let file = OpenOptions::new().write(true).open(&s.list)?;
        file.set_modified(file.metadata()?.modified()?)
    }),
    ("e1 fsync of the folder", |s| File::open(&s.folder)?.sync_all()),
    ("e2 F_FULLFSYNC of the folder and of the file", |s| {
        #[cfg(target_os = "macos")]
        for path in [&s.folder, &s.list] {
            let file = File::open(path)?;
            // SAFETY: a plain command on an open file.
            answer(unsafe { fcntl(file.as_raw_fd(), 51) })?;
        }
        let _ = s;
        Ok(())
    }),
    ("f1 created through a link to the folder", |s| {
        let link = s.folder.with_extension("link");
        std::os::unix::fs::symlink(&s.folder, &link)?;
        create_new(&link.join("list.lock")).map(drop)
    }),
    ("f2 created by openat with the folder's handle", |s| {
        let folder = File::open(&s.folder)?;
        let name = CString::new("list.lock").unwrap();
        // SAFETY: the name ends with a zero, and the mode is the third argument that O_CREAT asks for.
        let file = unsafe { openat(folder.as_raw_fd(), name.as_ptr(), WRITE_CREATE_NEW, 0o644) };
        answer(file)?;
        // SAFETY: opened just now, and not used again.
        answer(unsafe { close(file) })
    }),
    ("f3 created through /.vol", |s| {
        let data = std::fs::metadata(&s.folder)?;
        create_new(Path::new(&format!("/.vol/{}/{}/list.lock", data.dev(), data.ino()))).map(drop)
    }),
    ("f4 created with other capitals (LIST.LOCK), which stays", |s| create_new(&s.folder.join("LIST.LOCK")).map(drop)),
    ("f5 created with other capitals (LIST.LOCK), then removed", |s| {
        create_new(&s.folder.join("LIST.LOCK")).map(drop)?;
        std::fs::remove_file(s.folder.join("LIST.LOCK"))
    }),
    ("g link(new file, lock)", |s| {
        std::fs::write(spare(s), "mine")?;
        std::fs::hard_link(spare(s), &s.lock)
    }),
    ("h renameatx_np(new file, lock, RENAME_EXCL)", |s| {
        std::fs::write(spare(s), "mine")?;
        #[cfg(target_os = "macos")]
        {
            let (from, to) = (c(&spare(s)), c(&s.lock));
            // SAFETY: two paths that end with a zero; -2 is the current folder, 4 is RENAME_EXCL.
            answer(unsafe { renameatx_np(-2, from.as_ptr(), -2, to.as_ptr(), 4) })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = c(&s.lock);
            Err(std::io::Error::other("only on macOS"))
        }
    }),
    ("i a folder beside it made and removed", |s| {
        std::fs::create_dir(spare(s))?;
        std::fs::remove_dir(spare(s))
    }),
    ("i2 the folder renamed and back", |s| {
        let other = s.folder.with_extension("moved");
        std::fs::rename(&s.folder, &other)?;
        std::fs::rename(&other, &s.folder)
    }),
    ("i3 a thousand new names looked at and made in the folder, and removed", |s| {
        for number in 0..1000 {
            let path = s.folder.join(format!("n{number}"));
            std::fs::write(&path, "")?;
            std::fs::remove_file(&path)?;
        }
        Ok(())
    }),
    ("m unlink of the ghost", |s| std::fs::remove_file(&s.lock)),
    ("k an ordinary rename of a new file onto the ghost (never in the app)", |s| {
        std::fs::write(spare(s), "mine")?;
        std::fs::rename(spare(s), &s.lock)
    }),
];

/// Repeats what another process sees and can do.
fn another_process(store: &Store) {
    let run = |what: &str| {
        let output = Command::new("/bin/sh").arg("-c").arg(what).current_dir(&store.folder).output().unwrap();
        let text = [output.stdout, output.stderr].concat();
        println!(
            "  another process, {what}: {:?}, {}",
            output.status.code(),
            String::from_utf8_lossy(&text).trim().replace('\n', " | ")
        );
    };
    run("ls -li list list.lock");
    run("ls -li");
    run("set -C; : > list.lock");
}

fn git(folder: &Path, args: &[&str]) -> (bool, String) {
    let program = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").unwrap_or_else(|| "git".into());
    let output = Command::new(program)
        .args(["-c", "user.name=Ann", "-c", "user.email=ann@example.com", "-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(folder)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).trim().replace('\n', " | ");
    (output.status.success(), text.chars().take(300).collect())
}

/// A ghost of `index.lock` in a repository of Git's: what Git says, and again after the way that takes the ghost away.
fn git_beside_a_ghost(top: &Path, second: Second, limit: Duration) {
    let folder = top.join("repository");
    std::fs::create_dir_all(&folder).unwrap();
    println!("  {:?}", git(&folder, &["version"]));
    git(&folder, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(folder.join("f"), "one\n").unwrap();
    git(&folder, &["add", "f"]);
    println!("  first commit {:?}", git(&folder, &["commit", "--quiet", "-m", "one"]));
    let text = std::fs::read(folder.join(".git/index")).unwrap();
    let store = Store::new(folder.join(".git"), "index", text);
    let found = match std::env::var_os("GHOST_FAKE") {
        Some(_) => std::fs::hard_link(&store.list, &store.lock).is_ok(),
        None => replace_until_a_ghost(&store, second, false, limit, &AtomicBool::new(false)).1,
    };
    if !found {
        println!("  no ghost of index.lock came");
        return;
    }
    println!("  {}", store.look());
    std::fs::write(folder.join("f"), "two\n").unwrap();
    println!("  git status {:?}", git(&folder, &["status", "--short"]));
    println!("  git add {:?}", git(&folder, &["add", "f"]));
    println!("  git commit -a {:?}", git(&folder, &["commit", "--quiet", "-a", "-m", "two"]));
    println!("  {}, index whole {}", store.look(), store.whole());
    let spare = store.folder.join("spare");
    println!(
        "  link and unlink of a spare name {:?}",
        std::fs::hard_link(&store.list, &spare).and_then(|()| std::fs::remove_file(&spare))
    );
    println!("  git add {:?}", git(&folder, &["add", "f"]));
    println!("  git commit -a {:?}", git(&folder, &["commit", "--quiet", "-a", "-m", "two"]));
    println!("  {}; {:?}", store.look(), git(&folder, &["fsck", "--strict"]));
}

#[test]
fn ghosts() {
    let seconds = |name: &str, otherwise: u64| {
        Duration::from_secs(std::env::var(name).ok().and_then(|text| text.parse().ok()).unwrap_or(otherwise))
    };
    let (each_kind, each_ghost) = (seconds("GHOST_KIND_SECONDS", 1), seconds("GHOST_LIMIT_SECONDS", 1));
    let top = std::env::temp_dir().join(format!("sgd-ghosts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(&top).unwrap();

    println!("== how often, by what the second party does");
    let kinds = [
        (Second::Look, false),
        (Second::Look, true),
        (Second::LookNowAndThen, false),
        (Second::OpenToRead, false),
        (Second::Create, false),
        (Second::LookThenCreate, false),
        (Second::ReadFolder, false),
        (Second::LookAtTheFile, false),
    ];
    let mut best = (Second::LookThenCreate, 0.0);
    for (number, (second, flushed)) in kinds.into_iter().enumerate() {
        let begun = Instant::now();
        let (mut rounds, mut ghosts, mut stores) = (0, 0u32, 0);
        while begun.elapsed() < each_kind {
            let store = Store::new(top.join(format!("kind-{number}-{stores}")), "list", b"the text\n".to_vec());
            stores += 1;
            let left = each_kind.saturating_sub(begun.elapsed());
            let (more, found) = replace_until_a_ghost(&store, second, flushed, left, &AtomicBool::new(false));
            rounds += more;
            if found {
                ghosts += 1;
                if ghosts <= 2 {
                    println!("  a ghost with nobody at it: {}; whole {}", store.look(), store.whole());
                }
            }
        }
        let taken = begun.elapsed().as_secs_f64();
        println!("KIND {second:?}, flushed {flushed}: {ghosts} ghosts in {rounds} rounds, {taken:.1} s");
        let rate = f64::from(ghosts) / taken;
        if rate > best.1 {
            best = (second, rate);
        }
    }
    println!("the best is {best:?}");

    println!("== for whom");
    match a_ghost(&top, best.0, each_ghost) {
        Some(store) => {
            println!("  {}", store.look());
            another_process(&store);
        }
        None => println!("  no ghost came"),
    }

    println!("== Git");
    git_beside_a_ghost(&top, best.0, each_ghost);

    println!("== what takes it away");
    for (name, way) in WAYS {
        for attempt in 1..=2 {
            let Some(store) = a_ghost(&top, best.0, each_ghost) else {
                println!("WAY {name}, {attempt}: no ghost came");
                continue;
            };
            let (before, inode) = (store.look(), store.inode());
            let begun = Instant::now();
            let said = way(&store);
            let taken = begun.elapsed();
            let after = store.look();
            let created = create_new(&store.lock).map(drop);
            println!(
                "WAY {name}, {attempt}: it says {said:?} in {taken:?}; create_new then says {created:?}; \
                 the file is whole {}, the same inode {}; before {before}; after {after}; at the end {}",
                store.whole(),
                store.inode() == inode,
                store.look()
            );
        }
    }
    let _ = std::fs::remove_dir_all(&top);
}
