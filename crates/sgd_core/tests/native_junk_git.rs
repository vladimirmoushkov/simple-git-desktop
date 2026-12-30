//! A folder of the checkout with a `.git` in it: when it is a repository of its own (one row, one pointer), and when its
//! files are listed and staged like others. A submodule or a worktree that was copied or moved leaves a `.git` that leads
//! nowhere. Each kind of `.git` is made for Git and for the engine, and both are asked the same.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use support::*;

/// Makes `.git` in the folder; `other` is a place outside the checkout.
type Make = fn(&Path, &Path);

/// A copy of the folder that `make` made the first time. (To start Git for each of some hundred checkouts takes minutes on
/// Windows.)
fn copy_of(name: &str, make: impl FnOnce(&Path), to: &Path) {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
            let to = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to);
            } else {
                std::fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let from = environment().root.join(name);
    {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        if !from.exists() {
            std::fs::create_dir_all(&from).unwrap();
            make(&from);
        }
    }
    copy(&from, to);
}

fn repository(at: &Path) {
    let make = |at: &Path| {
        git_ok(at, &["init", "-q", "-b", "main"]);
        git_dated_ok(at, T0, &["commit", "-q", "--allow-empty", "-m", "inner"]);
    };
    copy_of("an inner repository", make, at);
}

fn named(text: &str, folder: &Path, other: &Path) {
    repository(other);
    write(folder, ".git", &text.replace("OTHER", &other.join(".git").to_string_lossy().replace('\\', "/")));
}

/// `more` stands behind the name of the folder that holds the Git folder.
fn on_the_way(more: &str, folder: &Path, other: &Path) {
    let other_text = other.to_string_lossy().replace('\\', "/");
    named(&format!("gitdir: {other_text}{more}/.git\n"), folder, other);
}

fn with_head(folder: &Path, text: &str) {
    repository(folder);
    write(folder, ".git/HEAD", text);
}

fn without(folder: &Path, name: &str) {
    repository(folder);
    let gone = folder.join(".git").join(name);
    if gone.is_dir() { std::fs::remove_dir_all(gone) } else { std::fs::remove_file(gone) }.unwrap();
}

fn digits(text: &str) -> String {
    text.repeat(common::id_digits())
}

/// A Git folder without objects and references of its own; `commondir` holds `text`, with `OTHER` for the Git folder that
/// has them.
fn shared(folder: &Path, other: &Path, text: &str) {
    repository(other);
    repository(folder);
    for name in ["objects", "refs"] {
        std::fs::remove_dir_all(folder.join(".git").join(name)).unwrap();
    }
    write(folder, ".git/commondir", &text.replace("OTHER", &other.join(".git").to_string_lossy()));
}

