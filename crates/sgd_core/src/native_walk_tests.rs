//! The status by our own walk (`native::walk_for_all`) beside libgit2's scan of the whole folder, which it replaced: the same
//! answer to the byte, on random checkouts. And beside Git's status. (`tests/native_status_random.rs`
//! compares the status after each of many steps with Git's.)
//!
//! `SGD_SEEDS=2000` runs that many checkouts (from `SGD_FIRST_SEED`, else 0), `SGD_SEED=17` only that one and prints both answers.

use crate::index_tests::common::{self, Sandbox, run, run_input};
use crate::native::{DESCRIBED, FULL_SCAN_ONLY, FULL_SCANS, read_shown_status, read_status_stoppable};
use crate::native_rows::TREES_READ;
use crate::object_id::Format;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, SystemTime};

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((mixed ^ (mixed >> 31)) % limit as u64) as usize
    }
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    fn pick<'a>(&mut self, from: &'a [String]) -> &'a str {
        &from[self.below(from.len())]
    }
}

const FOLDERS: [&str; 9] = ["", "a/", "a/b/", "a/b/c/", "ign/", "ign/in/", "lib/", "größe/", "x y/"];

/// Answers of one checkout: libgit2's scan and the walk, or why there is none. One difference is left out: a file whose
/// attributes cannot be read is named as unread by the scan, and with another executable bit or type it is changed to the walk,
/// as it is to Git.
fn both(repo: &Path) -> (String, String, usize) {
    let git = common::native([]);
    let location = git.open(repo).unwrap();
    let read = |old: bool| {
        FULL_SCAN_ONLY.set(old);
        let answer = read_status_stoppable(&git, &location, &|| false);
        FULL_SCAN_ONLY.set(false);
        answer.map_err(|decline| format!("refused: {decline}"))
    };
    let mut old = read(true);
    let before = FULL_SCANS.get();
    let mut new = read(false);
    let scans = FULL_SCANS.get() - before;
    if let (Ok(old), Ok(new)) = (&mut old, &mut new) {
        old.unread.retain(|unread| {
            let path = &unread.path;
            let row =
                new.changes.iter().position(|change| change.path == *path && matches!(change.worktree_code, 'M' | 'T'));
            let Some(row) = row.filter(|_| !new.unread.iter().any(|unread| unread.path == *path)) else { return true };
            let git = run(repo, &["diff-files", "--", path]);
            // (":100644 100755 ...")
            let mut modes = git.trim_start_matches(':').split(' ');
            let other = modes.next() != modes.next();
            if other {
                new.changes.remove(row);
            }
            !other
        });
    }
    let shown = |answer| match answer {
        Ok(status) => format!("{status:#?}"),
        Err(reason) => reason,
    };
    (shown(old), shown(new), scans)
}

/// Makes the checkout of this seed and returns what was done to it.
fn make(sandbox: &Sandbox, repo: &Path, random: &mut Random) -> Vec<String> {
    let mut done = Vec::new();
    for (key, value, share) in [
        ("core.trustctime", "false", 5),
        ("core.checkstat", "minimal", 5),
        ("core.filemode", "false", 5),
        ("core.ignorecase", "true", 5),
        ("core.symlinks", "false", 8),
        ("core.autocrlf", "input", 6),
        ("status.renames", "false", 6),
        ("core.untrackedcache", "true", 8),
    ] {
        if random.one_in(share) {
            run(repo, &["config", key, value]);
            done.push(format!("{key}={value}"));
        }
    }
    let mut files: Vec<String> = Vec::new();
    for n in 0..5 + random.below(30) {
        let path =
            format!("{}f{n}{}", FOLDERS[random.below(FOLDERS.len())], [".txt", ".log", ".bin", ""][random.below(4)]);
        sandbox.write(repo, &path, &format!("{n}\n").repeat(random.below(5)));
        files.push(path);
    }
    if random.one_in(2) {
        sandbox.write(repo, ".gitignore", "*.log\nign/\n!keep.log\n");
        files.push(".gitignore".into());
    }
    if random.one_in(3) {
        sandbox.write(repo, ".gitattributes", "*.txt text\n*.bin -text\n");
        files.push(".gitattributes".into());
    }
    #[cfg(unix)]
    if random.one_in(2) {
        std::fs::create_dir_all(repo.join("a")).unwrap();
        std::os::unix::fs::symlink("f0", repo.join("a/link")).unwrap();
        files.push("a/link".into());
    }
    run(repo, &["add", "-A", "-f"]);
    run(repo, &["commit", "--quiet", "-m", "one"]);
    if random.one_in(4) {
        let inner = repo.join("sub");
        std::fs::create_dir_all(&inner).unwrap();
        run(&inner, &["init", "--quiet", "--initial-branch=main"]);
        sandbox.write(&inner, "in.txt", "in\n");
        sandbox.commit(&inner, "inner");
        run(repo, &["add", "sub"]);
        run(repo, &["commit", "--quiet", "-m", "sub"]);
        done.push("submodule".into());
        match random.below(4) {
            0 => drop(sandbox.write(&inner, "in.txt", "IN\n")),
            1 => drop(sandbox.commit(&inner, "moved on")),
            2 => std::fs::remove_dir_all(&inner).unwrap(),
            _ => {}
        }
    }
    if random.one_in(8) {
        run(repo, &["sparse-checkout", "set", "--no-cone", "/*", "!/lib/", "!/a/b/"]);
        done.push("sparse".into());
    }
    // the index a while ago (nothing is racy), or as the machine left it
    let settled = random.one_in(2);
    if settled {
        let whole = random.one_in(2);
        let past = SystemTime::now() - Duration::from_secs(5000);
        let past = if whole {
            let since = past.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
            SystemTime::UNIX_EPOCH + Duration::from_secs(since)
        } else {
            past
        };
        for path in &files {
            let file = repo.join(path);
            if file.symlink_metadata().is_ok_and(|found| found.is_file()) {
                std::fs::File::options().write(true).open(file).unwrap().set_modified(past).unwrap();
            }
        }
        let _ = common::command().current_dir(repo).args(["update-index", "-q", "--refresh"]).output().unwrap();
        done.push(format!("settled, whole seconds {whole}"));
    }
    for _ in 0..random.below(9) {
        let path = random.pick(&files).to_string();
        let file = repo.join(&path);
        let there = file.symlink_metadata().ok();
        let is_file = there.as_ref().is_some_and(|found| found.is_file());
        let what = random.below(25);
        match what {
            0 if is_file => {
                // the same size, and mostly the same second
                let old = std::fs::read(&file).unwrap();
                let time = there.unwrap().modified().unwrap();
                std::fs::write(&file, vec![b'x'; old.len()]).unwrap();
                let shift = Duration::from_nanos([0, 1, 1_000_000_000][random.below(3)]);
                std::fs::File::options().write(true).open(&file).unwrap().set_modified(time + shift).unwrap();
            }
            1 if is_file => std::fs::write(&file, "another size, longer than all\n").unwrap(),
            2 if is_file => {
                // touched
                std::fs::File::options().write(true).open(&file).unwrap().set_modified(SystemTime::now()).unwrap();
            }
            3 | 4 => drop(std::fs::remove_file(&file)),
            5 => drop(std::fs::remove_dir_all(repo.join("a/b"))),
            6 if is_file => {
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir(&file).unwrap();
                if random.one_in(2) {
                    std::fs::write(file.join("inside.txt"), "in\n").unwrap();
                }
            }
            #[cfg(unix)]
            7 if is_file => {
                std::fs::remove_file(&file).unwrap();
                std::os::unix::fs::symlink(["f1", "/", "nowhere"][random.below(3)], &file).unwrap();
            }
            #[cfg(unix)]
            // (Git itself waits without end when a rule file is a FIFO)
            8 if is_file && !path.starts_with(".git") => {
                std::fs::remove_file(&file).unwrap();
                assert!(std::process::Command::new("mkfifo").arg(&file).status().unwrap().success());
            }
            #[cfg(unix)]
            9 if is_file => {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(
                    &file,
                    std::fs::Permissions::from_mode([0o755, 0o644, 0o654][random.below(3)]),
                )
                .unwrap();
            }
            #[cfg(unix)]
            10 if repo.join("a").symlink_metadata().is_ok_and(|found| found.is_dir()) => {
                // a folder replaced by a link to where it went, or by a file
                std::fs::rename(repo.join("a"), repo.join("moved")).unwrap();
                match random.one_in(2) {
                    true => std::os::unix::fs::symlink("moved", repo.join("a")).unwrap(),
                    false => std::fs::write(repo.join("a"), "a file now\n").unwrap(),
                }
            }
            // (`a` can be a file or a link by now)
            11 if repo.join("a").symlink_metadata().is_ok_and(|found| found.is_dir()) => {
                drop(sandbox.write(repo, &format!("{}new{}", FOLDERS[random.below(9)], random.below(9)), "new\n"))
            }
            12 => {
                sandbox.write(repo, &format!("staged{}.txt", random.below(9)), "staged\n");
                let _ = common::command().current_dir(repo).args(["add", "."]).output().unwrap();
            }
            13 => {
                let _ = common::command().current_dir(repo).args(["rm", "-q", "--cached", "--", &path]).output();
            }
            14..=16 => {
                let flag = ["--assume-unchanged", "--skip-worktree", "--chmod=+x"][what - 14];
                let _ = common::command().current_dir(repo).args(["update-index", flag, "--", &path]).output();
            }
            17 => {
                sandbox.write(repo, "intent.txt", "intent\n");
                let _ = common::command().current_dir(repo).args(["add", "-N", "intent.txt"]).output();
            }
            18 => {
                // unmerged, with some of the stages
                let id = run_input(repo, "stage\n", &["hash-object", "-w", "--stdin"]);
                let mut lines = format!("0 {} 0\t{path}\n", "0".repeat(id.trim().len()));
                for stage in 1..=3 {
                    if !random.one_in(3) {
                        lines += &format!("100644 {} {stage}\t{path}\n", id.trim());
                    }
                }
                run_input(repo, &lines, &["update-index", "--index-info"]);
            }
            19 => {
                let nested = repo.join(["a/nested", "nested", "lib"][random.below(3)]);
                if std::fs::create_dir_all(&nested).is_ok() && !nested.join(".git").exists() {
                    run(&nested, &["init", "--quiet"]);
                }
            }
            20 if is_file => {
                // another spelling of the name
                let name = file.file_name().unwrap().to_str().unwrap().to_uppercase();
                std::fs::rename(&file, file.with_file_name(name)).unwrap();
            }
            21 => {
                let _ = common::command().current_dir(repo).args(["update-index", "--force-untracked-cache"]).output();
            }
            22 if is_file => {
                let to = format!("{}renamed{}", FOLDERS[random.below(9)], random.below(9));
                std::fs::create_dir_all(repo.join(&to).parent().unwrap()).ok();
                let _ = common::command().current_dir(repo).args(["mv", "-k", "--", &path, &to]).output();
            }
            23 if is_file => {
                // a second tracked name that differs only in capitals
                let name = file.file_name().unwrap().to_str().unwrap().to_uppercase();
                let other = file.with_file_name(name);
                if std::fs::write(&other, "other\n").is_ok() {
                    let add = ["-c", "core.ignorecase=false", "add", "-f", "--"];
                    let _ = common::command().current_dir(repo).args(add).arg(&other).output();
                }
            }
            _ => drop(std::fs::remove_dir_all(repo.join("lib"))),
        }
        done.push(format!("{what} {path}"));
    }
    if random.one_in(3) {
        // the index as old as a file: Git reads the file again
        let index = repo.join(".git/index");
        let time = files.iter().filter_map(|path| repo.join(path).symlink_metadata().ok()?.modified().ok()).max();
        if let Some(time) = time {
            std::fs::File::options().write(true).open(index).unwrap().set_modified(time).unwrap();
            done.push("racy".into());
        }
    }
    #[cfg(unix)]
    if random.one_in(12) && repo.join("lib").symlink_metadata().is_ok_and(|found| found.is_dir()) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(repo.join("lib"), std::fs::Permissions::from_mode(0o000)).unwrap();
        done.push("lib cannot be read".into());
    }
    done
}

