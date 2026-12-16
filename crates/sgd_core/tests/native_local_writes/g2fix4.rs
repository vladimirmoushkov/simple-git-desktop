//! G2 fix round 4: the reviewer's findings of the review of 4276dc0 (H1, M1 to M4, L1 to L4, R7, W7, L6). Each test
//! fails on the code before this round, except H1's, which needs lane B's fix to the index writer.

use super::g2_common::*;
use super::g2fix3_writer::{can_make_links, commit_all, disk_ignores_case, stage_blob, switch_both};
use super::support::*;
use sgd_core::Cancel;
use sgd_core::native_write::{path_rules, switch_branch};
use std::path::Path;

/// A branch `name` on top of `main` with one more entry, `link`, a symbolic link to `target`: the tree is written raw,
/// because Git's own commands refuse some of the names (`git update-index` says "Invalid path").
fn link_branch(pair: &Pair, name: &str, link: &str, target: &str) {
    use git2::{ObjectType, Repository, Signature, Time};
    pair.both(|d| {
        git_ok(d, &["config", "core.symlinks", "true"]);
        let repo = Repository::open(d).unwrap();
        let parent = repo.revparse_single("main").unwrap().peel_to_commit().unwrap();
        let mut entries: Vec<(String, String, git2::Oid)> = Vec::new();
        parent.tree().unwrap().iter().for_each(|entry| {
            let mode = format!("{:o}", entry.filemode());
            entries.push((mode, entry.name().unwrap().to_string(), entry.id()));
        });
        entries.push(("120000".to_string(), link.to_string(), repo.blob(target.as_bytes()).unwrap()));
        entries.sort_by(|a, b| a.1.cmp(&b.1));
        let mut raw = Vec::new();
        for (mode, entry_name, id) in &entries {
            raw.extend_from_slice(format!("{mode} {entry_name}\0").as_bytes());
            raw.extend_from_slice(id.as_bytes());
        }
        let tree = repo.find_tree(repo.odb().unwrap().write(ObjectType::Tree, &raw).unwrap()).unwrap();
        let who = Signature::new("Fixture Committer", "committer@example.com", &Time::new(T0 + 700, 0)).unwrap();
        repo.commit(Some(&format!("refs/heads/{name}")), &who, &who, "link", &tree, &[&parent]).unwrap();
    });
}

/// H1: a file saved in the same second as the switch, with the same size, must not look clean after a second switch
/// rewrote the index. The fix is in the index writer (lane B, `f3019c7` on `nogit/proof`).
#[test]
#[ignore = "needs f3019c7 from nogit/proof"]
fn h1_a_same_second_same_size_save_still_shows_as_changed_after_a_second_switch() {
    let sb = Sandbox::new("g2fix4_h1");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, "f.txt", "aaaa\n");
        commit_all(d, T0 + 300, "f");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        write(d, "f.txt", "bbbb\n");
        commit_all(d, T0 + 360, "f changed");
        git_ok(d, &["switch", "-q", "-c", "u", "main"]);
        write(d, "g.txt", "g\n");
        commit_all(d, T0 + 420, "g");
        git_ok(d, &["switch", "-q", "main"]);
    });
    for dir in [&pair.git, &pair.native] {
        if dir == &pair.git {
            git_ok(dir, &["switch", "-q", "t"]);
        } else {
            switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect("first switch");
        }
        write(dir, "f.txt", "cccc\n");
    }
    std::thread::sleep(std::time::Duration::from_secs(2));
    git_ok(&pair.git, &["switch", "-q", "u"]);
    switch_branch(&native(), &pair.location(), "u", &Cancel::new()).expect("second switch");
    assert!(git_ok(&pair.git, &["status", "--porcelain"]).contains(" M f.txt"));
    assert!(git_ok(&pair.native, &["status", "--porcelain"]).contains(" M f.txt"), "the save is not lost");
}