const KINDS: &[(&str, Make)] = &[
    ("a file with junk", |n, _| write(n, ".git", "junk\n")),
    ("an empty file", |n, _| write(n, ".git", "")),
    ("gitdir: nowhere", |n, _| write(n, ".git", "gitdir: nowhere\n")),
    ("gitdir: and no name", |n, _| write(n, ".git", "gitdir: \n")),
    ("gitdir: the folder itself", |n, _| write(n, ".git", "gitdir: .\n")),
    ("gitdir: a plain folder", |n, other| {
        std::fs::create_dir_all(other).unwrap();
        write(n, ".git", &format!("gitdir: {}\n", other.to_string_lossy().replace('\\', "/")));
    }),
    ("gitdir: a repository", |n, other| named("gitdir: OTHER\n", n, other)),
    ("gitdir: a repository, no line end", |n, other| named("gitdir: OTHER", n, other)),
    ("gitdir: a repository, Windows line end", |n, other| named("gitdir: OTHER\r\n", n, other)),
    ("gitdir: a repository, more line ends", |n, other| named("gitdir: OTHER\n\n\n", n, other)),
    ("gitdir: a repository, a space too few", |n, other| named("gitdir:OTHER\n", n, other)),
    ("gitdir: a repository, a space too many", |n, other| named("gitdir:  OTHER\n", n, other)),
    ("gitdir: a repository, a space behind it", |n, other| named("gitdir: OTHER \n", n, other)),
    ("gitdir: a repository, a dot behind it", |n, other| named("gitdir: OTHER.\n", n, other)),
    ("gitdir: a repository, a slash behind it", |n, other| named("gitdir: OTHER/\n", n, other)),
    ("gitdir: a repository, a slash and a dot behind it", |n, other| named("gitdir: OTHER/.\n", n, other)),
    ("gitdir: a repository, a space on the way", |n, other| on_the_way(" ", n, other)),
    ("gitdir: a repository, a dot on the way", |n, other| on_the_way(".", n, other)),
    ("gitdir: a repository, a second line", |n, other| named("gitdir: OTHER\nmore\n", n, other)),
    ("Gitdir: a repository", |n, other| named("Gitdir: OTHER\n", n, other)),
    ("a line before gitdir:", |n, other| named("\ngitdir: OTHER\n", n, other)),
    ("a linked worktree", |n, other| {
        repository(other);
        git_ok(other, &["worktree", "add", "-q", "--detach", n.to_str().unwrap()]);
    }),
    ("a linked worktree whose repository was moved", |n, other| {
        repository(other);
        git_ok(other, &["worktree", "add", "-q", "--detach", n.to_str().unwrap()]);
        std::fs::rename(other, other.with_extension("moved")).unwrap();
    }),
    ("an empty folder", |n, _| std::fs::create_dir_all(n.join(".git")).unwrap()),
    ("a folder with junk", |n, _| write(n, ".git/junk", "junk\n")),
    ("a folder with HEAD alone", |n, _| write(n, ".git/HEAD", "ref: refs/heads/main\n")),
    ("a repository", |n, _| repository(n)),
    ("a repository without a commit", |n, _| {
        std::fs::create_dir_all(n).unwrap();
        git_ok(n, &["init", "-q", "-b", "main"]);
    }),
    ("a repository without HEAD", |n, _| without(n, "HEAD")),
    ("a repository without objects", |n, _| without(n, "objects")),
    ("a repository without refs", |n, _| without(n, "refs")),
    ("a repository without config", |n, _| without(n, "config")),
    ("a repository with a config of junk", |n, _| {
        repository(n);
        write(n, ".git/config", "[junk\n");
    }),
    ("a repository of a format nobody knows", |n, _| {
        repository(n);
        write(n, ".git/config", "[core]\n\trepositoryformatversion = 99\n");
    }),
    ("a repository with an extension nobody knows", |n, _| {
        repository(n);
        write(n, ".git/config", "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tnosuch = 1\n");
    }),
    ("a repository with the other object names", |n, _| {
        std::fs::create_dir_all(n).unwrap();
        let format = if common::id_digits() == 40 { "sha256" } else { "sha1" };
        git_ok(n, &["init", "-q", "-b", "main", &format!("--object-format={format}")]);
        git_dated_ok(n, T0, &["commit", "-q", "--allow-empty", "-m", "inner"]);
    }),
    ("a repository with a reftable", |n, _| {
        std::fs::create_dir_all(n).unwrap();
        git_ok(n, &["init", "-q", "-b", "main", "--ref-format=reftable"]);
        git_dated_ok(n, T0, &["commit", "-q", "--allow-empty", "-m", "inner"]);
    }),
    ("HEAD: junk", |n, _| with_head(n, "junk\n")),
    ("HEAD: empty", |n, _| with_head(n, "")),
    ("HEAD: a branch that is not there", |n, _| with_head(n, "ref: refs/heads/none\n")),
    ("HEAD: no line end", |n, _| with_head(n, "ref: refs/heads/main")),
    ("HEAD: no space", |n, _| with_head(n, "ref:refs/heads/main\n")),
    ("HEAD: more space", |n, _| with_head(n, "ref: \t refs/heads/main\n")),
    ("HEAD: space before", |n, _| with_head(n, " ref: refs/heads/main\n")),
    ("HEAD: other capitals", |n, _| with_head(n, "Ref: refs/heads/main\n")),
    ("HEAD: a name outside refs", |n, _| with_head(n, "ref: heads/main\n")),
    ("HEAD: refs and no more", |n, _| with_head(n, "ref: refs\n")),
    ("HEAD: an id that is missing", |n, _| with_head(n, &format!("{}\n", digits("a")))),
    ("HEAD: an id in capitals", |n, _| with_head(n, &format!("{}\n", digits("A")))),
    ("HEAD: an id and more", |n, _| with_head(n, &format!("{} more\n", digits("a")))),
    ("HEAD: 39 digits", |n, _| with_head(n, &format!("{}\n", "a".repeat(39)))),
    ("HEAD: a folder", |n, _| {
        without(n, "HEAD");
        std::fs::create_dir(n.join(".git/HEAD")).unwrap();
    }),
    ("objects: a file", |n, _| {
        without(n, "objects");
        write(n, ".git/objects", "junk\n");
    }),
    ("refs: a file", |n, _| {
        without(n, "refs");
        write(n, ".git/refs", "junk\n");
    }),
    ("commondir: another repository", |n, other| shared(n, other, "OTHER\n")),
    ("commondir: another repository, no line end", |n, other| shared(n, other, "OTHER")),
    ("commondir: another repository, a space behind it", |n, other| shared(n, other, "OTHER \n")),
    ("commondir: another repository, a dot behind it", |n, other| shared(n, other, "OTHER.\n")),
    ("commondir: another repository, a slash behind it", |n, other| shared(n, other, "OTHER/\n")),
    ("commondir: nowhere", |n, other| shared(n, other, "nowhere\n")),
    ("commondir: a second line", |n, other| shared(n, other, "OTHER\nmore\n")),
];