#[test]
fn the_walk_and_libgit2s_scan_give_the_same_status() {
    crate::network_stage::in_own_process("native_walk_tests::the_walk_and_libgit2s_scan_give_the_same_status", || {
        let number = |name: &str| std::env::var(name).ok().and_then(|text| text.parse::<u64>().ok());
        let one = number("SGD_SEED");
        let first = number("SGD_FIRST_SEED").unwrap_or(0);
        let seeds = one.map_or_else(|| first..first + number("SGD_SEEDS").unwrap_or(120), |seed| seed..seed + 1);
        let count = seeds.end - seeds.start;
        let (mut wrong, mut full, mut refused, mut rows) = (Vec::new(), 0, 0, 0);
        for seed in seeds {
            let sandbox = Sandbox::new("walk_status");
            let repo = sandbox.init("repo");
            let done = make(&sandbox, &repo, &mut Random(seed));
            let (old, new, scans) = both(&repo);
            full += scans;
            refused += usize::from(old.starts_with("refused"));
            rows += old.matches("Change {").count();
            if one.is_some() {
                println!("{done:#?}\nold {old}\nnew {new}\n{}", run(&repo, &["status", "--porcelain=v2"]));
            }
            #[cfg(unix)]
            if repo.join("lib").symlink_metadata().is_ok_and(|found| found.is_dir()) {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(repo.join("lib"), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            if old != new {
                println!("DIFFERENT|{seed}|{done:?}\n{}", difference(&old, &new));
                wrong.push(format!("seed {seed}: {done:?}\n{}", difference(&old, &new)));
            }
        }
        println!("EVIDENCE|{count} checkouts, {rows} rows, {full} scanned by libgit2 after all, {refused} refused");
        assert!(wrong.is_empty(), "{} of {count}:\n{}", wrong.len(), wrong[..wrong.len().min(8)].join("\n"));
        assert!(one.is_some() || (rows as u64 > count && (full as u64) < count / 2), "the walk is hardly used");
    });
}

/// A folder of its own in the checkout, before `make`: files that are converted, and in some checkouts more files than
/// libgit2 is asked about one by one.
fn make_before(sandbox: &Sandbox, repo: &Path, random: &mut Random) -> usize {
    sandbox.write(repo, "more/.gitattributes", "*.id ident\n*.crlf text eol=crlf\n*.lf text eol=lf\n");
    for n in 0..6 {
        sandbox.write(repo, &format!("more/{n}.id"), &format!("$Id$\n{n}\n"));
        sandbox.write(repo, &format!("more/{n}.crlf"), &format!("one\r\n{n}\r\n"));
        sandbox.write(repo, &format!("more/{n}.lf"), &format!("one\n{n}\n"));
    }
    let many = if random.one_in(12) { 1100 } else { 0 };
    for n in 0..many {
        sandbox.write(repo, &format!("many/{}/f{n}", n % 7), &format!("{n}\n"));
    }
    many
}

/// Changes to these files after `make`, and the settings about submodules.
fn make_after(repo: &Path, random: &mut Random, many: usize) -> Vec<String> {
    let mut done = Vec::new();
    for _ in 0..random.below(4) {
        let n = random.below(6);
        let (name, texts) = match random.below(3) {
            0 => ("id", [format!("$Id: other $\n{n}\n"), format!("$Id$\n{n}\n"), "$Id$\nnew\n".to_string()]),
            1 => ("crlf", [format!("one\n{n}\n"), format!("one\r\n{n}\n"), "one\r\nnew\r\n".to_string()]),
            _ => ("lf", [format!("one\r\n{n}\r\n"), format!("one\n{n}\n"), "one\nnew\n".to_string()]),
        };
        let text = &texts[random.below(3)];
        let file = repo.join(format!("more/{n}.{name}"));
        if file.is_file() {
            std::fs::write(&file, text).unwrap();
            done.push(format!("more/{n}.{name} is {text:?}"));
        }
    }
    let file = |n: usize| repo.join(format!("many/{}/f{n}", n % 7));
    if many > 0 {
        let what = random.below(8);
        done.push(format!("{many} files: {what}"));
        let git = |args: &[&str]| drop(common::command().current_dir(repo).args(args).output().unwrap());
        for n in 0..many {
            match what {
                0 => std::fs::remove_file(file(n)).unwrap(),
                1 | 2 | 5 => std::fs::write(file(n), format!("changed {n}\n")).unwrap(),
                #[cfg(unix)]
                7 => {
                    std::fs::remove_file(file(n)).unwrap();
                    std::os::unix::fs::symlink("nowhere", file(n)).unwrap();
                }
                #[cfg(unix)]
                3 | 4 => {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(file(n), std::fs::Permissions::from_mode(0o755)).unwrap();
                    if what == 4 && n % 2 == 0 {
                        std::fs::write(file(n), format!("changed {n}\n")).unwrap();
                    }
                }
                _ => {}
            }
        }
        match what {
            2 | 5 => git(&["add", "many"]),
            6 => git(&["mv", "-k", "many", "moved_many"]),
            _ => {}
        }
        if what == 5 {
            // staged, and then something else in the folder
            for n in (0..many).step_by(3) {
                std::fs::remove_file(file(n)).unwrap();
                std::fs::write(file(n + 1), "changed again\n").unwrap();
            }
        }
    }
    if random.one_in(4) {
        let value = ["all", "dirty", "untracked", "none"][random.below(4)];
        let key = ["submodule.sub.ignore", "diff.ignoreSubmodules"][random.below(2)];
        run(repo, &["config", key, value]);
        done.push(format!("{key}={value}"));
    }
    done
}

/// The rows by their path. A path that is named as unread has none in either answer; the reasons are ours alone.
fn rows_beside(
    status: &crate::RepositoryStatus,
    unread: &BTreeSet<&str>,
    other: &BTreeSet<String>,
) -> BTreeSet<String> {
    let is_unread = |path: &str| {
        unread.contains(path) || unread.contains(path.trim_end_matches('/')) || other.contains(&path.to_lowercase())
    };
    let changes = status.changes.iter();
    changes
        .filter(|change| !is_unread(&change.path) && !change.old_path.as_deref().is_some_and(is_unread))
        .map(|change| format!("{change:?}"))
        .collect()
}

/// The same checkouts as above and more, against Git itself. Not compared is a file that was written again in the second it was
/// staged in, to the same size and with its old time (Git compares whole seconds and misses it). And a deleted file with the
/// content that an unmerged one has now, or nearly: Git pairs the two as a rename and then does not say that the file is deleted
/// (it has no row, or only the staged half of one). To us it is deleted, as it is to `git status --no-renames`.
/// Of seeds 0 to 1199, 72 are refused by name and so not compared: 60 for a folder without permission, 12 for a `.gitignore`
/// that is a folder (8) or a link (4).
#[test]
fn the_walk_and_git_give_the_same_status() {
    crate::network_stage::in_own_process("native_walk_tests::the_walk_and_git_give_the_same_status", || {
        let number = |name: &str| std::env::var(name).ok().and_then(|text| text.parse::<u64>().ok());
        let one = number("SGD_SEED");
        let first = number("SGD_FIRST_SEED").unwrap_or(0);
        let seeds = one.map_or_else(|| first..first + number("SGD_SEEDS").unwrap_or(120), |seed| seed..seed + 1);
        let count = seeds.end - seeds.start;
        let (mut wrong, mut full, mut seen, mut left_out) = (Vec::new(), 0, 0, 0);
        let mut trees = (0, 0);
        let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
        for seed in seeds {
            let sandbox = Sandbox::new("walk_status_git");
            let repo = sandbox.init("repo");
            let mut random = Random(seed ^ 0x6769_7400);
            let many = make_before(&sandbox, &repo, &mut random);
            let mut done = make(&sandbox, &repo, &mut random);
            done.extend(make_after(&repo, &mut random, many));
            let engine = common::native([]);
            let location = engine.open(&repo).unwrap();
            let (before, read) = (FULL_SCANS.get(), TREES_READ.get());
            let ours = read_status_stoppable(&engine, &location, &|| false);
            full += FULL_SCANS.get() - before;
            trees.0 += TREES_READ.get() - read;
            // (the one that is shown, which skips what the index remembers, says the same)
            let read = TREES_READ.get();
            let shown = read_shown_status(&engine, &location, &|| false);
            trees.1 += TREES_READ.get() - read;
            let text = |answer: &Result<crate::RepositoryStatus, crate::errors::Decline>| match answer {
                Ok(status) => format!("{status:?}"),
                Err(decline) => decline.reason().to_string(),
            };
            assert_eq!(text(&shown), text(&ours), "seed {seed}: {done:?}");
            // (Git last: it may write the index anew)
            let theirs = common::oracle::status_changes(&repo)
                .map(|changes| crate::RepositoryStatus { changes, ..Default::default() });
            #[cfg(unix)]
            if repo.join("lib").symlink_metadata().is_ok_and(|found| found.is_dir()) {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(repo.join("lib"), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let (ours, theirs) = match (ours, theirs) {
                (Ok(ours), Ok(theirs)) => (ours, theirs),
                (Err(reason), _) => {
                    let reason = reason.to_string().replace(&repo.display().to_string(), "");
                    *reasons.entry(reason).or_insert(0) += 1;
                    continue;
                }
                (Ok(_), Err(error)) => panic!("seed {seed}: {done:?}: Git has no answer: {error}"),
            };
            let unread: BTreeSet<&str> = ours.unread.iter().map(|unread| unread.path.as_str()).collect();
            left_out += unread.len();
            let mut other: BTreeSet<String> = BTreeSet::new();
            // (a staged deletion that Git pairs with a file we name as unread)
            other.extend(
                theirs
                    .changes
                    .iter()
                    .filter(|change| unread.contains(change.path.as_str()))
                    .filter_map(|change| Some(change.old_path.as_ref()?.to_lowercase())),
            );
            let (mut mine, mut gits) = (rows_beside(&ours, &unread, &other), rows_beside(&theirs, &unread, &other));
            seen += gits.len();
            // `make` writes "0 <path>" for such a file
            let same_second: BTreeSet<&str> = done.iter().filter_map(|step| step.strip_prefix("0 ")).collect();
            for change in &ours.changes {
                let row = format!("{change:?}");
                // (it can have been staged under another name afterwards)
                let was_written = |path: &str| same_second.contains(path);
                let was_written = was_written(&change.path) || change.old_path.as_deref().is_some_and(was_written);
                if was_written && change.worktree_code == 'M' && !gits.contains(&row) {
                    // (what is staged about the file has to be in Git's answer all the same)
                    let staged = format!("{:?}", crate::Change { worktree_code: '.', ..change.clone() });
                    if change.index_code == '.' || gits.remove(&staged) {
                        mine.remove(&row);
                    }
                }
            }
            if theirs.changes.iter().any(|change| change.is_unmerged) {
                // the deleted files that Git pairs with an unmerged one: "U<likeness>" and the deleted file's path
                let pairs = run(&repo, &["diff-files", "--name-status", "-M", "-z"]);
                let pairs: Vec<&str> = pairs.split('\0').collect();
                let is_paired = |path: &str| {
                    let likeness = |status: &str| status.strip_prefix('U').is_some_and(|rest| !rest.is_empty());
                    pairs.as_chunks::<2>().0.iter().any(|[status, of]| likeness(status) && *of == path)
                };
                let apart = run(&repo, &["status", "--no-renames", "--porcelain=v2", "--untracked-files=all", "-z"]);
                let is_deleted = |staged: char, path: &str| {
                    let (start, end) = (format!("1 {staged}D "), format!(" {path}"));
                    apart.split('\0').any(|row| row.starts_with(&start) && row.ends_with(&end))
                };
                for change in ours.changes.iter().filter(|change| change.worktree_code == 'D') {
                    let row = format!("{change:?}");
                    if gits.contains(&row) || !is_paired(&change.path) || !is_deleted(change.index_code, &change.path) {
                        continue;
                    }
                    // what is staged about the file has to be in Git's answer all the same
                    let staged = format!("{:?}", crate::Change { worktree_code: '.', ..change.clone() });
                    if change.index_code == '.' || gits.remove(&staged) {
                        mine.remove(&row);
                    }
                }
            }
            if one.is_some() {
                println!("{done:#?}\nours {ours:#?}\nGit {theirs:#?}");
            }
            if mine != gits {
                let only = |one: &BTreeSet<String>, other: &BTreeSet<String>| {
                    one.difference(other).take(3).cloned().collect::<Vec<_>>().join("\n    ")
                };
                wrong.push(format!(
                    "seed {seed}: {done:?}\n  only ours:\n    {}\n  only Git's:\n    {}",
                    only(&mine, &gits),
                    only(&gits, &mine)
                ));
            }
        }
        let refused: usize = reasons.values().sum();
        for (reason, count) in &reasons {
            println!("EVIDENCE|not compared, {count} of them: {reason}");
        }
        println!(
            "EVIDENCE|{count} checkouts, {seen} rows of Git, {full} scanned by libgit2 after all, {refused} refused, \
             {left_out} files named as unread"
        );
        assert!(wrong.is_empty(), "{} of {count}:\n{}", wrong.len(), wrong[..wrong.len().min(60)].join("\n"));
        assert!(one.is_some() || (seen as u64 > count && refused as u64 * 4 < count), "too little was compared");
        println!("trees of HEAD read: {}, and {} for the status that is shown", trees.0, trees.1);
        assert!(count < 20 || trees.1 < trees.0, "nothing was skipped: {trees:?}");
    });
}

#[cfg(unix)]
#[test]
fn a_device_and_a_pipe_are_told_from_files() {
    let is_special =
        |path: &Path| crate::native_ignore::is_special(&std::fs::symlink_metadata(path).unwrap().file_type());
    let folder = std::env::temp_dir().join(format!("sgd-special-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("file"), "").unwrap();
    std::os::unix::fs::symlink("/dev/null", folder.join("link")).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(folder.join("s")).unwrap();
    assert!(is_special(Path::new("/dev/null")) && is_special(&folder.join("s")));
    assert!(![folder.clone(), folder.join("file"), folder.join("link")].iter().any(|path| is_special(path)));
    std::fs::remove_dir_all(&folder).unwrap();
}

/// The lines only one of the two has.
fn difference(old: &str, new: &str) -> String {
    let (left, right): (BTreeSet<&str>, BTreeSet<&str>) = (old.lines().collect(), new.lines().collect());
    let only = |one: &BTreeSet<&str>, other: &BTreeSet<&str>| {
        one.difference(other).map(|line| line.trim()).take(12).collect::<Vec<_>>().join(" | ")
    };
    format!("  only libgit2's scan: {}\n  only the walk: {}", only(&left, &right), only(&right, &left))
}

/// A checkout of `count` files whose index has times on a whole second (as one written without the parts below it).
fn whole_seconds(sandbox: &Sandbox, count: usize) -> (std::path::PathBuf, SystemTime) {
    let repo = sandbox.init("repo");
    run(&repo, &["config", "core.trustctime", "false"]); // (the change time has its own nanoseconds)
    let past = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for n in 0..count {
        let file = sandbox.write(&repo, &format!("f{n}.txt"), &format!("{n:04}\n"));
        std::fs::File::options().write(true).open(file).unwrap().set_modified(past).unwrap();
    }
    run(&repo, &["add", "."]);
    run(&repo, &["commit", "--quiet", "-m", "one"]);
    (repo, past)
}

fn write_at(file: &Path, content: &str, time: SystemTime) {
    std::fs::write(file, content).unwrap();
    std::fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
}

/// The paths with a row, by libgit2's scan and by the walk (which are the same).
fn rows(repo: &Path) -> Vec<String> {
    let git = common::native([]);
    let location = git.open(repo).unwrap();
    let read = || read_status_stoppable(&git, &location, &|| false).unwrap();
    FULL_SCAN_ONLY.set(true);
    let old = read();
    FULL_SCAN_ONLY.set(false);
    let new = read();
    assert_eq!(format!("{old:#?}"), format!("{new:#?}"));
    assert!(new.unread.is_empty(), "{:?}", new.unread);
    new.changes.iter().map(|change| change.path.clone()).collect()
}

/// Git compares whole seconds and shows nothing here; libgit2, and we, read the file.
#[test]
fn a_file_written_again_in_the_same_second_to_the_same_size_is_modified() {
    crate::network_stage::in_own_process(
        "native_walk_tests::a_file_written_again_in_the_same_second_to_the_same_size_is_modified",
        || {
            let sandbox = Sandbox::new("same_second");
            for nanos in [0, 300] {
                // (with 0 the index has a time on a whole second, which is not "unknown")
                let repo = sandbox.init(&format!("repo{nanos}"));
                run(&repo, &["config", "core.trustctime", "false"]);
                let time = SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, nanos);
                write_at(&repo.join("a.txt"), "one\n", time);
                write_at(&repo.join("b.txt"), "one\n", time);
                run(&repo, &["add", "."]);
                run(&repo, &["commit", "--quiet", "-m", "one"]);
                assert!(rows(&repo).is_empty());
                let later = time + Duration::from_nanos(500);
                write_at(&repo.join("a.txt"), "two\n", later);
                write_at(&repo.join("b.txt"), "one\n", later);
                // (Git first: it writes the index anew when it has read a file)
                let git = run(&repo, &["--no-optional-locks", "status", "--porcelain=v2"]);
                assert_eq!(rows(&repo), ["a.txt"], "{nanos}: a.txt has other content, b.txt only another time");
                assert_eq!(git, "", "{nanos}: Git compares the parts below a second now, and this difference is gone");
            }
        },
    );
}

#[test]
fn a_file_that_was_read_and_is_the_same_is_not_read_again() {
    use crate::native::FILES_READ;
    use std::sync::atomic::Ordering::Relaxed;
    crate::network_stage::in_own_process(
        "native_walk_tests::a_file_that_was_read_and_is_the_same_is_not_read_again",
        || {
            let sandbox = Sandbox::new("read_once");
            let (repo, past) = whole_seconds(&sandbox, 40);
            let time = past + Duration::from_millis(7);
            for n in 0..40 {
                write_at(&repo.join(format!("f{n}.txt")), &format!("{n:04}\n"), time);
            }
            let git = common::native([]);
            let location = git.open(&repo).unwrap();
            let status = || {
                let before = FILES_READ.load(Relaxed);
                let status = read_status_stoppable(&git, &location, &|| false).unwrap();
                let rows: Vec<String> = status.changes.iter().map(|change| change.path.clone()).collect();
                (FILES_READ.load(Relaxed) - before, rows)
            };
            let none = Vec::<String>::new();
            // the change times are of this moment: a write in the same clock tick would not show, so nothing is kept
            assert_eq!(status(), (40, none.clone()));
            assert_eq!(status(), (40, none.clone()), "written less than two seconds ago");
            std::thread::sleep(Duration::from_millis(2300));
            assert_eq!(status(), (40, none.clone()));
            assert_eq!(status(), (0, none.clone()), "read and found the same");

            write_at(&repo.join("f1.txt"), "beef\n", time);
            write_at(&repo.join("f2.txt"), "0002\n", time);
            assert_eq!(status(), (2, vec!["f1.txt".to_string()]), "written again, with the old time and size");
            assert_eq!(status(), (2, vec!["f1.txt".to_string()]));

            // another conversion is another question
            write_at(&repo.join(".gitattributes"), "f3.txt text\n", time);
            let (read, rows) = status();
            assert_eq!((read, rows), (3, vec!["f1.txt".to_string(), ".gitattributes".to_string()]));
            // and so is another entry: the same file, staged with other content
            let id = run_input(&repo, "else\n", &["hash-object", "-w", "--stdin"]);
            let seen = run(&repo, &["ls-files", "--debug", "f4.txt"]);
            assert!(seen.contains("size: 5"), "{seen}");
            run(&repo, &["update-index", "--cacheinfo", &format!("100644,{},f4.txt", id.trim())]);
            let (_, rows) = status();
            assert_eq!(rows, ["f1.txt", "f4.txt", ".gitattributes"]);
        },
    );
}

/// A file is written again, to the same size and with its old time, between the question when it last changed and the reading, or right
/// after the reading. This status says what it read; the note it makes is of the file before, so the next one reads the file again.
#[test]
fn a_write_beside_the_reading_is_not_hidden_by_a_note() {
    use crate::native::{AT_THE_READING, FILES_READ};
    use std::sync::atomic::Ordering::Relaxed;
    crate::network_stage::in_own_process(
        "native_walk_tests::a_write_beside_the_reading_is_not_hidden_by_a_note",
        || {
            let sandbox = Sandbox::new("write_beside_reading");
            let (repo, past) = whole_seconds(&sandbox, 12);
            let time = past + Duration::from_millis(7);
            let (same, other) = ("0003\n", "beef\n");
            // (the file at first, what is written, when, whether this status lists it and whether the next one does)
            let cases = [
                (same, other, false, true, true),
                (other, same, false, false, false),
                (same, other, true, false, true),
                (other, same, true, true, false),
            ];
            for (first, then, is_over, now, next) in cases {
                let file = repo.join("f3.txt");
                write_at(&file, first, time);
                // (its times have to be old enough for a note)
                std::thread::sleep(Duration::from_millis(2300));
                let git = common::native([]);
                let location = git.open(&repo).unwrap();
                let status = || {
                    let before = FILES_READ.load(Relaxed);
                    let status = read_status_stoppable(&git, &location, &|| false).unwrap();
                    assert_eq!(status.unread, []);
                    let rows: Vec<String> = status.changes.iter().map(|change| change.path.clone()).collect();
                    (FILES_READ.load(Relaxed) - before, !rows.is_empty())
                };
                let what = format!("{first:?}, then {then:?}, after the reading: {is_over}");
                AT_THE_READING.set(Some(Box::new(move |path, over| {
                    if over == is_over && path.ends_with("f3.txt") {
                        write_at(path, then, time);
                    }
                })));
                assert_eq!(status(), (1, now), "{what}");
                AT_THE_READING.set(None);
                assert_eq!(status(), (1, next), "{what}: the next one");
            }
        },
    );
}

/// Another program has the file open. What it wrote is seen at the latest when it closes the file (Windows moves the times of a file
/// then), whatever was read meanwhile. One that it shares with nobody (only Windows has that) is named as unread, and read when it is
/// free again.
#[test]
fn a_file_that_another_program_holds_open_is_read_again_when_it_is_closed() {
    use std::io::{Seek, Write};
    crate::network_stage::in_own_process(
        "native_walk_tests::a_file_that_another_program_holds_open_is_read_again_when_it_is_closed",
        || {
            let sandbox = Sandbox::new("held_open");
            let (repo, past) = whole_seconds(&sandbox, 12);
            let time = past + Duration::from_millis(7);
            let file = repo.join("f3.txt");
            write_at(&file, "0003\n", time);
            std::thread::sleep(Duration::from_millis(2300));
            let git = common::native([]);
            let location = git.open(&repo).unwrap();
            let status = || {
                let status = read_status_stoppable(&git, &location, &|| false).unwrap();
                let rows: Vec<String> = status.changes.iter().map(|change| change.path.clone()).collect();
                (rows, status.unread.iter().map(|unread| unread.path.clone()).collect::<Vec<_>>())
            };
            let (none, it) = (Vec::<String>::new(), vec!["f3.txt".to_string()]);
            let hold = || std::fs::File::options().write(true).open(&file).unwrap();

            let mut held = hold();
            assert_eq!(status(), (none.clone(), none.clone()), "held, and the same");
            held.write_all(b"beef\n").unwrap();
            held.set_modified(time).unwrap();
            drop(held);
            assert_eq!(status(), (it.clone(), none.clone()), "written and closed");

            let mut held = hold();
            held.write_all(b"0003\n").unwrap();
            held.rewind().unwrap();
            held.write_all(b"dead\n").unwrap();
            assert_eq!(status(), (it.clone(), none.clone()), "written and still held");
            held.rewind().unwrap();
            held.write_all(b"0003\n").unwrap();
            held.set_modified(time).unwrap();
            drop(held);
            assert_eq!(status(), (none.clone(), none.clone()), "written back and closed");

            #[cfg(windows)]
            for (text, rows) in [("0003\n", &none), ("beef\n", &it)] {
                use std::os::windows::fs::OpenOptionsExt;
                write_at(&file, text, time);
                std::thread::sleep(Duration::from_millis(2300));
                let held = std::fs::File::options().read(true).share_mode(0).open(&file).unwrap();
                let git = common::native([]);
                let location = git.open(&repo).unwrap();
                let one = read_status_stoppable(&git, &location, &|| false).unwrap();
                let unread: Vec<_> = one.unread.iter().map(|unread| unread.path.as_str()).collect();
                assert_eq!((one.changes.len(), unread), (0, vec!["f3.txt"]), "{text:?}: shared with nobody");
                drop(held);
                assert_eq!(status(), (rows.clone(), none.clone()), "{text:?}: free again");
            }
        },
    );
}

/// The answer may be of before or of after a change, but never says two things of one file.
#[test]
fn files_that_come_and_go_during_the_walk_have_one_row_at_most() {
    crate::network_stage::in_own_process(
        "native_walk_tests::files_that_come_and_go_during_the_walk_have_one_row_at_most",
        || {
            let sandbox = Sandbox::new("come_and_go");
            let (repo, _) = whole_seconds(&sandbox, 600);
            let git = common::native([]);
            let location = git.open(&repo).unwrap();
            let done = std::sync::atomic::AtomicBool::new(false);
            let (mut answers, mut gone) = (0, 0);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let mut n = 0;
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        let file = repo.join(format!("f{}.txt", n % 7 * 80));
                        let away = repo.join(format!("away{}", n % 7));
                        let _ = std::fs::rename(&file, &away);
                        let _ = std::fs::rename(&away, &file);
                        n += 1;
                    }
                });
                for _ in 0..150 {
                    let Ok(status) = read_status_stoppable(&git, &location, &|| false) else { continue };
                    answers += 1;
                    let paths: Vec<&str> = status.changes.iter().map(|change| change.path.as_str()).collect();
                    let once: BTreeSet<&str> = paths.iter().copied().collect();
                    if once.len() != paths.len() {
                        done.store(true, std::sync::atomic::Ordering::Relaxed);
                        panic!("two rows for one file: {paths:?}");
                    }
                    // (a file that never moves is always there)
                    let moved =
                        |path: &str| path.starts_with("away") || (0..7).any(|n| path == format!("f{}.txt", n * 80));
                    if let Some(path) = paths.iter().find(|path| !moved(path)) {
                        done.store(true, std::sync::atomic::Ordering::Relaxed);
                        panic!("{path} never changed");
                    }
                    gone += usize::from(!paths.is_empty());
                }
                done.store(true, std::sync::atomic::Ordering::Relaxed);
            });
            assert!(answers > 100, "{answers} answers");
            println!("EVIDENCE|{answers} answers, {gone} with rows");
        },
    );
}

