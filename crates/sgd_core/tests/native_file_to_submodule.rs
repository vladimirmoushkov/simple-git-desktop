//! A file (or a link, or a folder of files) that becomes a submodule: the files go and an empty folder comes, as with Git,
//! whichever operation moves the working folder; and a submodule that becomes a folder of files. Also a folder of tracked
//! files with a file in its place on the disk.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::path::Path;
use support::*;

const COMMIT: &str = "1111111111111111111111111111111111111111";

fn commit(d: &Path, time: i64, message: &str) {
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

/// What stands at `path`: nothing, a file, a link, or a folder with so many entries.
fn stands(path: &Path) -> String {
    match std::fs::symlink_metadata(path) {
        Err(_) => "nothing".into(),
        Ok(meta) if meta.is_symlink() => "a link".into(),
        Ok(meta) if meta.is_file() => "a file".into(),
        Ok(_) => format!("a folder of {}", std::fs::read_dir(path).unwrap().count()),
    }
}

/// Moves to `side`: `switch`, `fast-forward`, `merge` or `pick`. Or `apply` of the stash, `abort a merge`, `abort a pick`.
fn by_git(d: &Path, action: &str, time: i64) -> Out {
    let args: &[&str] = match action {
        "switch" => &["switch", "-q", "side"],
        "pick" => &["cherry-pick", "side"],
        "apply" => &["stash", "apply", "--index"],
        "abort a merge" => &["merge", "--abort"],
        "abort a pick" => &["cherry-pick", "--abort"],
        _ => &["merge", "--no-edit", "side"],
    };
    git_dated_try(d, time, args)
}

fn by_the_engine(d: &Path, action: &str, time: i64) -> anyhow::Result<()> {
    let git = native_dated(time);
    let at = git.open(d).unwrap();
    let cancel = sgd_core::Cancel::new();
    match action {
        "switch" => sgd_core::native_write::switch_branch(&git, &at, "side", &cancel).map(drop),
        "pick" => {
            let side = git_ok(d, &["rev-parse", "side"]).trim().to_string();
            let options = sgd_core::CherryPickOptions { record_origin: false, ..Default::default() };
            git.cherry_pick(&at, &[side], &options, None, &cancel).map(drop)
        }
        "apply" => git.apply_stash(&at, &git.stashes(&at)?.remove(0), false, &cancel).map(drop),
        "abort a merge" => git.abort_merge(&at, &git.count_lost_with_merge(&at)?, None, &cancel).map(drop),
        "abort a pick" => git.abort_cherry_pick_noticing(&at, None, &cancel).map(drop),
        _ => sgd_core::native_write::merge_branch(&git, &at, "main", &head_id(d), "side", None, &cancel).map(drop),
    }
}

/// Every name below `folder`, folders too (Git's status does not show an empty one, nor anything in a submodule).
fn names_below(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut names = Vec::new();
    for entry in entries.map(|entry| entry.unwrap()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type().unwrap();
        names.push(format!("{name}{}", if kind.is_dir() { "/" } else { "" }));
        if kind.is_dir() && name != ".git" {
            names.extend(names_below(&entry.path()).into_iter().map(|below| format!("{name}/{below}")));
        }
    }
    names.sort();
    names
}

fn whole_state(d: &Path) -> String {
    format!("{}\n{:?}", snapshot(d), names_below(d))
}

/// `main` has the folder `f`, `side` a submodule there; or (`back`) the reverse. `sub` is the repository of the submodule,
/// beside the copies.
fn folder_and_submodule(sb: &Sandbox, action: &str, back: bool, inner: bool) -> Pair {
    let sub = sb.root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    git_ok(&sub, &["init", "-q", "-b", "main"]);
    write(&sub, "x.txt", "x\n");
    git_ok(&sub, &["add", "-A"]);
    commit(&sub, T0, "sub");
    let head = git_ok(&sub, &["rev-parse", "HEAD"]).trim().to_string();
    let pair = Pair::empty(sb);
    pair.both(|d| {
        let folder = |d: &Path| {
            write(d, "f/a.txt", "a\n");
            write(d, "f/b/c.txt", "c\n");
            git_ok(d, &["add", "-A"]);
            if inner {
                git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{COMMIT},f/in")]);
            }
        };
        let submodule = |d: &Path| {
            git_ok(d, &["rm", "-r", "-q", "--cached", "--ignore-unmatch", "f"]);
            git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},f")]);
        };
        write(d, ".gitignore", "*.ig\n");
        write(d, "other.txt", "other\n");
        git_ok(d, &["add", "-A"]);
        if back {
            submodule(d)
        } else {
            folder(d)
        }
        commit(d, T0, "base");
        git_ok(d, &["reset", "-q", "--hard"]);
        git_ok(d, &["branch", "side"]);
        if matches!(action, "merge" | "pick") {
            write(d, "main.txt", "main\n");
            git_ok(d, &["add", "main.txt"]);
            commit(d, T0 + 60, "main");
        }
        git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/side"]);
        git_ok(d, &["read-tree", "side"]);
        if back {
            git_ok(d, &["rm", "-q", "--cached", "f"]);
            folder(d);
            git_ok(d, &["rm", "-q", "--cached", "--ignore-unmatch", "main.txt"]);
        } else {
            submodule(d);
        }
        commit(d, T0 + 120, "side");
        git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let _ = std::fs::remove_dir_all(d.join("f"));
        git_ok(d, &["reset", "-q", "--hard", "main"]);
    });
    pair
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Expected {
    /// As Git, which goes on.
    Same,
    /// Refused, with nothing changed (or, where Git refuses too, exactly what Git leaves); Git may go on.
    Stops,
}

/// Its name, what is expected, and what is done to a copy first.
type Case<'a> = (&'a str, Expected, &'a dyn Fn(&Path, &Path));

/// Each case for a switch, a fast-forward, a merge and a pick. `prepare` works on one copy (and has the folder with the
/// submodule's repository).
fn check(cases: &[Case<'_>], back: bool, inner: bool) {
    let mut wrong = Vec::new();
    for (case, expected, prepare) in cases {
        for action in ["switch", "fast-forward", "merge", "pick"] {
            let sb = Sandbox::new("folder_and_submodule");
            let pair = folder_and_submodule(&sb, action, back, inner);
            pair.both(|d| prepare(d, &sb.root.join("sub")));
            let before = whole_state(&pair.native);
            let gits = by_git(&pair.git, action, T0 + 600);
            let ours = by_the_engine(&pair.native, action, T0 + 600);
            let after = whole_state(&pair.native);
            let told = format!("{case}, {action}: Git {} {:?}, the engine {ours:?}", gits.code, gits.text());
            match (expected, &ours) {
                (Expected::Same, Ok(())) if gits.ok() => {
                    let by_git = whole_state(&pair.git);
                    if by_git != after {
                        wrong.push(format!("{told}\n--- Git:\n{by_git}\n--- the engine:\n{after}"));
                    }
                }
                (Expected::Stops, Err(_)) if before == after => {}
                // (a merge Git refuses for a staged change leaves its line in HEAD's reflog; so does the engine)
                (Expected::Stops, Err(_)) if !gits.ok() && after == whole_state(&pair.git) => {}
                (Expected::Stops, Err(_)) => wrong.push(format!("{told}\n--- before:\n{before}\n--- after:\n{after}")),
                _ => wrong.push(format!("{told}: expected {expected:?}")),
            }
            println!("{told}");
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// A folder of tracked files that becomes a submodule (its code moved to a repository of its own). Anything in it that is
/// not tracked stops the move: Git leaves it in the submodule's folder, where no status shows it any more.
#[test]
fn a_folder_that_becomes_a_submodule_gives_way_unless_it_holds_more() {
    use Expected::*;
    let append = |d: &Path, name: &str| {
        let text = read(d, name) + "more\n";
        write(d, name, &text);
    };
    check(
        &[
            ("as it was", Same, &|_, _| {}),
            ("a file deleted", Same, &|d, _| std::fs::remove_file(d.join("f/a.txt")).unwrap()),
            ("the folder deleted", Same, &|d, _| std::fs::remove_dir_all(d.join("f")).unwrap()),
            ("an empty folder in it", Same, &|d, _| std::fs::create_dir_all(d.join("f/e/e")).unwrap()),
            ("an untracked file", Stops, &|d, _| write(d, "f/new.txt", "mine\n")),
            ("an untracked file below", Stops, &|d, _| write(d, "f/b/new.txt", "mine\n")),
            ("an untracked folder", Stops, &|d, _| write(d, "f/n/new.txt", "mine\n")),
            ("an ignored file", Stops, &|d, _| write(d, "f/b/x.ig", "mine\n")),
            ("a repository in it", Stops, &|d, _| {
                std::fs::create_dir_all(d.join("f/n")).unwrap();
                git_ok(&d.join("f/n"), &["init", "-q"]);
            }),
            ("a repository at its name", Stops, &|d, _| {
                git_ok(&d.join("f"), &["init", "-q"]);
            }),
            ("the submodule's own repository at its name", Same, &|d, sub| {
                let away = d.parent().unwrap().join(format!("clone-{}", d.file_name().unwrap().to_string_lossy()));
                git_ok(d, &["clone", "-q", sub.to_str().unwrap(), away.to_str().unwrap()]);
                std::fs::rename(away.join(".git"), d.join("f/.git")).unwrap();
            }),
            ("a changed file", Stops, &|d, _| append(d, "f/a.txt")),
            ("a changed file below", Stops, &|d, _| append(d, "f/b/c.txt")),
            ("a staged change", Stops, &|d, _| {
                append(d, "f/a.txt");
                git_ok(d, &["add", "f/a.txt"]);
            }),
            ("a file staged as deleted", Stops, &|d, _| {
                git_ok(d, &["rm", "-q", "--cached", "f/a.txt"]);
            }),
            ("a new file staged", Stops, &|d, _| {
                write(d, "f/new.txt", "mine\n");
                git_ok(d, &["add", "f/new.txt"]);
            }),
            ("a file spelled in capitals", Stops, &|d, _| {
                git_ok(d, &["config", "core.ignorecase", "true"]);
                std::fs::rename(d.join("f/a.txt"), d.join("f/A.txt")).unwrap();
            }),
            ("the folder spelled in capitals", Stops, &|d, _| {
                git_ok(d, &["config", "core.ignorecase", "true"]);
                std::fs::rename(d.join("f"), d.join("g")).unwrap();
                std::fs::rename(d.join("g"), d.join("F")).unwrap();
            }),
        ],
        false,
        false,
    );
}

/// A link where the folder, or a folder in it, was: nothing is removed through it.
#[cfg(unix)]
#[test]
fn a_link_in_the_place_of_a_folder_that_becomes_a_submodule_stops_the_move() {
    use Expected::*;
    let away = |d: &Path, name: &str| {
        let to = d.parent().unwrap().join(format!("away-{}", d.file_name().unwrap().to_string_lossy()));
        std::fs::rename(d.join(name), &to).unwrap();
        std::os::unix::fs::symlink(&to, d.join(name)).unwrap();
        assert!(d.join(name).join(if name == "f" { "a.txt" } else { "c.txt" }).exists(), "fixture");
    };
    check(
        &[
            ("a link for the folder", Stops, &|d, _| away(d, "f")),
            ("a link for a folder in it", Stops, &|d, _| away(d, "f/b")),
            ("an untracked link in it", Stops, &|d, _| std::os::unix::fs::symlink("a.txt", d.join("f/l")).unwrap()),
        ],
        false,
        false,
    );
}

/// A folder with a submodule of its own that becomes one as a whole.
#[test]
fn a_folder_with_a_submodule_in_it_becomes_one_when_that_is_empty() {
    use Expected::*;
    check(
        &[
            ("not checked out", Same, &|_, _| {}),
            ("checked out", Stops, &|d, sub| {
                std::fs::remove_dir(d.join("f/in")).unwrap();
                git_ok(d, &["clone", "-q", sub.to_str().unwrap(), "f/in"]);
            }),
        ],
        false,
        true,
    );
}

/// The way back: a submodule that becomes a folder of files, with an empty folder or none there; what is in the folder
/// stops it.
#[test]
fn a_submodule_that_becomes_a_folder_gives_way_when_it_is_empty() {
    use Expected::*;
    check(
        &[
            ("not checked out", Same, &|_, _| {}),
            ("its folder gone", Same, &|d, _| std::fs::remove_dir(d.join("f")).unwrap()),
            ("checked out", Stops, &|d, sub| {
                std::fs::remove_dir(d.join("f")).unwrap();
                git_ok(d, &["clone", "-q", sub.to_str().unwrap(), "f"]);
            }),
            ("a file in it", Stops, &|d, _| write(d, "f/new.txt", "mine\n")),
            ("a file of the same name", Stops, &|d, _| write(d, "f/a.txt", "a\n")),
            ("an ignored file", Stops, &|d, _| write(d, "f/x.ig", "mine\n")),
            ("a file in its place", Stops, &|d, _| {
                std::fs::remove_dir(d.join("f")).unwrap();
                write(d, "f", "mine\n");
            }),
        ],
        true,
        false,
    );
}

/// A file (or a link) stands where the folder of a tracked file was: for Git the tracked file has changed, whatever the move
/// does with it, and the move stops. (A tracked file that is only missing does not stop it.)
#[test]
fn a_file_in_the_place_of_a_tracked_folder_stops_the_move() {
    let mut wrong = Vec::new();
    for becomes in ["nothing", "another text", "a file at the folder's name"] {
        for there in ["nothing", "a file", "an ignored file", "the tracked text", "a file, ignoring case", "a link"] {
            for action in ["switch", "fast-forward", "merge", "pick"] {
                if there == "a link" && cfg!(not(unix)) {
                    continue;
                }
                let sb = Sandbox::new("file_for_folder");
                let pair = Pair::empty(&sb);
                pair.both(|d| {
                    write(d, "f/b.txt", "b\n");
                    write(d, "other.txt", "other\n");
                    git_ok(d, &["add", "-A"]);
                    commit(d, T0, "base");
                    git_ok(d, &["switch", "-q", "-c", "side"]);
                    if becomes == "another text" {
                        write(d, "f/b.txt", "new\n");
                    } else {
                        git_ok(d, &["rm", "-q", "f/b.txt"]);
                        write(d, if becomes == "nothing" { "other.txt" } else { "f" }, "new\n");
                    }
                    git_ok(d, &["add", "-A"]);
                    commit(d, T0 + 60, "side");
                    git_ok(d, &["switch", "-q", "main"]);
                    if matches!(action, "merge" | "pick") {
                        write(d, "main.txt", "main\n");
                        git_ok(d, &["add", "-A"]);
                        commit(d, T0 + 120, "main");
                    }
                    std::fs::remove_dir_all(d.join("f")).unwrap();
                    match there {
                        "nothing" => {}
                        "the tracked text" => write(d, "f", "b\n"),
                        #[cfg(unix)]
                        "a link" => std::os::unix::fs::symlink("other.txt", d.join("f")).unwrap(),
                        _ => write(d, "f", "mine\n"),
                    }
                    if there == "an ignored file" {
                        write(&git_dir(d), "info/exclude", "/f\n");
                    }
                    if there.ends_with("ignoring case") {
                        git_ok(d, &["config", "core.ignorecase", "true"]);
                    }
                });
                let before = snapshot(&pair.native);
                let gits = by_git(&pair.git, action, T0 + 600);
                let ours = by_the_engine(&pair.native, action, T0 + 600);
                let after = snapshot(&pair.native);
                let right = if there == "nothing" {
                    gits.ok() && ours.is_ok() && snapshot(&pair.git) == after
                } else {
                    !gits.ok() && ours.is_err() && before == after
                };
                if !right {
                    let git = gits.text();
                    wrong.push(format!(
                        "{becomes}, {there}, {action}: Git {} {git:?}, the engine {ours:?}\n--- before:\n{before}\n--- after:\n{after}",
                        gits.code
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// The folder of a submodule has changed for Git, too, where a file stands in the place of a folder above it, whatever the
/// move does with the submodule: nothing is written. (The entry must not stay in the index either: the next commit would bring
/// the submodule back. As it stops, Git 2.56.1's `merge` deletes the file; the engine leaves it.)
///
/// A known difference on Windows: where two folders are missing below the file (`g/b/a`), Git does not see it there. It goes on, takes
/// the submodule out of the index and leaves the file. The engine stops as on the other systems.
#[test]
fn a_file_above_the_folder_of_a_submodule_stops_the_move() {
    const OTHER: &str = "2222222222222222222222222222222222222222";
    let mut rows: Vec<(&str, &str, &str, &str)> = Vec::new();
    for action in ["switch", "fast-forward", "merge", "pick", "apply", "abort a merge", "abort a pick"] {
        for there in ["nothing", "an empty folder", "a file", "an ignored file", "a file, ignoring case"] {
            rows.push(("g/a", "nothing", there, action));
        }
        rows.push(("g/b/a", "nothing", "a file", action));
        if !action.starts_with("abort") {
            rows.push(("g/a", "another commit", "a file", action));
            rows.push(("g/a", "a file", "a file", action));
        }
    }
    let mut wrong = Vec::new();
    for (path, becomes, there, action) in &rows {
        let sb = Sandbox::new("file_above_submodule");
        let pair = Pair::empty(&sb);
        pair.both(|d| {
            let point = |id: &str| git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},{path}")]);
            let change = || match *becomes {
                "another commit" => drop(point(OTHER)),
                "nothing" => drop(git_ok(d, &["update-index", "--force-remove", path])),
                _ => {
                    let text = git_ok(d, &["hash-object", "-w", "other.txt"]);
                    let entry = format!("100644,{},{path}", text.trim());
                    git_ok(d, &["update-index", "--add", "--cacheinfo", &entry]);
                }
            };
            write(d, "other.txt", "other\n");
            git_ok(d, &["add", "-A"]);
            // (what an abort takes away is what the other side brought)
            let brought = action.starts_with("abort");
            if !brought {
                point(COMMIT);
            }
            commit(d, T0, "base");
            git_ok(d, &["branch", "side"]);
            match *action {
                "apply" => {
                    std::fs::create_dir_all(d.join(path)).unwrap();
                    change();
                    if *becomes == "a file" {
                        std::fs::remove_dir(d.join(path)).unwrap();
                        write(d, path, "other\n");
                    }
                    // (Git makes no stash of a submodule alone)
                    write(d, "other.txt", "changed\n");
                    git_dated_ok(d, T0 + 60, &["stash", "push", "-q"]);
                }
                "switch" | "fast-forward" => {
                    git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/side"]);
                    change();
                    commit(d, T0 + 60, "side");
                }
                _ => {
                    let text = if brought { "main\n" } else { "other\n" };
                    write(d, "other.txt", text);
                    write(d, "main.txt", "main\n");
                    git_ok(d, &["add", "other.txt", "main.txt"]);
                    commit(d, T0 + 60, "main");
                    git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/side"]);
                    git_ok(d, &["read-tree", "side"]);
                    if brought {
                        write(d, "other.txt", "side\n");
                        git_ok(d, &["add", "other.txt"]);
                        point(COMMIT);
                    } else {
                        change();
                    }
                    commit(d, T0 + 120, "side");
                }
            }
            git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            git_ok(d, &["reset", "-q", "--hard"]);
            if brought {
                let way: &[&str] =
                    if action.ends_with("merge") { &["merge", "-q", "side"] } else { &["cherry-pick", "side"] };
                assert!(!git_dated_try(d, T0 + 180, way).ok(), "fixture: no conflict");
            }
            let _ = std::fs::remove_dir_all(d.join("g"));
            match *there {
                "nothing" => {}
                "an empty folder" => std::fs::create_dir_all(d.join(path)).unwrap(),
                _ => write(d, "g", "mine\n"),
            }
            if *there == "an ignored file" {
                write(&git_dir(d), "info/exclude", "/g\n");
            }
            if there.ends_with("ignoring case") {
                git_ok(d, &["config", "core.ignorecase", "true"]);
            }
        });
        let before = snapshot(&pair.native);
        let gits = by_git(&pair.git, action, T0 + 600);
        let ours = by_the_engine(&pair.native, action, T0 + 600);
        let after = snapshot(&pair.native);
        let git_goes_on = cfg!(windows) && *path == "g/b/a";
        let right = match (&ours, there.contains("file")) {
            (Ok(()), false) => gits.ok() && snapshot(&pair.git) == after,
            (Err(error), true) => {
                let named = error.to_string().contains(path);
                let gits_right = if git_goes_on {
                    gits.ok() && std::fs::read(pair.git.join("g")).is_ok_and(|text| text == b"mine\n")
                } else {
                    !gits.ok() && gits.text().contains(path)
                };
                // (what is staged in a stash makes Git's `reset` first, which leaves a line in the log of HEAD, also here; a
                // stash that makes a file of a submodule is refused before that)
                let refused_first = *becomes == "a file" && sgd_core::unsupported(error).is_some();
                let reset_first = *action == "apply" && !refused_first;
                let is_unchanged = match (reset_first, git_goes_on) {
                    (false, _) => after == before,
                    (true, false) => after == snapshot(&pair.git),
                    (true, true) => {
                        let is_reset = |line: &&str| line.ends_with("\treset: moving to HEAD");
                        after.lines().filter(|line| !is_reset(line)).eq(before.lines().filter(|line| !is_reset(line)))
                    }
                };
                gits_right && is_unchanged && named && pair.native.join("g").is_file()
            }
            _ => false,
        };
        if !right {
            let git = gits.text();
            wrong.push(format!(
                "{path}, {becomes}, {there}, {action}: Git {} {git:?}, the engine {ours:?}\n--- before:\n{before}\n--- after:\n{after}\n\
                 --- after Git's:\n{}",
                gits.code,
                snapshot(&pair.git)
            ));
        }
    }
    assert_eq!(rows.len(), 7 * 6 + 5 * 2);
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn a_file_that_becomes_a_submodule_gives_way_to_its_folder() {
    let mut wrong = Vec::new();
    for (kind, mode) in [("file", "100644"), ("program", "100755"), ("link", "120000")] {
        if cfg!(windows) && kind == "link" {
            continue;
        }
        for action in ["switch", "fast-forward", "merge", "pick"] {
            let sb = Sandbox::new("file_to_submodule");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                write(d, "other.txt", "other\n");
                write(d, "blob", "k.txt");
                let blob = git_ok(d, &["hash-object", "-w", "blob"]).trim().to_string();
                std::fs::remove_file(d.join("blob")).unwrap();
                git_ok(d, &["add", "other.txt"]);
                git_ok(d, &["update-index", "--add", "--cacheinfo", &format!("{mode},{blob},deep/sub")]);
                commit(d, T0, "base");
                git_ok(d, &["reset", "-q", "--hard"]);
                git_ok(d, &["branch", "side"]);
                if matches!(action, "merge" | "pick") {
                    write(d, "main.txt", "main\n");
                    git_ok(d, &["add", "main.txt"]);
                    commit(d, T0 + 60, "main");
                }
                // `side` is made without its working folder
                let main = git_ok(d, &["rev-parse", "main"]).trim().to_string();
                git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/side"]);
                git_ok(d, &["read-tree", "side"]);
                git_ok(d, &["update-index", "--cacheinfo", &format!("160000,{COMMIT},deep/sub")]);
                commit(d, T0 + 120, "side");
                git_ok(d, &["symbolic-ref", "HEAD", "refs/heads/main"]);
                git_ok(d, &["reset", "-q", "--hard", &main]);
                assert_ne!(stands(&d.join("deep/sub")), "nothing", "fixture");
            });
            let time = T0 + 600;
            assert!(by_git(&pair.git, action, time).ok(), "{kind}, {action}");
            let result = by_the_engine(&pair.native, action, time);
            let state = |d: &Path| {
                format!(
                    "{}; status {:?}; index {:?}",
                    stands(&d.join("deep/sub")),
                    git_dated_try(d, time, &["status", "--porcelain"]).text(),
                    git_ok(d, &["ls-files", "-s"])
                )
            };
            let (gits, ours) = (state(&pair.git), state(&pair.native));
            if gits != ours || result.is_err() {
                wrong.push(format!("{kind}, {action}: {result:?}\n  Git: {gits}\n  the engine: {ours}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// A new file is staged and then gone from the disk, and the other branch brings a folder at its name, or a file at the
/// name of its folder. The index cannot hold both. Git goes on: the staged file leaves the index without a word, or the
/// file that the branch brought is staged as deleted. The engine stops, names the file and leaves everything as it was.
#[test]
fn a_staged_file_gone_from_the_disk_stops_a_move_that_brings_a_folder_or_a_file_at_its_name() {
    let mut wrong = Vec::new();
    for (theirs, staged) in [("x/f", "x"), ("x", "x/f")] {
        for action in ["switch", "fast-forward"] {
            let sb = Sandbox::new("staged_and_gone");
            let pair = Pair::empty(&sb);
            pair.both(|d| {
                write(d, "base", "1\n");
                git_ok(d, &["add", "-A"]);
                commit(d, T0, "base");
                git_ok(d, &["switch", "-q", "-c", "side"]);
                write(d, theirs, "theirs\n");
                git_ok(d, &["add", "-A"]);
                commit(d, T0 + 60, "side");
                git_ok(d, &["switch", "-q", "main"]);
                write(d, staged, "mine\n");
                git_ok(d, &["add", staged]);
                if staged == "x" {
                    std::fs::remove_file(d.join("x")).unwrap();
                } else {
                    std::fs::remove_dir_all(d.join("x")).unwrap();
                }
            });
            let entry = git_ok(&pair.native, &["ls-files", "-s", "--", staged]);
            assert!(!entry.is_empty(), "fixture");
            let before = whole_state(&pair.native);
            let gits = by_git(&pair.git, action, T0 + 600);
            let ours = by_the_engine(&pair.native, action, T0 + 600);
            // what Git does with it, so that a Git which does otherwise is noticed
            let status = git_ok(&pair.git, &["status", "--porcelain"]);
            let gits_way = if staged == "x" { "" } else { "D  x\nAD x/f\n" };
            let said = ours.as_ref().err().map(|error| format!("{error:#}")).unwrap_or_default();
            if !gits.ok()
                || status != gits_way
                || !said.contains("a staged change lies where a folder becomes a file")
                || !said.contains(staged)
                || whole_state(&pair.native) != before
                || git_ok(&pair.native, &["ls-files", "-s", "--", staged]) != entry
            {
                wrong.push(format!(
                    "{staged} is staged, {theirs} comes, {action}: Git {} {:?}, its status {status:?}; the engine {ours:?}\n--- before:\n{before}\n--- after:\n{}",
                    gits.code,
                    gits.text(),
                    whole_state(&pair.native)
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}