/// The kinds that need links or rights as Unix has them.
#[cfg(unix)]
const UNIX_KINDS: &[(&str, Make)] = {
    fn link(target: &Path, folder: &Path, name: &str) {
        std::fs::create_dir_all(folder).unwrap();
        std::os::unix::fs::symlink(target, folder.join(name)).unwrap();
    }
    fn rights(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    }
    &[
        ("a link to a repository", |n, other| {
            repository(other);
            link(&other.join(".git"), n, ".git");
        }),
        ("a link to nothing", |n, _| link(Path::new("nowhere"), n, ".git")),
        ("a link to a plain folder", |n, _| link(Path::new(".."), n, ".git")),
        ("HEAD: a link to a branch", |n, _| {
            without(n, "HEAD");
            link(Path::new("refs/heads/main"), &n.join(".git"), "HEAD");
        }),
        ("HEAD: a link to a file that would do", |n, _| {
            repository(n);
            std::fs::rename(n.join(".git/HEAD"), n.join(".git/OTHER")).unwrap();
            link(Path::new("OTHER"), &n.join(".git"), "HEAD");
        }),
        ("HEAD: closed", |n, _| {
            repository(n);
            rights(&n.join(".git/HEAD"), 0);
        }),
        ("a repository that is closed", |n, _| {
            repository(n);
            rights(&n.join(".git"), 0);
        }),
        ("objects: a link to a folder", |n, _| {
            without(n, "objects");
            link(Path::new("refs"), &n.join(".git"), "objects");
        }),
        ("objects: closed", |n, _| {
            repository(n);
            rights(&n.join(".git/objects"), 0o644);
        }),
        ("objects: to be entered, not to be listed", |n, _| {
            repository(n);
            rights(&n.join(".git/objects"), 0o111);
        }),
    ]
};
#[cfg(not(unix))]
const UNIX_KINDS: &[(&str, Make)] = &[];

/// A known difference on Windows: Git takes a file in the place of `objects` or `refs` for that folder there, so it lists such a
/// repository as one row, and stages a pointer for it (an error where `refs` is the file). The engine shows and stages the files, as
/// it and Git do on every other system: the repository is broken. So on Windows it is held against what Git does where that
/// folder is missing.
fn made_for_git(kind: &str, make: Make) -> Make {
    match kind {
        "objects: a file" if cfg!(windows) => |n, _| without(n, "objects"),
        "refs: a file" if cfg!(windows) => |n, _| without(n, "refs"),
        _ => make,
    }
}

fn kinds() -> impl Iterator<Item = &'static (&'static str, Make)> {
    KINDS.iter().chain(UNIX_KINDS)
}

/// What the last commit has at `n`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Was {
    Nothing,
    /// The file `n/tracked`, which is still there.
    FileInIt,
    /// A file `n`, which is gone.
    File,
}

fn checkout(d: &Path, make: Make, was: Was) {
    let base = |d: &Path| {
        write(d, "a.txt", "a\n");
        write(d, ".gitignore", "*.ign\n");
        match was {
            Was::Nothing => {}
            Was::FileInIt => write(d, "n/tracked", "tracked\n"),
            Was::File => write(d, "n", "a file\n"),
        }
        git_ok(d, &["init", "-q", "-b", "main"]);
        for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
            git_ok(d, &["config", key, value]);
        }
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        match was {
            Was::Nothing => {}
            Was::FileInIt => std::fs::remove_dir_all(d.join("n")).unwrap(),
            Was::File => std::fs::remove_file(d.join("n")).unwrap(),
        }
    };
    copy_of(&format!("a checkout, {was:?}"), base, d);
    make(&d.join("n"), &beside(d));
    if was == Was::FileInIt {
        write(d, "n/tracked", "tracked\n");
    }
    write(d, "n/loose", "loose\n");
    write(d, "n/sub/deep", "deep\n");
    write(d, "n/x.ign", "ignored\n");
}