/// M1: the short names NTFS gives `.gitmodules` when the usual one is taken are refused as links, as Git does; with
/// `core.protectNTFS` off Git (and this engine) writes them.
#[test]
fn m1_fall_back_short_names_of_dot_gitmodules_are_refused_unless_protect_ntfs_is_off() {
    for name in ["gi7eb~12", "gi7e~123", "g~123456", "gi7eba~1"] {
        let sb = Sandbox::new("g2fix4_m1");
        let pair = Pair::new(&sb);
        if !can_make_links(&pair.native) {
            evidence("g2fix4 M1", "not run: this account cannot make symbolic links");
            return;
        }
        link_branch(&pair, "t", name, "a.txt");
        let (git, ours) = switch_both(&format!("M1 {name}"), &pair, "t");
        assert!(!git && !ours, "{name}: Git refuses ({git}) and so does this engine ({ours})");
        // with the protection off, both write it
        let sb = Sandbox::new("g2fix4_m1_off");
        let pair = Pair::new(&sb);
        link_branch(&pair, "t", name, "a.txt");
        pair.both(|d| git_ok(d, &["config", "core.protectNTFS", "false"]));
        let (git, ours) = switch_both(&format!("M1 {name}, protectNTFS off"), &pair, "t");
        assert!(git && ours, "{name}: with protectNTFS off both switch (git {git}, ours {ours})");
    }
}

/// L6: the two settings are read as Git reads them, over each system's default.
#[test]
fn l6_core_protect_ntfs_and_hfs_are_read_from_the_configuration() {
    use path_rules::{Protect, System};
    let sb = Sandbox::new("g2fix4_l6");
    let file = sb.path("config");
    let read_with = |text: &str, system| {
        std::fs::write(&file, text).unwrap();
        Protect::from_config(&git2::Config::open(&file).unwrap(), system)
    };
    assert_eq!(read_with("", System::Other), Protect { ntfs: true, hfs: false });
    assert_eq!(read_with("", System::Mac), Protect { ntfs: true, hfs: true });
    assert_eq!(read_with("[core]\n\tprotectNTFS = false\n", System::Windows), Protect { ntfs: false, hfs: false });
    assert_eq!(read_with("[core]\n\tprotectHFS = true\n", System::Other), Protect { ntfs: true, hfs: true });
    assert_eq!(read_with("[core]\n\tprotectHFS = no\n", System::Mac), Protect { ntfs: true, hfs: false });
    assert_eq!(read_with("[core]\n\tprotectNTFS = maybe\n", System::Other), Protect { ntfs: true, hfs: false });
}

/// M3: a capitals-only rename that also changes the content switches as in Git.
#[test]
fn m3_a_capitals_only_rename_that_changes_the_content_switches() {
    let sb = Sandbox::new("g2fix4_m3");
    let pair = Pair::new(&sb);
    if !disk_ignores_case(&pair.native) {
        evidence("g2fix4 M3", "not run: this file system tells capitals apart");
        return;
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.ignorecase", "true"]);
        write(d, "README", "readme\n");
        write(d, "Docs/Guide.txt", "guide\n");
        commit_all(d, T0 + 500, "caps");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "-r", "README", "Docs"]);
        write(d, "readme", "a different text\n");
        write(d, "docs/guide.txt", "another guide\n");
        commit_all(d, T0 + 560, "lower and changed");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("M3 caps and content", &pair, "t");
    assert!(git && ours, "both switch (git {git}, ours {ours})");
    assert_eq!(read(&pair.native, "readme"), "a different text\n");
    let (git, ours) = switch_both("M3 caps and content, back", &pair, "main");
    assert!(git && ours, "both switch back (git {git}, ours {ours})");
}

/// R7 and L4: an untracked folder that is a repository of its own is named as Git names it, not listed file by file.
#[test]
fn r7_an_embedded_repository_in_the_way_is_named_as_git_names_it() {
    let sb = Sandbox::new("g2fix4_r7");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "t", "main"]);
        write(d, "lib", "a file called lib\n");
        commit_all(d, T0 + 500, "lib");
        git_ok(d, &["switch", "-q", "main"]);
        write(d, "lib/f.txt", "x\n");
        git_ok(&d.join("lib"), &["init", "-q", "."]);
        write(d, "lib/g.txt", "y\n");
    });
    let oracle = git_try(&pair.git, &["switch", "-q", "t"]);
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect_err("refused");
    assert!(!oracle.ok());
    assert!(oracle.text().contains("would lose untracked files in them"), "{}", oracle.text());
    let text = format!("{error:#}");
    assert!(text.contains("would lose untracked files in them") && text.contains("\tlib\n"), "{text}");
    assert!(!text.contains("lib/f.txt"), "the folder is named, not its files: {text}");
    assert_eq!(snapshot(&pair.native), before);
}