/// On macOS a folder can list a name with its accents in pieces while the index has them in one, and the disk finds the file
/// under both. Git looks for the name of the index, and takes the names of the folder as they are, or in one piece with
/// `core.precomposeunicode`. (Here the folder is made to answer so; `tests/native_status_shapes.rs` is the twin on such a disk.)
#[cfg(unix)]
#[test]
fn a_name_that_is_listed_in_another_spelling_is_there() {
    use crate::same_names::AS_A_MAC;
    use std::os::unix::fs::{PermissionsExt, symlink};
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    crate::network_stage::in_own_process(
        "native_walk_tests::a_name_that_is_listed_in_another_spelling_is_there",
        || {
            let sandbox = Sandbox::new("walk_spelling");
            let repo = sandbox.init("repo");
            for name in [
                "same\u{e9}.txt",
                "touch\u{e9}.txt",
                "edit\u{e9}.txt",
                "mode\u{e9}.txt",
                "gone\u{e9}.txt",
                "type\u{e9}.txt",
            ] {
                sandbox.write(&repo, name, "one\n");
                sandbox.write(&repo, &format!("in/{name}"), "one\n");
            }
            symlink("one", repo.join("link\u{e9}.ln")).unwrap();
            // (this disk tells the spellings apart: these are two files, and stay two)
            sandbox.write(&repo, "two\u{e9}.txt", "one\n");
            sandbox.write(&repo, "twoe\u{301}.txt", "other\n");
            symlink("one", repo.join("other\u{e9}.ln")).unwrap();
            symlink("one", repo.join("plain\u{e9}.ln")).unwrap();
            let submodules = ["same.\u{e9}", "moved.\u{e9}"];
            for name in submodules {
                let inside = sandbox.init(&format!("repo/{name}"));
                run(&inside, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
                for (key, value) in [("path", name), ("url", "./none")] {
                    run(&repo, &["config", "-f", ".gitmodules", &format!("submodule.{name}.{key}"), value]);
                }
            }
            run(&repo, &["add", "."]);
            run(&repo, &["commit", "--quiet", "-m", "one"]);
            AS_A_MAC.set(true);
            let git = common::native([]);
            let location = git.open(&repo).unwrap();
            let clean = crate::native::tracked_status(&git, &location).unwrap();
            assert!(clean.changes.is_empty() && clean.unread.is_empty(), "{clean:?}");
            AS_A_MAC.set(false);
            let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            write_at(&repo.join("touch\u{e9}.txt"), "one\n", old);
            write_at(&repo.join("in/touch\u{e9}.txt"), "one\n", old);
            write_at(&repo.join("edit\u{e9}.txt"), "two\n", old);
            write_at(&repo.join("in/edit\u{e9}.txt"), "longer\n", old);
            for name in ["mode\u{e9}.txt", "in/mode\u{e9}.txt"] {
                std::fs::set_permissions(repo.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            for name in ["gone\u{e9}.txt", "in/gone\u{e9}.txt", "type\u{e9}.txt", "other\u{e9}.ln", "plain\u{e9}.ln"] {
                std::fs::remove_file(repo.join(name)).unwrap();
            }
            symlink("one", repo.join("type\u{e9}.txt")).unwrap();
            symlink("two", repo.join("other\u{e9}.ln")).unwrap();
            run(&repo.join(submodules[1]), &["commit", "--quiet", "--allow-empty", "-m", "two"]);
            std::fs::write(repo.join("plain\u{e9}.ln"), "one").unwrap();
            sandbox.write(&repo, "staged\u{e9}.txt", "new\n");
            run(&repo, &["add", "staged\u{e9}.txt"]);
            sandbox.write(&repo, "new\u{e9}.txt", "new\n");

            let rows = || {
                let status = read_status_stoppable(&git, &location, &|| false).unwrap();
                assert!(status.unread.is_empty(), "{:?}", status.unread);
                let changes = status.changes.into_iter();
                changes.map(|change| (change.index_code, change.worktree_code, change.path)).collect::<Vec<_>>()
            };
            // (Git reads this disk as it is)
            let by_git =
                run(&repo, &["-c", "core.quotepath=false", "--no-optional-locks", "status", "--porcelain", "-uall"]);
            let by_git: Vec<_> = by_git
                .lines()
                .map(|line| {
                    let mut letters = line.chars().map(|letter| if letter == ' ' { '.' } else { letter });
                    (letters.next().unwrap(), letters.next().unwrap(), line[3..].to_string())
                })
                .collect();
            assert_eq!(rows(), by_git);
            let scans = FULL_SCANS.get();
            AS_A_MAC.set(true);
            run(&repo, &["config", "core.precomposeunicode", "true"]);
            let composed = rows();
            run(&repo, &["config", "core.precomposeunicode", "false"]);
            let in_pieces = rows();
            AS_A_MAC.set(false);
            assert_eq!(composed, by_git);
            let (untracked, tracked): (Vec<_>, Vec<_>) = in_pieces.into_iter().partition(|row| row.0 == '?');
            assert_eq!(tracked, by_git[..by_git.len() - 1], "the last one is new");
            // every file that is there, under the name the folder lists
            assert_eq!(untracked.len(), 17, "{untracked:?}");
            assert!(untracked.iter().all(|row| row.2.contains("e\u{301}")), "{untracked:?}");
            assert_eq!(FULL_SCANS.get(), scans, "our own walk answered");
        },
    );
}

/// A disk that tells the spellings apart has two files, and each is compared with its own entry, whatever the age of the index:
/// one that is as old as the files has every content read, a younger one goes by the sizes.
#[cfg(unix)]
#[test]
fn two_tracked_files_in_two_spellings_stay_two() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::two_tracked_files_in_two_spellings_stay_two";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_spelling_two");
        let repo = sandbox.init("repo");
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        for (age, time) in [
            ("older than the index", SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            ("younger than the index", SystemTime::now() + Duration::from_secs(1000)),
        ] {
            write_at(&repo.join("two\u{e9}.txt"), "one\n", time);
            write_at(&repo.join("twoe\u{301}.txt"), "other\n", time);
            run(&repo, &["add", "."]);
            run(&repo, &["commit", "--quiet", "--allow-empty", "-m", age]);
            for setting in ["true", "false"] {
                run(&repo, &["config", "core.precomposeunicode", setting]);
                AS_A_MAC.set(true);
                let status = git.status(&location).unwrap();
                AS_A_MAC.set(false);
                assert!(status.unread.is_empty(), "{:?}", status.unread);
                assert_eq!(status.changes, [], "files {age}, core.precomposeunicode {setting}");
            }
        }
    });
}