fn beside(d: &Path) -> PathBuf {
    d.with_file_name(format!("{}-other", d.file_name().unwrap().to_str().unwrap()))
}

/// So that the sandbox can be deleted.
fn open_again(d: &Path) {
    #[cfg(unix)]
    for name in ["n/.git", "n/.git/HEAD", "n/.git/objects"] {
        if d.join(name).symlink_metadata().is_ok_and(|found| !found.is_symlink()) {
            let _ = std::fs::set_permissions(d.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755));
        }
    }
    #[cfg(not(unix))]
    let _ = d;
}

/// The rows of `git status`, or that it stops.
fn rows_of_git(d: &Path) -> Vec<String> {
    let said = git_try(d, &["status", "--porcelain=v1", "--untracked-files=all"]);
    if !said.ok() {
        return vec!["stops".into()];
    }
    let mut rows: Vec<String> = said.stdout.lines().map(|line| line.trim_end().to_string()).collect();
    rows.sort();
    rows
}

fn rows_of_the_engine(d: &Path) -> Vec<String> {
    let git = native();
    let status = git.status(&git.open(d).unwrap()).unwrap();
    if let Some(refused) = status.refused {
        return vec![format!("refused: {refused}")];
    }
    let code = |code: char| if code == '.' { ' ' } else { code };
    let rows = status.changes.iter().map(|c| format!("{}{} {}", code(c.index_code), code(c.worktree_code), c.path));
    let unread = status.unread.iter().map(|file| format!("unread {} ({})", file.path, file.reason));
    let mut rows: Vec<String> = rows.chain(unread).collect();
    rows.sort();
    rows
}

#[test]
fn the_files_beside_a_git_that_is_no_repository_are_listed_as_by_git() {
    let mut wrong = Vec::new();
    let (mut closed, mut open) = (0, 0);
    for (kind, make) in kinds() {
        for was in [Was::Nothing, Was::FileInIt, Was::File] {
            let sb = Sandbox::new("junk_git_status");
            let pair = Pair { git: sb.path("git"), native: sb.path("native") };
            checkout(&pair.git, made_for_git(kind, *make), was);
            checkout(&pair.native, *make, was);
            let (gits, ours) = (rows_of_git(&pair.git), rows_of_the_engine(&pair.native));
            if cfg!(windows) && kind.ends_with(": a file") && was == Was::Nothing {
                assert_eq!(rows_of_git(&pair.native), ["?? n/"], "{kind}: no difference any more, see `made_for_git`");
            }
            if was == Was::Nothing {
                closed += usize::from(gits == ["?? n/"]);
                open += usize::from(gits == ["?? n/loose", "?? n/sub/deep"]);
            }
            // (known: a tracked file whose place a repository has is one row to Git, " T n", or " D n" where that has no
            // commit; the engine has the deleted file and the repository)
            let is_known = was == Was::File && !gits.contains(&"?? n/loose".into()) && ours == [" D n", "?? n/"];
            if gits != ours && !is_known {
                wrong.push(format!("{kind}, {was:?}: Git {gits:?}, the engine {ours:?}"));
            }
            pair.both(open_again);
        }
    }
    assert_eq!(closed + open, kinds().count(), "fixture: each kind is one of the two");
    assert!(closed > 20 && open > 20, "fixture: {closed} repositories, {open} others");
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// Repositories without a commit that can be read: Git makes a pointer to the id that HEAD has, there or not.
const WITHOUT_A_COMMIT: &[&str] = &[
    "HEAD: no space",
    "HEAD: more space",
    "HEAD: an id that is missing",
    "HEAD: an id in capitals",
    "HEAD: an id and more",
    "objects: a link to a folder",
];

/// What the engine refuses by name where Git stages.
fn refused_here(kind: &str, was: Was, way: &str) -> Option<&'static str> {
    match (was, way) {
        (_, "one file") | (Was::FileInIt, "all") => None,
        (Was::FileInIt | Was::File, _) => Some("n is a repository and the index also has files of the same name"),
        (Was::Nothing, _) => WITHOUT_A_COMMIT.contains(&kind).then_some("does not have a commit checked out"),
    }
}

