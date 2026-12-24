//! The status of checkouts big enough for helper threads, the branch list without libgit2's walk over all references, and
//! replaced commits, against Git.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{Sandbox, run, run_input};
use formats::Kind;
use std::path::Path;

/// Git's rows and ours as `XY path`, sorted.
fn rows(repo: &Path) -> (Vec<String>, Vec<String>) {
    let mut theirs: Vec<String> =
        run(repo, &["status", "--porcelain=v1", "-z", "--untracked-files=all", "--no-renames"])
            .split('\0')
            .filter(|row| !row.is_empty())
            .map(|row| row.replace(' ', "."))
            .collect();
    let git = common::native([]);
    let status = git.status(&git.open(repo).unwrap()).unwrap();
    assert!(status.unread.is_empty(), "{:?}", status.unread);
    let mut ours: Vec<String> = status
        .changes
        .iter()
        .map(|change| match change.is_untracked {
            true => format!("??.{}", change.path),
            false => format!("{}{}.{}", change.index_code, change.worktree_code, change.path),
        })
        .collect();
    theirs.sort();
    ours.sort();
    (theirs, ours)
}

/// Right after a checkout every file is as new as the index and has to be read again. So few files that one thread does it, and
/// so many that several do it, with and without a conversion of the line ends, and with files changed to the same size.
#[test]
fn files_as_new_as_the_index_are_compared_as_git_compares_them() {
    for (files, autocrlf) in
        [(3, "false"), (70, "false"), (70, "true"), (1300, "true"), (1300, "false"), (2500, "true")]
    {
        let sandbox = Sandbox::new("many_files");
        let repo = sandbox.init("repo");
        run(&repo, &["config", "core.autocrlf", autocrlf]);
        sandbox.write(&repo, ".gitattributes", "*.id ident\n*.bin -text\n*.keep text=auto\n");
        let name = |n: usize| format!("d{}/e{}/f{n}.{}", n % 7, n % 40, ["txt", "id", "bin", "keep"][n % 4]);
        for n in 0..files {
            // (a carriage return in the index asks for the index's copy)
            let end = if n % 5 == 0 { "\r\n" } else { "\n" };
            sandbox.write(&repo, &name(n), &format!("line {n:05}{end}$Id$\n"));
        }
        run(&repo, &["-c", "core.autocrlf=false", "add", "-A"]);
        run(&repo, &["-c", "core.autocrlf=false", "commit", "--quiet", "-m", "files"]);
        run(&repo, &["rm", "--quiet", "-r", "--cached", "."]);
        run(&repo, &["reset", "--quiet", "--hard"]);
        // changed to the same size, gone, and new
        for n in (0..files).step_by(9) {
            let path = repo.join(name(n));
            let text = std::fs::read_to_string(&path).unwrap().replace("line", "LINE");
            std::fs::write(&path, text).unwrap();
        }
        std::fs::remove_file(repo.join(name(1))).unwrap();
        sandbox.write(&repo, "d1/new.txt", "new\n");
        // the times of all of them are the index's, so that each has to be read
        let time = std::fs::metadata(repo.join(".git").join("index")).unwrap().modified().unwrap();
        for n in (0..files).filter(|n| *n != 1) {
            std::fs::File::options().write(true).open(repo.join(name(n))).unwrap().set_modified(time).unwrap();
        }
        assert_eq!(run(&repo, &["rev-parse", "HEAD"]).trim().len(), common::id_digits());
        let (theirs, ours) = rows(&repo);
        assert!(theirs.len() >= files / 9 + 2, "{files}, {autocrlf}: {theirs:?}");
        assert_eq!(ours, theirs, "{files} files, core.autocrlf={autocrlf}");
    }
}

/// The same with SHA-256 names. (The tests that are left out take a repository of each format.)
#[test]
fn with_sha256_names() {
    common::these_with_sha256_names(&["files_as_new_as", "many_folders", "thousands_of_branches"], &[]);
}

/// Folders beside and below each other, more than the calling thread lists alone.
#[test]
fn many_folders_are_listed_as_git_lists_them() {
    for (wide, deep) in [(1, 60), (15, 1), (16, 1), (17, 2), (300, 2)] {
        let sandbox = Sandbox::new("many_folders");
        let repo = sandbox.init("repo");
        // (Git for Windows lists nothing below a path that is too long for Windows without it)
        run(&repo, &["config", "core.longpaths", "true"]);
        sandbox.write(&repo, ".gitignore", "*.log\nskipped/\n");
        for folder in 0..wide {
            let below: String = (0..deep).map(|n| format!("/b{n}")).collect();
            sandbox.write(&repo, &format!("a{folder}{below}/tracked.txt"), "tracked\n");
        }
        sandbox.commit(&repo, "folders");
        for folder in 0..wide {
            let below: String = (0..deep).map(|n| format!("/b{n}")).collect();
            sandbox.write(&repo, &format!("a{folder}{below}/new.txt"), "new\n");
            sandbox.write(&repo, &format!("a{folder}{below}/some.log"), "ignored\n");
            sandbox.write(&repo, &format!("a{folder}/skipped/x/y.txt"), "ignored\n");
            if folder % 3 == 0 {
                sandbox.write(&repo, &format!("a{folder}{below}/tracked.txt"), "changed\n");
            }
        }
        let (theirs, ours) = rows(&repo);
        assert!(theirs.len() > wide, "{theirs:?}");
        assert_eq!(ours, theirs, "{wide} folders, {deep} deep");
    }
}