/// The other way round, the index in pieces: Git finds the tracked file by its name and compares it, and with
/// `core.precomposeunicode` the name that the folder lists is a new one. So one file has both rows.
#[cfg(unix)]
#[test]
fn a_tracked_name_in_pieces_is_there_and_its_listed_name_is_new() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_tracked_name_in_pieces_is_there_and_its_listed_name_is_new";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_spelling_pieces");
        let repo = sandbox.init("repo");
        for name in ["same-e\u{301}.txt", "edit-e\u{301}.txt"] {
            sandbox.write(&repo, name, "one\n");
        }
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "--quiet", "-m", "one"]);
        run(&repo, &["config", "core.precomposeunicode", "true"]);
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        let rows = || {
            let status = git.status(&location).unwrap();
            assert!(status.unread.is_empty(), "{:?}", status.unread);
            let rows = status.changes.into_iter().map(|row| (row.index_code, row.worktree_code, row.path));
            let mut rows: Vec<_> = rows.collect();
            rows.sort();
            rows
        };
        let row = |code: char, name: &str| (if code == '?' { '?' } else { '.' }, code, name.to_string());
        AS_A_MAC.set(true);
        let unchanged = rows();
        sandbox.write(&repo, "edit-e\u{301}.txt", "longer\n");
        sandbox.write(&repo, "new-e\u{301}.txt", "new\n");
        let edited = rows();
        AS_A_MAC.set(false);
        assert_eq!(unchanged, [row('?', "edit-\u{e9}.txt"), row('?', "same-\u{e9}.txt")]);
        assert_eq!(
            edited,
            [
                row('M', "edit-e\u{301}.txt"),
                row('?', "edit-\u{e9}.txt"),
                row('?', "new-\u{e9}.txt"),
                row('?', "same-\u{e9}.txt")
            ]
        );
    });
}