/// R7: a name is listed once.
#[test]
fn r7_a_name_is_listed_once_in_a_refusal() {
    let sb = Sandbox::new("g2fix4_r7_once");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        write(d, ".gitignore", "d/\n");
        write(d, "d/a.txt", "a\n");
        write(d, "d/b.txt", "b\n");
        write(d, "d/c.txt", "c\n");
        git_ok(d, &["add", "-f", "."]);
        git_dated_ok(d, T0 + 300, &["commit", "-q", "-m", "d"]);
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "-r", "d"]);
        write(d, "d", "now a file\n");
        git_ok(d, &["add", "-f", "d"]);
        git_dated_ok(d, T0 + 360, &["commit", "-q", "-m", "file"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("R7 once", &pair, "t");
    assert!(git || !ours);
    if !ours {
        let error = switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect_err("refused");
        let text = format!("{error:#}");
        assert!(!text.contains("d, d"), "{text}");
    }
}

/// L1: a link that becomes a folder, and a folder that becomes a link, switch as in Git.
#[test]
fn l1_a_link_becomes_a_folder_and_a_folder_becomes_a_link() {
    let sb = Sandbox::new("g2fix4_l1");
    let pair = Pair::new(&sb);
    if !can_make_links(&pair.native) {
        evidence("g2fix4 L1", "not run: this account cannot make symbolic links");
        return;
    }
    pair.both(|d| {
        git_ok(d, &["config", "core.symlinks", "true"]);
        stage_blob(d, "120000", "l", "a.txt");
        git_dated_ok(d, T0 + 300, &["commit", "-q", "-m", "link"]);
        git_ok(d, &["switch", "-q", "-c", "t"]);
        git_ok(d, &["rm", "-q", "l"]);
        write(d, "l/x.txt", "x\n");
        git_ok(d, &["add", "l/x.txt"]);
        git_dated_ok(d, T0 + 360, &["commit", "-q", "-m", "folder"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("L1 link to folder", &pair, "t");
    assert!(git && ours, "git {git}, ours {ours}");
    assert_eq!(read(&pair.native, "l/x.txt"), "x\n");
    let (git, ours) = switch_both("L1 folder to link", &pair, "main");
    assert!(git && ours, "back: git {git}, ours {ours}");
    assert!(std::fs::symlink_metadata(pair.native.join("l")).unwrap().file_type().is_symlink());
}

/// L3 (Windows): a tracked file whose reading is denied, unchanged, is replaced by a switch as Git replaces it.
#[cfg(windows)]
#[test]
fn l3_a_file_whose_reading_is_denied_is_replaced_when_it_is_unchanged() {
    let sb = Sandbox::new("g2fix4_l3");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "t", "main"]);
        write(d, "a.txt", "a changed\n");
        commit_all(d, T0 + 500, "a changed");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let Ok(user) = std::env::var("USERNAME") else { return };
    // the index must know the file's stat (not racy), or reading it is the only way to know it is unchanged
    std::thread::sleep(std::time::Duration::from_secs(2));
    pair.both(|d| git_ok(d, &["update-index", "--refresh"]));
    let deny = |dir: &Path| {
        std::process::Command::new("icacls")
            .arg(dir.join("a.txt"))
            .arg("/deny")
            .arg(format!("{user}:(R)"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
            && std::fs::read(dir.join("a.txt")).is_err()
    };
    let undo = |dir: &Path| {
        let _ = std::process::Command::new("icacls")
            .arg(dir.join("a.txt"))
            .arg("/remove:d")
            .arg(&user)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    };
    if !(deny(&pair.git) && deny(&pair.native)) {
        undo(&pair.git);
        undo(&pair.native);
        evidence("g2fix4 L3", "not run: this account can read a file whatever its permissions say");
        return;
    }
    let (git, ours) = switch_both("L3 denied read", &pair, "t");
    undo(&pair.git);
    undo(&pair.native);
    evidence("g2fix4 L3 result", format!("git {git}, ours {ours}"));
    if git {
        assert!(ours, "Git replaces the file; so must this engine");
        assert_eq!(read(&pair.native, "a.txt"), "a changed\n");
    } else {
        assert!(!ours);
    }
}

/// W7: a large file is compared without being read whole, and the answer is the same.
#[test]
fn w7_a_large_unchanged_file_is_recognised_and_a_changed_one_is_not() {
    let sb = Sandbox::new("g2fix4_w7");
    let pair = Pair::new(&sb);
    let big = "0123456789abcdef".repeat(1024 * 1024 + 7); // 16 MiB and a little
    pair.both(|d| {
        write(d, "big.bin", &big);
        commit_all(d, T0 + 300, "big");
        git_ok(d, &["switch", "-q", "-c", "t"]);
        write(d, "big.bin", &format!("{big}!"));
        commit_all(d, T0 + 360, "bigger");
        git_ok(d, &["switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("W7 large unchanged", &pair, "t");
    assert!(git && ours);
    let (git, ours) = switch_both("W7 large unchanged, back", &pair, "main");
    assert!(git && ours);
    // the same size, one byte different on the disk, the date put back: the content decides
    for dir in [&pair.git, &pair.native] {
        let file = dir.join("big.bin");
        let times = std::fs::metadata(&file).unwrap().modified().unwrap();
        let mut bytes = std::fs::read(&file).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        std::fs::write(&file, bytes).unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(times).unwrap();
    }
    let (git, ours) = switch_both("W7 large edited", &pair, "t");
    assert_eq!(git, ours, "git {git}, ours {ours}");
}

/// M4 (Windows): a path longer than Windows allows is refused before anything is written, unless `core.longpaths`.
#[cfg(windows)]
#[test]
fn m4_a_path_windows_cannot_hold_is_refused_before_anything_is_written() {
    let sb = Sandbox::new("g2fix4_m4");
    let pair = Pair::new(&sb);
    let long = format!("{0}/{0}/{0}/{0}/{0}/{0}/file.txt", "n".repeat(60));
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "t", "main"]);
        write(d, &long, "deep\n");
        git_ok(d, &["-c", "core.longpaths=true", "add", "-A"]);
        git_dated_ok(d, T0 + 500, &["commit", "-q", "-m", "deep"]);
        git_ok(d, &["-c", "core.longpaths=true", "switch", "-q", "main"]);
    });
    let (git, ours) = switch_both("M4 long path", &pair, "t");
    assert!(!git, "Git for Windows refuses a path this long without core.longpaths");
    assert!(!ours, "so does this engine");
    let error = switch_branch(&native(), &pair.location(), "t", &Cancel::new()).expect_err("refused");
    assert!(format!("{error:#}").contains("too long"), "{error:#}");
    assert!(!pair.native.join("nnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnnn").exists());
    // with the setting on, Git switches and so does this engine (when Windows takes such paths at all)
    pair.both(|d| git_ok(d, &["config", "core.longpaths", "true"]));
    let (git, ours) = switch_both("M4 long path, core.longpaths", &pair, "t");
    assert_eq!(git, ours, "git {git}, ours {ours}");
}

/// M2: the locks and record of a switch that was killed are recognised by the next try, which finishes the switch;
/// locks that belong to somebody else are never removed.
#[test]
fn m2_a_killed_switch_is_recognised_and_finished() {
    use sgd_core::native_write::set_failpoint;
    let sb = Sandbox::new("g2fix4_m2");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    // the process that wrote the record is gone
    let dead = {
        let mut child = std::process::Command::new(super::common::git_executable())
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let id = child.id();
        child.wait().unwrap();
        id
    };
    let git_dir = git_dir(&pair.native);
    git_ok(&pair.git, &["switch", "-q", "edit"]);
    // a first try that stops half way leaves the record
    set_failpoint(Some(Box::new(|name| (name == "worktree:index").then_some(false))));
    let first = switch_branch(&native(), &pair.location(), "edit", &Cancel::new());
    set_failpoint(None);
    assert!(is_partial(&first.expect_err("stops")));
    let record = std::fs::read_to_string(git_dir.join("sgd-written")).expect("the record");
    assert!(record.contains("owner "), "the record names its owner: {record}");
    // the locks of a killed process, made before the record was last saved
    std::fs::write(git_dir.join("HEAD.lock"), "").unwrap();
    std::fs::write(git_dir.join("index.lock"), "").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    let rewritten: String = record
        .lines()
        .map(|line| if line.starts_with("owner ") { format!("owner {dead}") } else { line.to_string() })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(git_dir.join("sgd-written"), rewritten).unwrap();
    write(&pair.native, &format!(".sgd-write-{dead}-3.tmp"), "half a file");
    switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect("the next try finishes the switch");
    assert_same("m2 finished", &pair);
    assert!(lock_files(&pair.native).is_empty(), "no lock is left");
    assert!(!worktree_files(&pair.native).contains(".sgd-write-"), "no temporary file is left");
}

#[test]
fn m2_locks_of_a_live_or_unknown_owner_are_never_removed() {
    let sb = Sandbox::new("g2fix4_m2b");
    let pair = Pair::new(&sb);
    add_edit_branch(&pair);
    let git_dir = git_dir(&pair.native);
    // no record: somebody else's locks
    std::fs::write(git_dir.join("HEAD.lock"), "").unwrap();
    std::fs::write(git_dir.join("index.lock"), "").unwrap();
    let before = snapshot(&pair.native);
    let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err("refused");
    assert!(is_lock(&error), "{error:#}");
    let text = format!("{error:#}");
    assert!(text.contains("HEAD.lock and index.lock"), "both locks are named: {text}");
    assert!(git_dir.join("HEAD.lock").exists() && git_dir.join("index.lock").exists());
    assert_eq!(snapshot(&pair.native), before);
    // a record of a process that is alive: its locks stay too
    std::fs::write(git_dir.join("sgd-written"), format!("sgd-written 1\nowner {}\n", live_pid())).unwrap();
    let error = switch_branch(&native(), &pair.location(), "edit", &Cancel::new()).expect_err("refused");
    assert!(is_lock(&error), "{error:#}");
    assert!(git_dir.join("HEAD.lock").exists() && git_dir.join("index.lock").exists());
    let _ = std::fs::remove_file(git_dir.join("sgd-written"));
}

/// The id of a process that stays alive for the test (this one's parent would do, but may be gone).
fn live_pid() -> u32 {
    use std::sync::OnceLock;
    static CHILD: OnceLock<u32> = OnceLock::new();
    *CHILD.get_or_init(|| {
        #[cfg(windows)]
        let child = std::process::Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn();
        #[cfg(not(windows))]
        let child = std::process::Command::new("sleep").arg("60").spawn();
        child.expect("a child that stays").id()
    })
}

/// W7: the guard proves a large file unchanged without holding it in memory. The private memory of the process is
/// sampled while a switch removes a 400 MiB file whose stat differs from the index (so its content must be read); the
/// growth must stay far below the file's size. Windows only (it reads the process's private bytes); run alone:
/// `--ignored w7_memory --test-threads=1`.
#[cfg(windows)]
#[test]
#[ignore = "a memory measurement: run alone"]
fn w7_memory_a_large_file_is_proved_unchanged_without_being_held_whole() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    fn private_bytes() -> usize {
        #[repr(C)]
        struct Counters {
            size: u32,
            page_faults: u32,
            peak_working_set: usize,
            working_set: usize,
            peak_paged: usize,
            paged: usize,
            peak_nonpaged: usize,
            nonpaged: usize,
            pagefile: usize,
            peak_pagefile: usize,
            private: usize,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn K32GetProcessMemoryInfo(process: *mut std::ffi::c_void, counters: *mut Counters, size: u32) -> i32;
        }
        let mut counters = Counters {
            size: std::mem::size_of::<Counters>() as u32,
            page_faults: 0,
            peak_working_set: 0,
            working_set: 0,
            peak_paged: 0,
            paged: 0,
            peak_nonpaged: 0,
            nonpaged: 0,
            pagefile: 0,
            peak_pagefile: 0,
            private: 0,
        };
        // SAFETY: a plain query of this process with a correctly sized structure.
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.size) };
        counters.private
    }
    let sb = Sandbox::new("g2fix4_w7_memory");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["switch", "-q", "-c", "t", "main"]);
        git_ok(d, &["switch", "-q", "main"]);
    });
    let d = &pair.native;
    {
        let chunk = "0123456789abcdef".repeat(64 * 1024);
        let mut file = std::fs::File::create(d.join("huge.bin")).unwrap();
        for _ in 0..400 {
            std::io::Write::write_all(&mut file, chunk.as_bytes()).unwrap();
        }
    }
    commit_all(d, T0 + 300, "huge");
    git_ok(d, &["switch", "-q", "-c", "gone", "other"]);
    git_ok(d, &["switch", "-q", "main"]);
    // `gone` has no huge.bin: switching main -> gone removes it
    let file = std::fs::File::options().write(true).open(d.join("huge.bin")).unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(120)).unwrap();
    drop(file);
    let baseline = private_bytes();
    let peak = std::sync::Arc::new(AtomicUsize::new(baseline));
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let sampler = {
        let (peak, stop) = (peak.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                peak.fetch_max(private_bytes(), Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        })
    };
    let result = switch_branch(&native(), &pair.location(), "gone", &Cancel::new());
    stop.store(true, Ordering::Relaxed);
    sampler.join().unwrap();
    result.expect("the switch");
    let growth = peak.load(Ordering::Relaxed).saturating_sub(baseline);
    evidence("g2fix4 W7 memory", format!("growth {} MiB for a 400 MiB file", growth / (1024 * 1024)));
    assert!(growth < 150 * 1024 * 1024, "the guard held the file in memory: {} MiB", growth / (1024 * 1024));
}