#[test]
fn the_files_beside_a_git_that_is_no_repository_are_staged_as_by_git() {
    let mut wrong = Vec::new();
    for (kind, make) in kinds() {
        let mut is_repository = false;
        for was in [Was::Nothing, Was::FileInIt, Was::File] {
            let sb = Sandbox::new("junk_git_stage");
            let pair = Pair { git: sb.path("git"), native: sb.path("native") };
            checkout(&pair.git, made_for_git(kind, *make), was);
            checkout(&pair.native, *make, was);
            if was == Was::Nothing {
                is_repository = rows_of_git(&pair.git) == ["?? n/"];
            }
            let index = |d: &Path| git_ok(d, &["ls-files", "-s"]);
            let (of_git, of_native) = (index_bytes(&pair.git), index_bytes(&pair.native));
            for way in ["one file", "the folder", "all"] {
                std::fs::write(git_dir(&pair.git).join("index"), &of_git).unwrap();
                std::fs::write(git_dir(&pair.native).join("index"), &of_native).unwrap();
                let args: &[&str] = match way {
                    "one file" => &["add", "--", "n/loose"],
                    "the folder" => &["add", "--", "n"],
                    _ => &["add", "-A"],
                };
                let gits = git_try(&pair.git, args);
                let git = native();
                let at = git.open(&pair.native).unwrap();
                let ours = git.status(&at).and_then(|status| {
                    let of = |path: &str| sgd_core::Change { path: path.into(), ..status.changes[0].clone() };
                    let chosen = match way {
                        "one file" => vec![of("n/loose")],
                        "the folder" => vec![of("n")],
                        _ => status.changes.clone(),
                    };
                    git.stage(&at, &chosen)
                });
                let is_unchanged = index_bytes(&pair.native) == of_native;
                let refused = if is_repository { refused_here(kind, was, way) } else { None };
                let right = match (&ours, refused) {
                    (Err(error), Some(text)) => error.to_string().contains(text) && is_unchanged,
                    (Ok(()), None) => gits.ok() && index(&pair.git) == index(&pair.native),
                    (Err(_), None) => !gits.ok() && is_unchanged,
                    (Ok(()), Some(_)) => false,
                };
                if !right {
                    wrong.push(format!(
                        "{kind}, {was:?}, {way}: Git {}\n{}the engine {ours:?}\n{}",
                        gits.text(),
                        index(&pair.git),
                        index(&pair.native)
                    ));
                }
            }
            pair.both(open_again);
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

const NOTICE: &str = "n was not stashed: there is a .git in it that is not a working repository";

/// Git stashes the files beside a `.git` that is no repository and deletes them. They stay here, and the result names the
/// folder: what a person has there may be the last copy of a submodule or a worktree that was moved. Beside a tracked file
/// both take them, and both leave a repository alone.
#[test]
fn a_stash_leaves_a_folder_with_a_git_as_it_is_and_names_it() {
    let mut wrong = Vec::new();
    let mut named = 0;
    for (kind, make) in kinds() {
        for was in [Was::Nothing, Was::FileInIt] {
            for more in [true, false] {
                if was == Was::FileInIt && !more {
                    continue;
                }
                let sb = Sandbox::new("junk_git_stash");
                let pair = Pair { git: sb.path("git"), native: sb.path("native") };
                checkout(&pair.git, made_for_git(kind, *make), was);
                checkout(&pair.native, *make, was);
                pair.both(|d| {
                    if more {
                        write(d, "a.txt", "changed\n");
                        write(d, "new.txt", "new\n");
                    }
                });
                let gits_rows = rows_of_git(&pair.git);
                let is_repository = gits_rows.iter().any(|row| row == "?? n/");
                let files = worktree_files(&pair.native);
                let gits = git_dated_try(&pair.git, T0 + 60, &["stash", "push", "-q", "-u"]);
                let git = native_dated(T0 + 60);
                let at = git.open(&pair.native).unwrap();
                let ours = git.stash(&at, None, true, &sgd_core::Cancel::new());
                let stashed = |d: &Path| git_try(d, &["ls-tree", "-r", "--name-only", "refs/stash^3"]).stdout;
                let told = ours.as_ref().map(|done| (done.created, done.left.clone(), done.with_a_git.clone()));
                let right = if was == Was::FileInIt || is_repository {
                    let left: Vec<String> = if is_repository { vec!["n/".into()] } else { Vec::new() };
                    gits.ok()
                        && matches!(&told, Ok((true, told, none)) if *told == left && none.is_empty())
                        && stashed(&pair.git) == stashed(&pair.native)
                        && worktree_files(&pair.git) == worktree_files(&pair.native)
                } else {
                    named += 1;
                    let kept = worktree_files(&pair.native);
                    matches!(&told, Ok((made, left, told)) if *made == more && left.is_empty() && told == &["n/"])
                        && ours.as_ref().is_ok_and(|done| done.notices() == [NOTICE])
                        && pair.native.join("n/.git").symlink_metadata().is_ok()
                        && ["n/loose", "n/sub/deep", "n/x.ign"]
                            .iter()
                            .all(|name| kept.lines().any(|line| line.starts_with(&format!("{name} "))))
                        && if more { stashed(&pair.native) == "new.txt\n" } else { files == kept }
                };
                if !right {
                    let after = worktree_files(&pair.native);
                    wrong.push(format!(
                        "{kind}, {was:?}, more {more}: Git {:?}, the engine {told:?}\n{after}",
                        gits.text()
                    ));
                }
                pair.both(open_again);
            }
        }
    }
    assert!(named > 40, "fixture: {named} rows with such a folder");
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// A folder with a `.git` stands where a tracked file was. The stash would have to put the file back and has no place for the
/// folder: Git deletes it, a whole repository too ("Ignoring path n/"). Here nothing is changed.
#[test]
fn a_stash_never_puts_a_file_in_the_place_of_a_folder_with_a_git() {
    let mut wrong = Vec::new();
    for (kind, make) in kinds() {
        for untracked in [true, false] {
            let sb = Sandbox::new("junk_git_place");
            let d = sb.path("checkout");
            checkout(&d, *make, Was::File);
            let state = || (worktree_files(&d), index_bytes(&d), d.join("n/.git").symlink_metadata().is_ok());
            let before = state();
            let git = native_dated(T0 + 60);
            let at = git.open(&d).unwrap();
            let ours = git.stash(&at, None, untracked, &sgd_core::Cancel::new());
            let after = state();
            if ours.is_ok() || before != after || git_try(&d, &["rev-parse", "-q", "--verify", "refs/stash"]).ok() {
                wrong.push(format!("{kind}, untracked {untracked}: {ours:?}\n{}", after.0));
            }
            open_again(&d);
        }
    }
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The deleted file whose name such a folder has is shown as deleted, as by Git; a repository in its place is the refusal
/// that `docs/REFUSALS.md` names.
#[test]
fn a_file_whose_name_such_a_folder_has_is_compared_as_deleted() {
    let mut wrong = Vec::new();
    let mut shown = 0;
    for (kind, make) in kinds() {
        let sb = Sandbox::new("junk_git_patch");
        let pair = Pair { git: sb.path("git"), native: sb.path("native") };
        checkout(&pair.git, made_for_git(kind, *make), Was::File);
        checkout(&pair.native, *make, Was::File);
        let is_repository = !rows_of_git(&pair.git).contains(&"?? n/loose".to_string());
        let git = native();
        let at = git.open(&pair.native).unwrap();
        let asked = |directory: &Path| sgd_core::DiffRequest {
            directory: directory.to_path_buf(),
            path: "n".into(),
            old_path: None,
            kind: sgd_core::DiffKind::Worktree,
            commit: None,
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        let ours = git.patch(&at, &asked(at.command_directory()));
        let right = match (&ours, is_repository) {
            (Ok(lines), false) => {
                shown += 1;
                *lines == common::oracle::patch_lines(&common::oracle::diff(&asked(&pair.git), true).unwrap())
                    && !lines.is_empty()
            }
            (Err(error), true) => error.to_string().contains("changed between a file, a link and a submodule"),
            _ => false,
        };
        if !right {
            wrong.push(format!("{kind}: {ours:?}"));
        }
        pair.both(open_again);
    }
    assert!(shown > 20, "fixture: {shown} folders without a repository");
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn also_with_sha256_names() {
    // (what decides is the same; the rest would take as long again)
    common::these_with_sha256_names(&["listed_as_by_git", "compared_as_deleted"], &[]);
}