/// The same folder for a stash: with `core.precomposeunicode` the changed file is saved and put back, and a new file that is a
/// tracked one under its other name is not taken (it would be removed). `tests/native_other_spelling.rs` is the twin on macOS.
#[cfg(unix)]
#[test]
fn a_stash_takes_a_file_that_is_listed_in_another_spelling() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_stash_takes_a_file_that_is_listed_in_another_spelling";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_spelling_stash");
        let repo = sandbox.init("repo");
        let file = sandbox.write(&repo, "file\u{e9}.txt", "one\n");
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "--quiet", "-m", "one"]);
        run(&repo, &["config", "core.precomposeunicode", "true"]);
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        let stash = |untracked| git.stash(&location, None, untracked, &crate::Cancel::new());
        AS_A_MAC.set(true);
        sandbox.write(&repo, "file\u{e9}.txt", "two\n");
        sandbox.write(&repo, "new\u{e9}.txt", "new\n");
        stash(true).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");
        assert!(!repo.join("new\u{e9}.txt").exists());
        assert_eq!(run(&repo, &["show", "stash@{0}:file\u{e9}.txt"]), "two\n");
        assert_eq!(run(&repo, &["show", "stash@{0}^3:new\u{e9}.txt"]), "new\n");

        // (one file under both names, as such a disk has it)
        run(&repo, &["config", "core.precomposeunicode", "false"]);
        std::fs::hard_link(&file, repo.join("filee\u{301}.txt")).unwrap();
        let before = run(&repo, &["for-each-ref"]);
        let said = stash(true).unwrap_err().to_string();
        AS_A_MAC.set(false);
        assert!(said.contains("under another spelling"), "{said}");
        assert_eq!(run(&repo, &["for-each-ref"]), before);
        assert!(file.exists());
    });
}

/// The disk of Windows finds `É.txt` where the folder lists `é.txt`, and Git finds the tracked file so
/// (`tests/native_accented_capitals.rs`). Whatever goes over such a file or removes it is refused, or the file's content is kept.
#[cfg(unix)]
#[test]
fn a_file_under_another_capital_is_never_written_over() {
    use crate::same_names::AS_WINDOWS;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_file_under_another_capital_is_never_written_over";
    crate::network_stage::in_own_process(name, || {
        const FILE: &str = "\u{c9}t\u{e9}/\u{c9}.txt";
        let sandbox = Sandbox::new("walk_capitals_move");
        let git = common::native([]);
        let cancel = crate::Cancel::new();
        let mut failed = Vec::new();
        for (tracked, content) in [(true, "mine\n"), (true, "one\n"), (false, "mine\n")] {
            for action in ["switch changes", "switch deletes", "merge changes", "merge deletes", "stash", "stash new"] {
                let what = format!("{action}, tracked {tracked}, {}", content.trim());
                let repo = sandbox.init(&what.replace([' ', ','], "-"));
                let commit = |text: &str| {
                    run(&repo, &["add", "-A"]);
                    run(&repo, &["commit", "--quiet", "--allow-empty", "-m", text]);
                };
                sandbox.write(&repo, "other.txt", "one\n");
                if tracked {
                    sandbox.write(&repo, FILE, "one\n");
                }
                commit("one");
                run(&repo, &["switch", "--quiet", "-c", "changes"]);
                sandbox.write(&repo, FILE, "theirs\n");
                commit("changes");
                run(&repo, &["switch", "--quiet", "-c", "deletes", "main"]);
                std::fs::remove_dir_all(repo.join("\u{c9}t\u{e9}")).ok();
                commit("deletes");
                run(&repo, &["switch", "--quiet", "main"]);
                run(&repo, &["config", "core.ignorecase", "true"]);
                let file = sandbox.write(&repo, FILE, content);
                std::fs::hard_link(&file, repo.join("\u{c9}t\u{e9}/\u{e9}.txt")).unwrap();
                let location = git.open(&repo).unwrap();
                let head = run(&repo, &["rev-parse", "HEAD"]);
                AS_WINDOWS.set(true);
                let (verb, branch) = action.split_once(' ').unwrap_or((action, ""));
                let answer = match verb {
                    "switch" => git.switch(&location, branch, None, &cancel),
                    "merge" => git.merge_branch(&location, "main", head.trim(), branch, None, &cancel),
                    _ => git.stash(&location, None, !branch.is_empty(), &cancel).map(|_| ()),
                };
                AS_WINDOWS.set(false);
                let after = std::fs::read_to_string(&file).ok();
                let objects = run(&repo, &["cat-file", "--batch-all-objects", "--batch-check=%(objectname)"]);
                let id = run_input(&repo, content, &["hash-object", "--stdin"]);
                let told = answer.as_ref().map_err(|error| error.to_string());
                eprintln!("EVIDENCE|{what}|{after:?}|{told:?}");
                // (what was committed is in Git, and what is not has to be on the disk or in the stash)
                let kept = after.as_deref() == Some(content)
                    || (content == "one\n" || verb == "stash" && objects.contains(id.trim()));
                // (on such a disk both names are one file: one name gone is the file gone)
                let is_whole = file.exists() == repo.join("\u{c9}t\u{e9}/\u{e9}.txt").exists() || !tracked;
                if !is_whole || !kept || (answer.is_err() && after.as_deref() != Some(content)) {
                    failed.push(format!("{what}: {after:?}, {told:?}"));
                }
            }
        }
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    });
}

/// A folder that is named with its accents in pieces, as a disk of a Mac lists it, is the folder of the index: Git takes a path
/// that it is given in one piece too (`tests/native_other_spelling.rs` is the twin on macOS).
#[cfg(unix)]
#[test]
fn a_folder_that_is_named_in_pieces_is_staged_and_unstaged() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_folder_that_is_named_in_pieces_is_staged_and_unstaged";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_spelling_folder");
        let repo = sandbox.init("repo");
        let [same, edit, new] = ["same", "edit", "new"].map(|name| format!("\u{e9}t\u{e9}/{name}-\u{e9}.txt"));
        for path in [&same, &edit] {
            sandbox.write(&repo, path, "one\n");
        }
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "--quiet", "-m", "one"]);
        run(&repo, &["config", "core.precomposeunicode", "true"]);
        sandbox.write(&repo, &edit, "longer\n");
        sandbox.write(&repo, &new, "new\n");
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        AS_A_MAC.set(true);
        let mut folder = git.status(&location).unwrap().changes.remove(0);
        folder.path = "e\u{301}te\u{301}".to_string();
        let folder = [folder];
        let staged = || run(&repo, &["-c", "core.quotepath=false", "diff", "--cached", "--name-status"]);
        let answer = git.stage(&location, &folder);
        let after = staged();
        let back = git.unstage(&location, &folder);
        AS_A_MAC.set(false);
        answer.unwrap();
        assert_eq!(after, format!("M\t{edit}\nA\t{new}\n"));
        back.unwrap();
        assert_eq!(staged(), "");
    });
}