/// `for-each-ref` for the branches, and what the branch list and the branch tips say.
fn compare_branches(repo: &Path, what: &str) {
    let theirs =
        run(repo, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)", "refs/heads", "refs/remotes"]);
    let direct: Vec<(&str, &str)> = theirs.lines().filter_map(|line| line.strip_suffix(' ')?.split_once(' ')).collect();
    let git = common::native([]);
    let at = git.open(repo).unwrap();
    let found = git.read_inventory(&at, None).unwrap_or_else(|error| panic!("{what}: {error:#}"));
    let ours: Vec<String> = found.branches.iter().map(|branch| format!("refs/heads/{}", branch.name)).collect();
    let expected: Vec<&str> = direct.iter().map(|one| one.0).filter(|name| name.starts_with("refs/heads/")).collect();
    assert_eq!(ours, expected, "{what}");
    let tips = git.list_branch_tips(&at).unwrap_or_else(|error| panic!("{what}: {error:#}"));
    let mut ours: Vec<(&str, &str)> = tips.iter().map(|tip| (tip.reference.as_str(), tip.tip.as_str())).collect();
    ours.sort();
    assert_eq!(ours, direct, "{what}");
}

/// Files, packed lines, both, symbolic ones, locks, a file that is no reference, a `packed-refs` in another order.
#[test]
fn the_branches_are_gits_however_they_are_stored() {
    for kind in Kind::ALL {
        let fixture = formats::make(kind, "many_branches");
        let repo = &fixture.repo;
        compare_branches(repo, "as made");
        for name in ["a", "b/c", "b/d/e", "z.lock.x", "main-2", "größe/2"] {
            run(repo, &["branch", name, "main~1"]);
            run(repo, &["update-ref", &format!("refs/remotes/other/{name}"), "main"]);
        }
        run(repo, &["symbolic-ref", "refs/heads/points", "refs/heads/a"]);
        run(repo, &["symbolic-ref", "refs/heads/nowhere", "refs/heads/not-there"]);
        run(repo, &["tag", "-a", "-m", "a tag", "annotated"]);
        compare_branches(repo, "loose");
        run(repo, &["pack-refs", "--all"]);
        compare_branches(repo, "packed");
        run(repo, &["branch", "--force", "b/c", "main~2"]);
        run(repo, &["branch", "new"]);
        run(repo, &["branch", "-D", "a"]);
        compare_branches(repo, "both");
        if kind.is_reftable() {
            continue;
        }
        let git_folder = repo.join(".git");
        std::fs::write(git_folder.join("refs").join("heads").join("new.lock"), "").unwrap();
        compare_branches(repo, "a lock");
        std::fs::remove_file(git_folder.join("refs").join("heads").join("new.lock")).unwrap();
        let packed = std::fs::read_to_string(git_folder.join("packed-refs")).unwrap();
        // not sorted, as an old Git wrote it: whole records, the last one first
        let mut records: Vec<String> = Vec::new();
        for line in packed.lines().filter(|line| !line.starts_with('#')) {
            match line.starts_with('^') {
                true => records.last_mut().unwrap().push_str(&format!("{line}\n")),
                false => records.push(format!("{line}\n")),
            }
        }
        records.reverse();
        std::fs::write(git_folder.join("packed-refs"), format!("# pack-refs with: peeled \n{}", records.concat()))
            .unwrap();
        compare_branches(repo, "not sorted");
    }
}

/// With thousands of branches, some of them files.
#[test]
fn thousands_of_branches_are_listed() {
    let sandbox = Sandbox::new("thousands");
    let repo = sandbox.init("repo");
    sandbox.write(&repo, "a.txt", "a\n");
    sandbox.commit(&repo, "a");
    let tip = run(&repo, &["rev-parse", "HEAD"]);
    let made: String = (0..3000).map(|n| format!("create refs/heads/t/{n:04} {}\n", tip.trim())).collect();
    run_input(&repo, &made, &["update-ref", "--stdin"]);
    run(&repo, &["pack-refs", "--all"]);
    sandbox.write(&repo, "a.txt", "b\n");
    sandbox.commit(&repo, "b");
    run(&repo, &["branch", "--force", "t/0005"]);
    run(&repo, &["branch", "t/0005a"]);
    compare_branches(&repo, "3,000");
}

/// Git reads another object in the place of a replaced one, libgit2 does not: every read that could differ stops, wherever
/// the reference is stored, and goes on when it is gone.
#[test]
fn nothing_is_read_past_a_replaced_commit() {
    for kind in Kind::ALL {
        let fixture = formats::make(kind, "replaced");
        let repo = &fixture.repo;
        let git = common::native([]);
        let at = git.open(repo).unwrap();
        let read = |what: &str, stops: bool| {
            let answers = [
                ("status", git.status(&at).is_err()),
                ("history", git.history_page(&at, "main", 0, 5).is_err()),
                ("stashes", git.stashes(&at).is_err()),
                ("commit files", git.commit_files(&at, run(repo, &["rev-parse", "main"]).trim(), None).is_err()),
            ];
            for (name, stopped) in answers {
                assert_eq!(stopped, stops, "{kind:?}, {what}: {name}");
            }
        };
        read("nothing replaced", false);
        run(repo, &["branch", "refs/replace/not-one"]); // (a branch of that name)
        read("a branch with such a name", false);
        run(repo, &["replace", "main~1", "main~2"]);
        read("a loose one", true);
        run(repo, &["pack-refs", "--all"]);
        read("a packed one", true);
        run(repo, &["replace", "-d", run(repo, &["rev-parse", "main~1"]).trim()]);
        read("taken back", false);
    }
}