/// The row of a file that is tracked in pieces has the spelling of the index, and means that file.
#[cfg(unix)]
#[test]
fn a_row_of_a_file_that_is_tracked_in_pieces_means_that_file() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_row_of_a_file_that_is_tracked_in_pieces_means_that_file";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_spelling_rows");
        let repo = sandbox.init("repo");
        let file = "file-e\u{301}.txt";
        sandbox.write(&repo, file, "one\n");
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "--quiet", "-m", "one"]);
        run(&repo, &["config", "core.precomposeunicode", "true"]);
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        let staged = || run(&repo, &["-c", "core.quotepath=false", "diff", "--cached", "--name-status"]);
        let row = |index: char| {
            let rows = git.status(&location).unwrap().changes;
            rows.into_iter().filter(|row| row.path == file && row.index_code == index).collect::<Vec<_>>()
        };
        sandbox.write(&repo, file, "longer\n");
        AS_A_MAC.set(true);
        let edited = row('.');
        let staging = git.stage(&location, &edited);
        let after_stage = staged();
        let unstaging = git.unstage(&location, &edited);
        let after_unstage = staged();
        AS_A_MAC.set(false);
        assert_eq!(edited.len(), 1);
        staging.unwrap();
        assert_eq!(after_stage, format!("M\t{file}\n"));
        unstaging.unwrap();
        assert_eq!(after_unstage, "");
        // (only HEAD has it)
        run(&repo, &["rm", "--quiet", "--cached", file]);
        AS_A_MAC.set(true);
        let deleted = row('D');
        let answer = git.unstage(&location, &deleted);
        AS_A_MAC.set(false);
        assert_eq!(deleted.len(), 1);
        answer.unwrap();
        assert_eq!(staged(), "");
    });
}

/// The rows of such a disk, as Git for Windows gives them (`tests/native_accented_capitals.rs`): the tracked file is
/// found by its name and compared, and the listed name is a new one. "Everything" then stages the edit under both names.
#[cfg(unix)]
#[test]
fn a_file_under_another_capital_is_found_and_compared() {
    use crate::same_names::AS_WINDOWS;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_file_under_another_capital_is_found_and_compared";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_capitals_rows");
        let git = common::native([]);
        let repo = sandbox.init("repo");
        let paths = ["\u{c9}.txt", "docs/\u{c9}.txt"];
        for path in paths {
            sandbox.write(&repo, path, "one\n");
        }
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "--quiet", "-m", "one"]);
        run(&repo, &["config", "core.ignorecase", "true"]);
        let listed = ["\u{e9}.txt", "docs/\u{e9}.txt"];
        for (path, other) in paths.into_iter().zip(listed) {
            std::fs::hard_link(repo.join(path), repo.join(other)).unwrap();
        }
        let location = git.open(&repo).unwrap();
        let status = || {
            AS_WINDOWS.set(true);
            let status = git.status(&location);
            AS_WINDOWS.set(false);
            let status = status.unwrap();
            assert!(status.unread.is_empty() && status.refused.is_none(), "{status:?}");
            status.changes
        };
        let shown = |rows: &[crate::Change]| {
            let row = |row: &crate::Change| format!("{}{} {}", row.index_code, row.worktree_code, row.path);
            let mut rows: Vec<_> = rows.iter().map(row).collect();
            rows.sort();
            rows
        };
        let new = ["?? docs/\u{e9}.txt", "?? \u{e9}.txt"];
        assert_eq!(shown(&status()), new);
        for path in paths {
            sandbox.write(&repo, path, "longer\n");
        }
        let edited = status();
        assert_eq!(shown(&edited), [".M docs/\u{c9}.txt", ".M \u{c9}.txt", new[0], new[1]]);
        AS_WINDOWS.set(true);
        let staged = git.stage(&location, &edited);
        AS_WINDOWS.set(false);
        staged.unwrap();
        let id = run_input(&repo, "longer\n", &["hash-object", "--stdin"]);
        let index = run(&repo, &["ls-files", "--stage"]);
        assert_eq!(index.lines().filter(|line| line.contains(id.trim())).count(), 4, "{index}");
        assert_eq!(shown(&status()), ["A. docs/\u{e9}.txt", "A. \u{e9}.txt", "M. docs/\u{c9}.txt", "M. \u{c9}.txt"]);
    });
}

/// A report of the disk has the disk's spelling: the tracked file that it can mean is looked at.
#[cfg(unix)]
#[test]
fn a_report_in_another_spelling_reaches_the_tracked_file() {
    use crate::same_names::{AS_WINDOWS, tracked_alike};
    let tracked = ["\u{c9}.txt", "a.txt", "\u{c9}t\u{e9}/a.txt", "x\u{c9}.txt"];
    let ask = |path: &str| tracked_alike(&[path.to_string()], tracked.into_iter());
    if cfg!(target_os = "linux") {
        assert!(ask("\u{e9}.txt").is_empty());
    }
    AS_WINDOWS.set(true);
    let answers = ["\u{e9}.txt", "\u{e9}t\u{e9}", "\u{e9}t\u{e9}/A.txt", "A.txt"].map(ask);
    AS_WINDOWS.set(false);
    assert_eq!(answers, [vec![tracked[0]], vec![tracked[2]], vec![tracked[2]], vec![]]);
}

/// In a sparse checkout an ignored file gives way to the file of the branch, as with Git. One that is a tracked file
/// under another spelling does not: its edits are nowhere else.
#[cfg(unix)]
#[test]
fn an_ignored_name_of_a_tracked_file_is_not_replaced() {
    use crate::same_names::AS_WINDOWS;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::an_ignored_name_of_a_tracked_file_is_not_replaced";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_capitals_ignored");
        let git = common::native([]);
        let repo = sandbox.init("repo");
        let (tracked, listed) = (["\u{c9}.txt", "docs/\u{c9}.txt"], ["\u{e9}.txt", "docs/\u{e9}.txt"]);
        sandbox.write(&repo, ".gitignore", "\u{e9}.txt\nplain.txt\n");
        for path in tracked {
            sandbox.write(&repo, path, "one\n");
        }
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "--quiet", "-m", "one"]);
        run(&repo, &["switch", "--quiet", "-c", "brings"]);
        for path in [listed[0], listed[1], "plain.txt"] {
            sandbox.write(&repo, path, "theirs\n");
        }
        run(&repo, &["add", "--force", "."]);
        run(&repo, &["commit", "--quiet", "-m", "two"]);
        run(&repo, &["switch", "--quiet", "main"]);
        run(&repo, &["config", "core.ignorecase", "true"]);
        run(&repo, &["config", "core.sparsecheckout", "true"]);
        run(&repo, &["config", "core.sparsecheckoutcone", "false"]);
        std::fs::create_dir_all(repo.join(".git/info")).unwrap();
        std::fs::write(repo.join(".git/info/sparse-checkout"), "/*\n").unwrap();
        sandbox.write(&repo, "plain.txt", "ignored\n");
        let location = git.open(&repo).unwrap();
        let switch = || {
            AS_WINDOWS.set(true);
            let answer = git.switch(&location, "brings", None, &crate::Cancel::new());
            AS_WINDOWS.set(false);
            answer
        };
        for (path, other) in tracked.into_iter().zip(listed) {
            std::fs::hard_link(repo.join(path), repo.join(other)).unwrap();
            sandbox.write(&repo, path, "mine\n");
        }
        let said = switch().unwrap_err().to_string();
        assert!(said.contains("spelled differently") && listed.iter().all(|path| said.contains(path)), "{said}");
        for path in tracked.into_iter().chain(listed) {
            assert_eq!(std::fs::read_to_string(repo.join(path)).unwrap(), "mine\n", "{path}");
        }
        assert_eq!(std::fs::read_to_string(repo.join("plain.txt")).unwrap(), "ignored\n");
        assert_eq!(run(&repo, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
        // the same switch where no ignored file is a tracked one
        for path in listed {
            std::fs::remove_file(repo.join(path)).unwrap();
        }
        for path in tracked {
            sandbox.write(&repo, path, "one\n");
        }
        run(&repo, &["config", "core.ignorecase", "false"]);
        git.switch(&location, "brings", None, &crate::Cancel::new()).unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("plain.txt")).unwrap(), "theirs\n");
    });
}

/// Such rows lead no action to another file: each row alone stages its own path and no other, whatever was asked is in the
/// index as it is on the disk, and a stash keeps every content or is refused.
#[cfg(unix)]
#[test]
fn a_row_of_a_file_under_another_capital_means_that_path_only() {
    use crate::same_names::AS_WINDOWS;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_row_of_a_file_under_another_capital_means_that_path_only";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_capitals_act");
        let git = common::native([]);
        let cancel = crate::Cancel::new();
        let (tracked, listed) = (["\u{c9}.txt", "docs/\u{c9}.txt"], ["\u{e9}.txt", "docs/\u{e9}.txt"]);
        let make = |name: &str| {
            let repo = sandbox.init(name);
            for path in tracked.into_iter().chain(["docs/other.txt", "gone.txt"]) {
                sandbox.write(&repo, path, "one\n");
            }
            run(&repo, &["add", "."]);
            run(&repo, &["commit", "--quiet", "-m", "one"]);
            run(&repo, &["config", "core.ignorecase", "true"]);
            for (at, (path, other)) in tracked.into_iter().zip(listed).enumerate() {
                std::fs::hard_link(repo.join(path), repo.join(other)).unwrap();
                sandbox.write(&repo, path, &format!("mine {at}\n"));
            }
            sandbox.write(&repo, "docs/new.txt", "new\n");
            std::fs::remove_file(repo.join("gone.txt")).unwrap();
            repo
        };
        let index = |repo: &std::path::Path| -> std::collections::BTreeMap<String, String> {
            let all = run(repo, &["-c", "core.quotepath=false", "ls-files", "--stage"]);
            all.lines()
                .map(|line| line.split_once('\t').unwrap())
                .map(|(entry, path)| (path.to_string(), entry.to_string()))
                .collect()
        };
        let as_windows = |act: &mut dyn FnMut()| {
            AS_WINDOWS.set(true);
            act();
            AS_WINDOWS.set(false);
        };
        // what the index holds of `path` is what the disk has under this very name
        let is_right = |repo: &std::path::Path, index: &std::collections::BTreeMap<String, String>, path: &str| {
            match std::fs::read_to_string(repo.join(path)) {
                Ok(content) => {
                    let id = run_input(repo, &content, &["hash-object", "--stdin"]);
                    index.get(path).is_some_and(|entry| entry.contains(id.trim()))
                }
                Err(_) => !index.contains_key(path),
            }
        };
        let rows = |repo: &std::path::Path| {
            let mut rows = Vec::new();
            as_windows(&mut || {
                let status = git.status(&git.open(repo).unwrap()).unwrap();
                assert!(status.unread.is_empty(), "{:?}", status.unread);
                rows = status.changes;
            });
            rows
        };
        let count = rows(&make("count")).len();
        assert_eq!(count, 6, "two edited, two listed names, one new, one gone");
        for at in 0..count {
            let repo = make(&format!("row-{at}"));
            let location = git.open(&repo).unwrap();
            let row = rows(&repo).remove(at);
            let before = index(&repo);
            as_windows(&mut || git.stage(&location, std::slice::from_ref(&row)).unwrap());
            let after = index(&repo);
            assert!(is_right(&repo, &after, &row.path), "{}: {after:?}", row.path);
            for path in before.keys().chain(after.keys()).filter(|path| **path != row.path) {
                assert_eq!(before.get(path), after.get(path), "{} is staged, and {path} changes", row.path);
            }
        }
        let repo = make("all");
        let all = rows(&repo);
        as_windows(&mut || git.stage(&git.open(&repo).unwrap(), &all).unwrap());
        let after = index(&repo);
        for path in tracked.into_iter().chain(listed).chain(["docs/other.txt", "docs/new.txt", "gone.txt"]) {
            assert!(is_right(&repo, &after, path), "{path}: {after:?}");
        }
        assert_eq!(after.len(), 6);
        for untracked in [false, true] {
            let repo = make(&format!("stash-{untracked}"));
            let location = git.open(&repo).unwrap();
            let mut answer = None;
            as_windows(&mut || answer = Some(git.stash(&location, None, untracked, &cancel)));
            let said = answer.unwrap().unwrap_err().to_string();
            assert!(said.contains("spelling") || said.contains("spelled differently"), "{said}");
            let way_out =
                if untracked { "Rename the file on the disk to" } else { "to the repository's name, or commit it" };
            assert!(said.contains(way_out), "{said}");
            assert_eq!(run(&repo, &["for-each-ref", "refs/stash"]), "");
            for (at, (path, other)) in tracked.into_iter().zip(listed).enumerate() {
                for path in [path, other] {
                    assert_eq!(std::fs::read_to_string(repo.join(path)).unwrap(), format!("mine {at}\n"), "{path}");
                }
            }
            assert!(repo.join("docs/new.txt").exists() && !repo.join("gone.txt").exists());
        }
    });
}

/// The folder of a new submodule, which a person types or pastes, counts in one piece too.
#[cfg(unix)]
#[test]
fn a_submodule_that_is_named_in_pieces_is_added_in_one() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_submodule_that_is_named_in_pieces_is_added_in_one";
    crate::network_stage::in_own_process(name, || {
        let sandbox = Sandbox::new("walk_spelling_submodule");
        let [inner, repo] = ["inner", "repo"].map(|name| sandbox.init(name));
        for repo in [&inner, &repo] {
            run(repo, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
        }
        run(&repo, &["config", "core.precomposeunicode", "true"]);
        // (only the person's own settings can allow a submodule from a folder: here those of the test's own home)
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".gitconfig");
        run(&repo, &["config", "--file", home.to_str().unwrap(), "protocol.file.allow", "always"]);
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        AS_A_MAC.set(true);
        let answer =
            git.add_submodule(&location, inner.to_str().unwrap(), "e\u{301}t", None, None, &crate::Cancel::new());
        AS_A_MAC.set(false);
        answer.unwrap();
        let index = run(&repo, &["-c", "core.quotepath=false", "ls-files"]);
        assert_eq!(index, ".gitmodules\n\u{e9}t\n");
        assert_eq!(run(&repo, &["config", "-f", ".gitmodules", "submodule.\u{e9}t.path"]).trim(), "\u{e9}t");
    });
}

/// What a person types for a branch, a remote and a worktree has the name Git gives it on a Mac: with its accents in one piece
/// where `core.precomposeunicode` is on, and as it is typed elsewhere (`tests/native_typed_names.rs` compares with Git there).
#[cfg(unix)]
#[test]
fn a_typed_name_counts_as_the_setting_says() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_typed_name_counts_as_the_setting_says";
    crate::network_stage::in_own_process(name, || {
        let (pieces, whole) = ("the\u{65}\u{301}me/x", "the\u{e9}me/x");
        let cancel = crate::Cancel::new();
        for (is_a_mac, setting) in
            [(true, Some("true")), (true, Some("false")), (true, None), (false, Some("true")), (false, None)]
        {
            let what = format!("mac {is_a_mac}, setting {setting:?}");
            let sandbox = Sandbox::new("walk_typed_names");
            let repo = sandbox.init("repo");
            run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
            let bare = sandbox.root.join("bare.git");
            run(&sandbox.root, &["init", "--quiet", "--bare", "bare.git"]);
            if let Some(setting) = setting {
                run(&repo, &["config", "core.precomposeunicode", setting]);
            }
            let is_whole = is_a_mac && setting == Some("true");
            let name = if is_whole { whole } else { pieces };
            let git = common::native([]);
            let location = git.open(&repo).unwrap();
            let refs = |repo: &Path| run(repo, &["for-each-ref", "--format=%(refname)"]);
            AS_A_MAC.set(is_a_mac);
            git.create_branch(&location, pieces).unwrap();
            assert_eq!(run(&repo, &["symbolic-ref", "HEAD"]).trim(), format!("refs/heads/{name}"), "{what}");
            assert!(git.create_branch(&location, pieces).unwrap_err().to_string().contains("already exists"));
            git.switch(&location, "main", None, &cancel).unwrap();
            git.switch(&location, pieces, None, &cancel).unwrap();
            assert_eq!(run(&repo, &["symbolic-ref", "HEAD"]).trim(), format!("refs/heads/{name}"), "{what}");
            let url = bare.to_str().unwrap().to_string();
            let remote = crate::Remote { name: "re\u{301}m".to_string(), url, account: String::new() };
            git.save_remote(&location, &remote, true).unwrap();
            let kept = if is_whole { "r\u{e9}m" } else { "re\u{301}m" };
            assert_eq!(git.list_remotes(&location).unwrap(), [kept], "{what}");
            assert_eq!(git.remote_name(&location, "re\u{301}m", true), kept);
            git.push(&location, pieces, Some("re\u{301}m"), None).unwrap();
            assert_eq!(refs(&bare), format!("refs/heads/{name}\n"), "{what}");
            let folder = |name: &str| sandbox.root.join(name);
            git.add_worktree(&location, &folder("tre\u{301}"), "ne\u{301}w", Some("HEAD"), None, &cancel).unwrap();
            let made = git.worktrees(&location).unwrap().remove(1);
            assert_eq!(made.path, folder(if is_whole { "tr\u{e9}" } else { "tre\u{301}" }), "{what}");
            git.move_worktree(&location, &made, &folder("ne\u{301}xt")).unwrap();
            let moved = git.worktrees(&location).unwrap().remove(1);
            assert_eq!(moved.path, folder(if is_whole { "n\u{e9}xt" } else { "ne\u{301}xt" }), "{what}");
            git.switch(&location, "main", None, &cancel).unwrap();
            git.delete_branch(&location, pieces).unwrap();
            AS_A_MAC.set(false);
            assert!(!refs(&repo).contains(&format!("refs/heads/{name}\n")), "{what}: {}", refs(&repo));
        }
    });
}

/// A name that was read is never changed: a branch that the files have in pieces is found, shown as the current one and deleted
/// as it is, its line in `packed-refs` with its file, also when a list gives its name in one piece. Of two spellings, which one
/// file of a Mac would be, none is deleted or made over the other.
#[cfg(unix)]
#[test]
fn a_branch_that_is_stored_in_pieces_is_found_and_goes_as_a_whole() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::a_branch_that_is_stored_in_pieces_is_found_and_goes_as_a_whole";
    crate::network_stage::in_own_process(name, || {
        let (pieces, whole) = ("ce\u{301}/be\u{301}", "c\u{e9}/b\u{e9}");
        let cancel = crate::Cancel::new();
        let sandbox = Sandbox::new("walk_stored_names");
        let refs = |repo: &Path| run(repo, &["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"]);
        for (at, (packs, again, given)) in [
            (false, false, pieces),
            (true, false, pieces),
            (true, true, pieces),
            (false, false, whole),
            (true, false, whole),
            (true, true, whole),
        ]
        .into_iter()
        .enumerate()
        {
            let what = format!("packed {packs}, and loose {again}, asked for {given:?}");
            let repo = sandbox.init(&format!("one-{at}"));
            run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
            run(&repo, &["branch", pieces]);
            if packs {
                run(&repo, &["pack-refs", "--all"]);
            }
            if again {
                let id = run(&repo, &["commit-tree", "-m", "x", "HEAD^{tree}"]);
                run(&repo, &["update-ref", &format!("refs/heads/{pieces}"), id.trim()]);
                run(&repo, &["reset", "--quiet", "--soft", id.trim()]);
            }
            run(&repo, &["config", &format!("branch.{whole}.description"), "x"]);
            run(&repo, &["config", "core.precomposeunicode", "true"]);
            let git = common::native([]);
            let location = git.open(&repo).unwrap();
            // (the branch that is checked out, whichever way HEAD spells it)
            let head = std::fs::read(repo.join(".git/HEAD")).unwrap();
            std::fs::write(repo.join(".git/HEAD"), format!("ref: refs/heads/{whole}\n")).unwrap();
            AS_A_MAC.set(true);
            let used = git.delete_branch(&location, given).unwrap_err().to_string();
            let listed = git.branches(&location).unwrap();
            assert!(used.contains("used by worktree"), "{what}: {used}");
            let is_shown = |branch: &crate::BranchReference| branch.name == pieces && branch.worktree_path.is_some();
            assert!(listed.iter().any(is_shown), "{what}: {listed:?}");
            std::fs::write(repo.join(".git/HEAD"), head).unwrap();
            git.delete_branch(&location, given).unwrap();
            AS_A_MAC.set(false);
            assert_eq!(refs(&repo), "main\n", "{what}");
            if given == whole {
                assert!(!std::fs::read_to_string(repo.join(".git/config")).unwrap().contains("description"));
            }
        }
        let repo = sandbox.init("two");
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
        run(&repo, &["branch", pieces]);
        run(&repo, &["pack-refs", "--all"]);
        let git = common::native([]);
        let location = git.open(&repo).unwrap();
        AS_A_MAC.set(true);
        assert!(git.create_branch(&location, whole).unwrap_err().to_string().contains("already exists"));
        run(&repo, &["branch", whole]);
        let before = refs(&repo);
        for given in [pieces, whole] {
            let said = git.delete_branch(&location, given).unwrap_err().to_string();
            assert!(said.contains("two spellings"), "{said}");
            let said =
                crate::native_write::rename_branch(&git, &location, given, "new", &cancel).unwrap_err().to_string();
            assert!(said.contains("two spellings"), "{said}");
        }
        AS_A_MAC.set(false);
        assert_eq!(refs(&repo), before);
        run(&repo, &["branch", "--quiet", "--delete", whole]);
        AS_A_MAC.set(true);
        crate::native_write::rename_branch(&git, &location, whole, "new", &cancel).unwrap();
        AS_A_MAC.set(false);
        assert_eq!(refs(&repo), "main\nnew\n");
    });
}

/// Two branches of a server that differ only in how an accent is written: a disk of a Mac has one file for them, so they are kept
/// in `packed-refs`, each with its commit. Into a folder that has one of them, the other is not pushed.
#[cfg(unix)]
#[test]
fn two_spellings_of_a_branch_are_not_written_over_each_other() {
    use crate::same_names::AS_A_MAC;
    if !crate::same_names::has_a_made_up_disk() {
        return;
    }
    let name = "native_walk_tests::two_spellings_of_a_branch_are_not_written_over_each_other";
    crate::network_stage::in_own_process(name, || {
        let (pieces, whole) = ("ce\u{301}", "c\u{e9}");
        let cancel = crate::Cancel::new();
        let sandbox = Sandbox::new("walk_two_spellings");
        let [server, here] = ["server", "here"].map(|name| sandbox.init(name));
        for name in [pieces, whole] {
            run(&server, &["commit", "--quiet", "--allow-empty", "-m", name]);
            run(&server, &["branch", name]);
        }
        run(&here, &["remote", "add", "origin", server.to_str().unwrap()]);
        run(&here, &["config", "core.ignorecase", "false"]);
        let git = common::native([]);
        let location = git.open(&here).unwrap();
        let id = |repo: &Path, name: &str| run(repo, &["rev-parse", name]).trim().to_string();
        AS_A_MAC.set(true);
        let told = git.fetch_noticing(&location, None, &cancel, None).unwrap();
        AS_A_MAC.set(false);
        assert!(told.is_empty(), "{told:?}");
        for name in [pieces, whole] {
            assert_eq!(id(&here, &format!("origin/{name}")), id(&server, name));
            assert!(!here.join(".git/refs/remotes/origin").join(name).exists(), "{name:?} is a file");
        }
        // one of them alone, whose file has the other spelling, is that file's reference
        run(&here, &["update-ref", "-d", &format!("refs/remotes/origin/{pieces}")]);
        run(&here, &["update-ref", &format!("refs/remotes/origin/{whole}"), "refs/remotes/origin/main"]);
        run(&server, &["branch", "--quiet", "-D", pieces]);
        run(&server, &["commit", "--quiet", "--allow-empty", "-m", "more"]);
        run(&server, &["branch", "--force", whole]);
        AS_A_MAC.set(true);
        let told = git.fetch_noticing(&location, None, &cancel, None).unwrap();
        AS_A_MAC.set(false);
        assert!(told.is_empty(), "{told:?}");
        assert_eq!(id(&here, &format!("origin/{whole}")), id(&server, whole));

        run(&sandbox.root, &["init", "--quiet", "--bare", "bare.git"]);
        let bare = sandbox.root.join("bare.git");
        run(&server, &["push", "--quiet", bare.to_str().unwrap(), whole]);
        run(&bare, &["pack-refs", "--all"]);
        run(&server, &["branch", pieces]);
        run(&server, &["remote", "add", "bare", bare.to_str().unwrap()]);
        let server = git.open(&server).unwrap();
        let before = run(&bare, &["show-ref"]);
        AS_A_MAC.set(true);
        let refused = git.push(&server, pieces, Some("bare"), None).unwrap_err().to_string();
        AS_A_MAC.set(false);
        assert!(refused.contains("accents written in another way"), "{refused}");
        assert_eq!(run(&bare, &["show-ref"]), before);
    });
}

/// libgit2 reads the whole index before it answers about a submodule, and `.gitmodules` for each: 3 ms with 500 of them declared. So
/// a status asks it about none whose files say plainly which commit is checked out. Outside a sparse checkout (where they are checked
/// out all the same) as inside.
#[test]
fn submodules_that_are_told_by_their_files_are_not_asked_of_libgit2() {
    const TEST: &str = "native_walk_tests::submodules_that_are_told_by_their_files_are_not_asked_of_libgit2";
    crate::network_stage::in_own_process(TEST, || {
        let sandbox = Sandbox::new("walk_submodules_outside");
        let top = sandbox.init("top");
        let mut declared = String::new();
        for n in 0..5 {
            let sub = top.join(format!("out/sub{n}"));
            std::fs::create_dir_all(&sub).unwrap();
            run(&sub, &["init", "--quiet", "--initial-branch=main"]);
            sandbox.write(&sub, "a", "a\n");
            sandbox.commit(&sub, "a");
            declared.push_str(&format!("[submodule \"s{n}\"]\n\tpath = out/sub{n}\n\turl = ../s{n}\n"));
        }
        sandbox.write(&top, ".gitmodules", &declared);
        sandbox.write(&top, "in/a", "a\n");
        sandbox.commit(&top, "base");
        run(&top, &["config", "core.sparseCheckout", "true"]);
        sandbox.write(&top, ".git/info/sparse-checkout", "/*\n!/out/\n");
        let leave_out = || {
            for n in 0..5 {
                run(
                    &top,
                    &["-c", "core.sparseCheckout=false", "update-index", "--skip-worktree", &format!("out/sub{n}")],
                );
            }
        };
        leave_out();
        let git = common::native([]);
        let location = git.open(&top).unwrap();
        let asked = |moved: &[&str]| {
            let before = DESCRIBED.get();
            let status = read_status_stoppable(&git, &location, &|| false).unwrap();
            let rows: Vec<_> = status.changes.iter().map(|change| change.path.as_str()).collect();
            assert_eq!((rows.as_slice(), status.unread.as_slice()), (moved, [].as_slice()));
            DESCRIBED.get() - before
        };
        assert_eq!(asked(&[]), 0);
        sandbox.write(&top, "out/sub3/a", "edited\n");
        assert_eq!(asked(&[]), 0, "an edit in it is read apart");
        sandbox.commit(&top.join("out/sub3"), "moved");
        assert_eq!(asked(&["out/sub3"]), 0);
        run(&top, &["config", "core.sparseCheckout", "false"]);
        for n in 0..5 {
            run(&top, &["update-index", "--no-skip-worktree", &format!("out/sub{n}")]);
        }
        assert_eq!(asked(&["out/sub3"]), 0, "all inside");
        // (a repository that only libgit2 reads: its HEAD is a link)
        #[cfg(unix)]
        {
            let head = top.join("out/sub3/.git/HEAD");
            std::fs::remove_file(&head).unwrap();
            std::os::unix::fs::symlink("refs/heads/main", &head).unwrap();
            assert_eq!(asked(&["out/sub3"]), 1, "its HEAD is a link");
        }
    });
}

/// Another program writes the index while a status is read, at each place where the status asks whether to go on: it has the rows of
/// one moment, or says that the checkout changed (and the caller reads again). One submodule moved and its new commit is staged then,
/// one is taken out of the index.
#[test]
fn an_index_written_during_the_status_gives_no_rows_of_two_moments() {
    const TEST: &str = "native_walk_tests::an_index_written_during_the_status_gives_no_rows_of_two_moments";
    crate::network_stage::in_own_process(TEST, || {
        let sandbox = Sandbox::new("walk_index_written");
        let rows = |repo: &Path| {
            let changes = common::oracle::workspace_status(repo).unwrap().changes;
            changes.iter().map(|change| format!("{change:?}")).collect::<BTreeSet<_>>()
        };
        let (mut busy, mut answered) = (0, 0);
        for at in 0.. {
            let top = sandbox.init(&format!("top{at}"));
            for name in ["moved", "same"] {
                let sub = top.join(name);
                std::fs::create_dir_all(&sub).unwrap();
                run(&sub, &["init", "--quiet", "--initial-branch=main"]);
                sandbox.write(&sub, "a", "a\n");
                sandbox.commit(&sub, "a");
            }
            sandbox.write(&top, "a", "a\n");
            sandbox.commit(&top, "base");
            sandbox.write(&top, "moved/a", "b\n");
            sandbox.commit(&top.join("moved"), "b");
            sandbox.write(&top, "a", "changed\n");
            let before = rows(&top);
            let git = common::native([]);
            let location = git.open(&top).unwrap();
            let times = std::cell::Cell::new(0);
            let write = || {
                if times.replace(times.get() + 1) == at {
                    run(&top, &["update-index", "--add", "moved", "a"]);
                    run(&top, &["update-index", "--force-remove", "same"]);
                }
                false
            };
            let ours = read_status_stoppable(&git, &location, &write);
            if times.get() <= at {
                break; // (it was not asked that often: nothing was written)
            }
            let after = rows(&top);
            assert_ne!(before, after, "{at}");
            match ours {
                Ok(status) => {
                    answered += 1;
                    assert_eq!(status.unread, [], "{at}");
                    let ours: BTreeSet<_> = status.changes.iter().map(|change| format!("{change:?}")).collect();
                    assert_eq!(ours, after, "{at}");
                }
                Err(decline) => {
                    busy += 1;
                    assert!(decline.reason().ends_with("changed while it was read"), "{at}: {}", decline.reason());
                    let again = read_status_stoppable(&git, &location, &|| false).unwrap();
                    let again: BTreeSet<_> = again.changes.iter().map(|change| format!("{change:?}")).collect();
                    assert_eq!(again, after, "{at}, read again");
                }
            }
        }
        println!("EVIDENCE|{answered} places answered, at {busy} it said that the checkout changed");
        assert!(answered > 0 && busy > 2, "{answered}, {busy}");
    });
}

/// How many trees of HEAD a status reads: a shown one only the root and those the index does not remember, one that decides about
/// a write all of them. Without the extension both read all.
#[test]
fn a_shown_status_reads_only_the_trees_the_index_does_not_remember() {
    const TEST: &str = "native_walk_tests::a_shown_status_reads_only_the_trees_the_index_does_not_remember";
    crate::network_stage::in_own_process(TEST, || {
        let sandbox = Sandbox::new("walk_trees_read");
        let repo = sandbox.init("repo");
        for (folder, below) in (0..6).flat_map(|folder| (0..5).map(move |below| (folder, below))) {
            sandbox.write(&repo, &format!("f{folder}/s{below}/a"), "a\n");
        }
        sandbox.commit(&repo, "base");
        let count = |is_shown: bool, rows: &[&str]| {
            let engine = common::native([]);
            let location = engine.open(&repo).unwrap();
            let before = TREES_READ.get();
            let read = if is_shown { read_shown_status } else { read_status_stoppable };
            let status = read(&engine, &location, &|| false).unwrap();
            let found: Vec<_> = status.changes.iter().map(|change| change.path.as_str()).collect();
            assert_eq!((found.as_slice(), status.unread.len()), (rows, 0));
            TREES_READ.get() - before
        };
        let all = 1 + 6 + 30;
        assert_eq!((count(true, &[]), count(false, &[])), (1, all), "all is remembered");
        sandbox.write(&repo, "f2/s3/a", "changed\n");
        run(&repo, &["add", "f2/s3/a"]);
        let rows = ["f2/s3/a"];
        assert_eq!((count(true, &rows), count(false, &rows)), (3, all), "one file is staged");

        let index = repo.join(".git/index");
        let bytes = std::fs::read(&index).unwrap();
        let ids =
            if std::env::var("GIT_DEFAULT_HASH").as_deref() == Ok("sha256") { Format::Sha256 } else { Format::Sha1 };
        let end = bytes.len() - ids.raw_len();
        let at = bytes[..end].windows(4).rposition(|name| name == b"TREE").expect("the extension");
        let len = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let mut without = [&bytes[..at], &bytes[at + 8 + len..end]].concat();
        let sum = ids.file_digest(&without);
        without.extend_from_slice(&sum);
        std::fs::write(&index, without).unwrap();
        assert_eq!((count(true, &rows), count(false, &rows)), (all, all), "nothing is remembered");
    });
}
