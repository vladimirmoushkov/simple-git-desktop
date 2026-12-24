//! Switch, fast-forward and pull in a sparse checkout, against Git: the same action in two copies of a disposable
//! repository, then the entries with their skip-worktree bits, the working folder, HEAD and the status are compared.
//!
//! In some of these cases Git ends well and a person's untracked file is gone or overwritten ([`Case::lost`]). The built-in
//! engine has to refuse there, name the file and change nothing.
//!
//! [`git_does_what_the_cases_say`] and the two `..._can_be_met` run without our engine. The other two wait for the code (`refuse_sparse_checkout` still
//! refuses these three) and are ignored until then. The generated one reads `SPARSE_SWITCH_SEED` and `SPARSE_SWITCH_ROUNDS`.

#[path = "common/mod.rs"]
mod common;
#[path = "native_write/rawindex.rs"]
#[allow(dead_code)]
mod rawindex;
#[path = "native_local_writes/support.rs"]
mod support;

use rawindex::RawIndex;
use sgd_core::Cancel;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use support::*;

const CONE: &str = "/*\n!/*/\n/in/\n";
/// [`CONE`] and the folder that it leaves out.
const WIDE: &str = "/*\n!/*/\n/in/\n/out/\n";
/// [`CONE`] without `in/deep`.
const NARROW: &str = "/*\n!/*/\n/in/\n!/in/*/\n";
const MINE: &str = "mine\n";

/// `main`: `top.txt` and `in/` are in the checkout of [`CONE`], `out/` is not.
const FILES: [(&str, &str); 6] = [
    ("top.txt", "top\n"),
    ("in/a.txt", "a\n"),
    ("in/deep/b.txt", "b\n"),
    ("out/c.txt", "c\n"),
    ("out/d.txt", "d\n"),
    ("out/deep/e.txt", "e\n"),
];

type Setup = fn(&Path);

/// What is done, always from `main`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Switch(&'static str),
    /// `git merge --ff-only`, the app's merge of a branch that is ahead.
    Forward(&'static str),
    /// From a repository beside the checkout whose `main` is `many`.
    Pull,
}
use Act::{Forward, Pull, Switch};

struct Case {
    name: &'static str,
    setup: Setup,
    acts: &'static [Act],
    /// The file Git names when it refuses.
    refused: Option<&'static str>,
    /// The untracked file that Git overwrites or removes although it ends well.
    lost: Option<&'static str>,
    /// The files that Git's warnings name (left despite the patterns, or already present).
    warned: &'static [&'static str],
}

const fn case(name: &'static str, acts: &'static [Act], setup: Setup) -> Case {
    Case { name, setup, acts, refused: None, lost: None, warned: &[] }
}

impl Case {
    const fn refused(mut self, file: &'static str) -> Case {
        self.refused = Some(file);
        self
    }
    const fn lost(mut self, file: &'static str) -> Case {
        self.lost = Some(file);
        self
    }
    const fn warned(mut self, files: &'static [&'static str]) -> Case {
        self.warned = files;
        self
    }
}

const MANY: &[Act] = &[Switch("many"), Forward("many"), Pull];
const SAME: &[Act] = &[Switch("same")];
const TO_MANY: &[Act] = &[Switch("many")];

fn patterns(d: &Path, cone: bool, text: &str) {
    git_ok(d, &["config", "core.sparseCheckoutCone", if cone { "true" } else { "false" }]);
    std::fs::write(git_dir(d).join("info/sparse-checkout"), text).unwrap();
}

fn ignore(d: &Path, line: &str) {
    std::fs::write(git_dir(d).join("info/exclude"), format!("{line}\n")).unwrap();
}

fn expect_files(d: &Path) {
    git_ok(d, &["config", "sparse.expectFilesOutsideOfPatterns", "true"]);
}

/// Stages `text` for `name` and takes the file away again.
fn staged_only(d: &Path, name: &str, text: &str) {
    write(d, name, text);
    git_ok(d, &["add", "--sparse", name]);
    std::fs::remove_file(d.join(name)).unwrap();
}

fn cases() -> Vec<Case> {
    vec![
        case("nothing special", MANY, |_| ()),
        case("untracked file where a new file comes, outside", MANY, |d| write(d, "out/new.txt", MINE)),
        case("the same with the text that comes", MANY, |d| write(d, "out/new.txt", "new\n")),
        case("ignored file where a new file comes, outside", MANY, |d| {
            write(d, "out/new.txt", MINE);
            ignore(d, "new.txt");
        }),
        case("untracked folder where a new file comes, outside", MANY, |d| write(d, "out/new.txt/own.txt", MINE)),
        case("untracked file where a new file comes, inside", MANY, |d| write(d, "in/new.txt", MINE))
            .lost("in/new.txt")
            .warned(&["in/new.txt"]),
        case("untracked folder where a new file comes, inside", MANY, |d| write(d, "in/new.txt/own.txt", MINE))
            .lost("in/new.txt/own.txt"),
        case("ignored file where a new file comes, inside", TO_MANY, |d| {
            write(d, "in/new.txt", MINE);
            ignore(d, "new.txt");
        }),
        case("left-out file there again, edited, and it changes", MANY, |d| write(d, "out/c.txt", MINE))
            .refused("out/c.txt"),
        case("left-out file there again, edited, and it stays", MANY, |d| write(d, "out/deep/e.txt", MINE))
            .warned(&["out/deep/e.txt"]),
        case("left-out file there again, clean, and it changes", MANY, |d| write(d, "out/c.txt", "c\n")),
        case("left-out file there again, clean, and it stays", MANY, |d| write(d, "out/deep/e.txt", "e\n")),
        case("left-out file there again as it will be", TO_MANY, |d| write(d, "out/c.txt", "c2\n"))
            .refused("out/c.txt"),
        case("left-out file there again, edited, and it goes", MANY, |d| write(d, "out/d.txt", MINE))
            .refused("out/d.txt"),
        case("left-out file there again, clean, and it goes", MANY, |d| write(d, "out/d.txt", "d\n")),
        case("two left-out files edited, one changes", MANY, |d| {
            write(d, "out/c.txt", MINE);
            write(d, "out/deep/e.txt", MINE);
        })
        .refused("out/c.txt"),
        case("untracked file beside left-out files", &[Switch("many"), Forward("many"), Switch("gone")], |d| {
            write(d, "out/own.txt", MINE)
        }),
        case("a folder in the place of a left-out file", MANY, |d| write(d, "out/c.txt/own.txt", MINE))
            .refused("out/c.txt"),
        case("untracked file in the place of the folder outside", &[Switch("many"), Switch("same")], |d| {
            write(d, "out", MINE)
        }),
        case("the same, and a file comes there", &[Switch("filled")], |d| write(d, "out", MINE))
            .lost("out")
            .warned(&["out"]),
        case("a file comes where the folder outside is", &[Switch("filled")], |_| ()),
        case("the same with an untracked file in it", &[Switch("filled")], |d| write(d, "out/own.txt", MINE))
            .lost("out/own.txt"),
        case("the same with an edited left-out file in it", &[Switch("filled")], |d| write(d, "out/c.txt", MINE))
            .refused("out/c.txt"),
        case("renames across the border", &[Switch("renamed")], |_| ()),
        case("the same, the one that leaves is edited", &[Switch("renamed")], |d| write(d, "in/a.txt", MINE))
            .refused("in/a.txt"),
        case("the same, an untracked file where the other comes", &[Switch("renamed")], |d| write(d, "in/c.txt", MINE))
            .lost("in/c.txt")
            .warned(&["in/c.txt"]),
        case("patterns now hold the folder outside", &[Switch("same"), Switch("many"), Forward("many")], |d| {
            patterns(d, true, WIDE)
        }),
        case("the same, an edited file there stays", SAME, |d| {
            patterns(d, true, WIDE);
            write(d, "out/c.txt", MINE);
        }),
        case("the same, an edited file there changes", TO_MANY, |d| {
            patterns(d, true, WIDE);
            write(d, "out/c.txt", MINE);
        })
        .refused("out/c.txt"),
        case("the same, an untracked file where a new one comes", TO_MANY, |d| {
            patterns(d, true, WIDE);
            write(d, "out/new.txt", MINE);
        })
        .lost("out/new.txt")
        .warned(&["out/new.txt"]),
        case("patterns no longer hold in/deep", &[Switch("same"), Switch("many"), Forward("many")], |d| {
            patterns(d, true, NARROW)
        }),
        case("the same, an edited file there stays", SAME, |d| {
            patterns(d, true, NARROW);
            write(d, "in/deep/b.txt", MINE);
        })
        .warned(&["in/deep/b.txt"]),
        case("the same, an edited file there goes", TO_MANY, |d| {
            patterns(d, true, NARROW);
            write(d, "in/deep/b.txt", MINE);
        })
        .refused("in/deep/b.txt"),
        case("the same, untracked and ignored files beside it", SAME, |d| {
            patterns(d, true, NARROW);
            write(d, "in/deep/own.txt", MINE);
            write(d, "in/deep/x.log", MINE);
            ignore(d, "*.log");
        }),
        case("the same, the file is staged with another text", SAME, |d| {
            patterns(d, true, NARROW);
            write(d, "in/deep/b.txt", "staged\n");
            git_ok(d, &["add", "--sparse", "in/deep/b.txt"]);
        }),
        case("the same, the file was deleted by hand", SAME, |d| {
            patterns(d, true, NARROW);
            std::fs::remove_file(d.join("in/deep/b.txt")).unwrap();
        }),
        case("no pattern file", &[Switch("same"), Switch("many")], |d| {
            std::fs::remove_file(git_dir(d).join("info/sparse-checkout")).unwrap()
        }),
        case("empty pattern file, cone", SAME, |d| patterns(d, true, "")),
        case("empty pattern file, not cone, with edited, untracked and ignored files", SAME, |d| {
            patterns(d, false, "");
            write(d, "in/a.txt", MINE);
            write(d, "in/own.txt", MINE);
            write(d, "in/x.log", MINE);
            ignore(d, "*.log");
        })
        .warned(&["in/a.txt"]),
        case("patterns that name single files", TO_MANY, |d| patterns(d, false, "/top.txt\n/in/\n/out/new.txt\n")),
        case("patterns that take a file out again", TO_MANY, |d| patterns(d, false, "/top.txt\n/in/\n!/in/new.txt\n")),
        case("files expected outside, an edited one changes", TO_MANY, |d| {
            expect_files(d);
            write(d, "out/c.txt", MINE);
        }),
        case("files expected outside, an edited one stays", TO_MANY, |d| {
            expect_files(d);
            write(d, "out/deep/e.txt", MINE);
        }),
        case("files expected outside, the patterns now hold the edited one", SAME, |d| {
            expect_files(d);
            patterns(d, true, WIDE);
            write(d, "out/c.txt", MINE);
        })
        .warned(&["out/c.txt"]),
        case("a file inside has the bit and is not there", &[Switch("same"), Switch("many")], |d| {
            git_ok(d, &["update-index", "--skip-worktree", "in/a.txt"]);
            std::fs::remove_file(d.join("in/a.txt")).unwrap();
        }),
        case("a file inside has the bit and is edited, and it stays", SAME, |d| {
            git_ok(d, &["update-index", "--skip-worktree", "in/a.txt"]);
            write(d, "in/a.txt", MINE);
        }),
        case("a file inside has the bit and is edited, and it changes", TO_MANY, |d| {
            git_ok(d, &["update-index", "--skip-worktree", "in/a.txt"]);
            write(d, "in/a.txt", MINE);
        })
        .refused("in/a.txt"),
        case("a staged change outside without its file, and it changes", TO_MANY, |d| {
            staged_only(d, "out/c.txt", "staged\n")
        })
        .refused("out/c.txt"),
        case("a staged change outside without its file, and it stays", TO_MANY, |d| {
            staged_only(d, "out/deep/e.txt", "staged\n")
        }),
        case("a staged deletion outside, and the file changes", TO_MANY, |d| {
            git_ok(d, &["rm", "-q", "--cached", "--sparse", "out/c.txt"]);
        })
        .refused("out/c.txt"),
        case("a staged new file outside without its file", TO_MANY, |d| staged_only(d, "out/mine.txt", "staged\n")),
        case("the folder outside goes", &[Switch("gone")], |_| ()),
        case("one file left and one already there", MANY, |d| {
            write(d, "out/deep/e.txt", MINE);
            write(d, "in/new.txt", "new\n");
        })
        .warned(&["out/deep/e.txt", "in/new.txt"]),
        case("an edited file in the way and an untracked one inside", TO_MANY, |d| {
            write(d, "out/c.txt", MINE);
            write(d, "in/new.txt", MINE);
        })
        .refused("out/c.txt"),
    ]
}

#[cfg(unix)]
fn link_cases() -> Vec<Case> {
    use std::os::unix::fs::symlink;
    fn away(d: &Path, files: &[(&str, &str)]) {
        let folder = d.with_extension("away");
        std::fs::create_dir_all(&folder).unwrap();
        files.iter().for_each(|(name, text)| write(&folder, name, text));
        symlink(format!("../{}", folder.file_name().unwrap().to_str().unwrap()), d.join("out")).unwrap();
    }
    fn full(d: &Path) {
        away(d, &[("c.txt", MINE), ("own.txt", MINE)]);
    }
    vec![
        case("a link for the folder outside, a file behind it changes", MANY, full).refused("out/c.txt"),
        case("a link for the folder outside, everything stays", SAME, full).warned(&["out/c.txt"]),
        case(
            "a link to an empty folder for the folder outside",
            &[Switch("many"), Switch("same"), Forward("many")],
            |d| away(d, &[]),
        ),
        case("the same link, and the patterns now hold the folder", SAME, |d| {
            full(d);
            patterns(d, true, WIDE);
        })
        .warned(&["out"]),
        case("a link where a new file comes, inside", TO_MANY, |d| symlink("a.txt", d.join("in/new.txt")).unwrap())
            .lost("in/new.txt")
            .warned(&["in/new.txt"]),
        case("the folder outside cannot be entered", TO_MANY, |d| {
            use std::os::unix::fs::PermissionsExt;
            write(d, "out/c.txt", MINE);
            std::fs::set_permissions(d.join("out"), std::fs::Permissions::from_mode(0o000)).unwrap();
        })
        .refused("out"),
    ]
}

/// Gives the folder its permissions back, so that it can be compared and removed.
fn open_again(d: &Path) {
    #[cfg(unix)]
    if std::fs::symlink_metadata(d.join("out")).is_ok_and(|m| m.is_dir()) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(d.join("out"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = d;
}

fn all_cases() -> Vec<Case> {
    #[allow(unused_mut)]
    let mut all = cases();
    #[cfg(unix)]
    all.extend(link_cases());
    all
}

/// The branches of the cases, each one commit ahead of `main`.
fn branches(d: &Path) {
    let branch = |name: &str, change: &dyn Fn()| {
        git_ok(d, &["switch", "-q", "-c", name, "main"]);
        change();
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0 + 60, &["commit", "-q", "--allow-empty", "-m", name]);
        git_ok(d, &["switch", "-q", "main"]);
    };
    let remove = |name: &str| std::fs::remove_file(d.join(name)).unwrap();
    branch("same", &|| ());
    branch("many", &|| {
        write(d, "in/a.txt", "a2\n");
        write(d, "out/c.txt", "c2\n");
        write(d, "in/new.txt", "new\n");
        write(d, "out/new.txt", "new\n");
        remove("out/d.txt");
        remove("in/deep/b.txt");
    });
    branch("gone", &|| std::fs::remove_dir_all(d.join("out")).unwrap());
    branch("filled", &|| {
        std::fs::remove_dir_all(d.join("out")).unwrap();
        write(d, "out", "a file\n");
    });
    branch("renamed", &|| {
        std::fs::rename(d.join("in/a.txt"), d.join("out/a.txt")).unwrap();
        std::fs::rename(d.join("out/c.txt"), d.join("in/c.txt")).unwrap();
    });
}

fn sparse_on(d: &Path, cone: bool, text: &str) {
    git_ok(d, &["config", "core.sparseCheckout", "true"]);
    std::fs::create_dir_all(git_dir(d).join("info")).unwrap();
    patterns(d, cone, text);
    git_ok(d, &["read-tree", "-mu", "HEAD"]);
}

/// `far` becomes the remote `origin` that `main` follows; its `main` is this repository's `ahead`. Both copies share it
/// (their commits are the same), so that their configuration is the same too.
fn follow(d: &Path, far: &Path, ahead: &str) {
    let address = far.to_str().unwrap();
    if !far.exists() {
        git_ok(d, &["clone", "-q", "--bare", ".", address]);
        git_ok(d, &["push", "-q", address, &format!("+{ahead}:refs/heads/main")]);
    }
    git_ok(d, &["remote", "add", "origin", address]);
    git_ok(d, &["fetch", "-q", "origin"]);
    git_ok(d, &["branch", "-q", "--set-upstream-to=origin/main", "main"]);
}

fn fixture(sb: &Sandbox, act: Act) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        FILES.iter().for_each(|(name, text)| write(d, name, text));
        git_ok(d, &["add", "-A"]);
        git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
        branches(d);
        if act == Pull {
            follow(d, &sb.path("far.git"), "many");
        }
        sparse_on(d, true, CONE);
        assert!(!d.join("out").exists() && d.join("in/deep/b.txt").exists(), "the fixture leaves out/ away");
    });
    pair
}

/// The working folder, links not followed: files with their text, links with their target, empty folders.
fn disk(d: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, at: &Path, out: &mut BTreeMap<String, String>) {
        let mut empty = true;
        for entry in std::fs::read_dir(at).unwrap_or_else(|e| panic!("{}: {e}", at.display())).map(Result::unwrap) {
            empty = false;
            if entry.file_name() == ".git" {
                continue;
            }
            let path = entry.path();
            let name = path.strip_prefix(base).unwrap().to_str().unwrap().replace('\\', "/");
            let kind = entry.file_type().unwrap();
            if kind.is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                let target = target.to_str().unwrap().replace("git.away", "away").replace("native.away", "away");
                out.insert(name, format!("link to {target}"));
            } else if kind.is_dir() {
                walk(base, &path, out);
            } else {
                out.insert(name, format!("{:?}", String::from_utf8_lossy(&std::fs::read(&path).unwrap())));
            }
        }
        if empty {
            out.insert(format!("{}/", at.strip_prefix(base).unwrap().display()), "empty folder".into());
        }
    }
    let mut out = BTreeMap::new();
    walk(d, d, &mut out);
    let away = d.with_extension("away");
    if away.exists() {
        let mut behind = BTreeMap::new();
        walk(&away, &away, &mut behind);
        out.extend(behind.into_iter().map(|(name, text)| (format!("(behind the link) {name}"), text)));
    }
    out
}

/// Everything that is compared. The entries come from the index file itself: every Git command that reads the index hides
/// a bit it would take off. `git status` runs last, because it may write the index.
fn state(d: &Path) -> String {
    let entries = RawIndex::read(&git_dir(d).join("index")).expect("a readable index").logical().join("\n");
    let files: Vec<String> = disk(d).iter().map(|(name, text)| format!("{name} = {text}")).collect();
    let locks = lock_files(d);
    let refs = git_ok(d, &["for-each-ref", "--format=%(refname) %(objectname)"]);
    let status = git_ok(d, &["--no-optional-locks", "status", "--porcelain", "--untracked-files=all"]);
    format!(
        "HEAD {}\n{refs}-- index\n{entries}\n-- files\n{}\n-- status\n{status}-- locks {locks:?}\n-- reflogs {:#?}",
        read(&git_dir(d), "HEAD").trim(),
        files.join("\n"),
        reflogs(d)
    )
}

/// The untracked files (ignored ones are not among them: Git replaces those in a full checkout too), as [`disk`] has them.
fn untracked(d: &Path) -> BTreeMap<String, String> {
    let names = git_ok(d, &["ls-files", "-z", "--others", "--exclude-standard"]);
    let all = disk(d);
    names.split('\0').filter_map(|name| all.get(name).map(|text| (name.to_string(), text.clone()))).collect()
}

fn git_act(d: &Path, act: Act) -> Out {
    match act {
        Switch(branch) => git_dated_try(d, T0 + 500, &["switch", branch]),
        Forward(branch) => git_dated_try(d, T0 + 500, &["merge", "--ff-only", branch]),
        Pull => git_dated_try(d, T0 + 500, &["pull", "--ff-only"]),
    }
}

/// The notices, or the refusal.
fn our_act(d: &Path, act: Act) -> Result<Vec<String>, String> {
    let git = native_dated(T0 + 500);
    let location = location(d);
    let cancel = Cancel::new();
    match act {
        Switch(branch) => git.switch_noticing(&location, branch, None, &cancel),
        Forward(branch) => git.merge_branch_noticing(&location, "main", &head_id(d), branch, None, &cancel),
        Pull => git.pull_noticing(&location, None, &cancel, None),
    }
    .map_err(|error| format!("{error:#}"))
}

/// The files below the two warnings, which name one in each line that starts with a tab.
fn warned(said: &str) -> BTreeSet<String> {
    said.lines().filter_map(|line| line.strip_prefix('\t')).map(str::to_string).collect()
}

/// The first untracked file that is no longer there with its text.
fn missing(before: &BTreeMap<String, String>, d: &Path) -> Option<String> {
    let now = disk(d);
    before.iter().find(|(name, text)| now.get(*name) != Some(*text)).map(|(name, _)| name.clone())
}

fn own_files(d: &Path) -> BTreeMap<String, String> {
    disk(d).into_iter().filter(|(_, text)| text.contains("mine")).collect()
}

#[test]
fn git_does_what_the_cases_say() {
    let mut runs = 0;
    for case in all_cases() {
        for &act in case.acts {
            let what = format!("{} ({act:?})", case.name);
            let sb = Sandbox::new("sparse-switch-git");
            let d = &fixture(&sb, act).git;
            (case.setup)(d);
            open_again(d);
            let (before, others) = (state(d), untracked(d));
            if case.refused == Some("out") {
                std::fs::remove_file(d.join("out/c.txt")).unwrap();
                (case.setup)(d);
            }
            let done = git_act(d, act);
            open_again(d);
            let said = done.text();
            assert_eq!(done.ok(), case.refused.is_none(), "{what}: {said}");
            if let Some(file) = case.refused {
                assert!(said.contains(file), "{what}: {said}");
                assert_eq!(before, state(d), "{what}: a refused command changed something");
            } else {
                let want: BTreeSet<String> = case.warned.iter().map(|name| name.to_string()).collect();
                assert_eq!(warned(&said), want, "{what}: {said}");
                assert_eq!(missing(&others, d).as_deref(), case.lost, "{what}: the untracked file that is lost");
            }
            runs += 1;
        }
    }
    assert!(runs > 80, "{runs} runs");
}

#[test]
#[ignore = "waits for switch, fast-forward and pull in a sparse checkout"]
fn a_move_in_a_sparse_checkout_ends_as_gits_or_loses_nothing() {
    fixed_cases(engine);
}

#[test]
fn the_fixed_cases_can_be_met() {
    fixed_cases(stand_in);
}

fn fixed_cases(mover: Mover) {
    let mut wrong = Vec::new();
    for case in all_cases() {
        for &act in case.acts {
            let what = format!("{} ({act:?})", case.name);
            let sb = Sandbox::new("sparse-switch");
            let pair = fixture(&sb, act);
            pair.both(|d| (case.setup)(d));
            if let Err(error) = compare(&pair, mover, act, case.lost, case.refused) {
                wrong.push(format!("== {what}\n{error}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} cases differ\n{}", wrong.len(), wrong.join("\n"));
}

/// Whether `text` names this path, and not only a word that holds the same letters.
fn names(text: &str, path: &str) -> bool {
    text.match_indices(path).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + path.len()..].chars().next();
        let quoted = before.is_some_and(|c| "'\"`\t".contains(c));
        !before.is_some_and(|c| c.is_alphanumeric() || c == '/')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '-')
            // `in` and `out` are words too: a folder has to be quoted or to end in a slash
            && (path.contains(['/', '.']) || quoted || after == Some('/'))
    })
}

/// How the copy that is not Git's is moved: by [`our_act`], or by [`stand_in`]. The last argument is the file Git loses.
type Mover = fn(&Path, Act, Option<&str>) -> Result<Vec<String>, String>;

fn engine(d: &Path, act: Act, _: Option<&str>) -> Result<Vec<String>, String> {
    our_act(d, act)
}

/// What the engine has to do, done by Git: it shows that the comparisons can be met. Never a proof about the engine.
fn stand_in(d: &Path, act: Act, lost: Option<&str>) -> Result<Vec<String>, String> {
    if let Some(file) = lost {
        return Err(format!("'{file}' would be lost"));
    }
    let done = git_act(d, act);
    if done.ok() {
        Ok(warned(&done.text()).into_iter().map(|file| format!("'{file}' was left")).collect())
    } else {
        Err(done.text())
    }
}

/// Runs `act` in both copies. `lost`: the untracked file Git loses, which has to be named by our refusal. `refused`: the file
/// that a refusal of both has to name.
fn compare(pair: &Pair, mover: Mover, act: Act, lost: Option<&str>, refused: Option<&str>) -> Result<(), String> {
    let git = git_act(&pair.git, act);
    let blocked = refused == Some("out");
    let before = if blocked { String::new() } else { state(&pair.native) };
    let ours = mover(&pair.native, act, lost);
    pair.both(open_again);
    let after = state(&pair.native);
    let unchanged = blocked || before == after;
    let mine = own_files(&pair.native);
    match (&ours, lost) {
        (Ok(_), Some(file)) => return Err(format!("{file} is untracked and Git loses it; we did not refuse")),
        (Err(said), Some(file)) => {
            // a folder that has to go may be named in the place of the file in it
            let folder = file.rsplit_once('/').map(|(folder, _)| folder).filter(|_| file.ends_with("/own.txt"));
            let named = names(said, file) || folder.is_some_and(|folder| names(said, folder));
            return if !unchanged {
                Err(format!("refused, but something changed\n-- before\n{before}\n-- after\n{after}"))
            } else if !named {
                Err(format!("the refusal does not name {file}: {said}"))
            } else {
                Ok(())
            };
        }
        (Ok(_), None) if !git.ok() => return Err(format!("Git refuses, we did not: {}", git.text())),
        (Err(said), None) if git.ok() => return Err(format!("Git does it, we refused: {said}")),
        (Err(said), None) => {
            if !unchanged {
                return Err(format!("refused, but something changed\n-- before\n{before}\n-- after\n{after}"));
            }
            if refused.is_some_and(|file| !names(said, file)) {
                return Err(format!("the refusal does not name {refused:?}: {said}"));
            }
        }
        (Ok(notices), None) => {
            for file in warned(&git.text()) {
                if !notices.iter().any(|notice| names(notice, &file)) {
                    return Err(format!("Git names {file} in a warning, our notices do not: {notices:?}"));
                }
            }
        }
    }
    let want = state(&pair.git);
    if want != after {
        return Err(format!("-- Git\n{want}\n-- ours\n{after}"));
    }
    if own_files(&pair.git) != mine {
        return Err("a person's file differs".into());
    }
    Ok(())
}

/// splitmix64, so that a round can be repeated from the two numbers printed with it.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

const NAMES: [&str; 11] = ["t", "a/x", "a/y", "a/b/x", "a/b/c/x", "b/x", "b/c/x", "b/c/y", "c", "c d/x", "é/x"];
const FOLDERS: [&str; 7] = ["a", "a/b", "a/b/c", "b", "b/c", "c d", "é"];

fn generated_patterns(rng: &mut Rng) -> (bool, String) {
    if rng.chance(60) {
        // the form `git sparse-checkout set --cone` writes: a folder below another only with its parents
        let folder = FOLDERS[rng.below(FOLDERS.len())];
        let mut text = String::from("/*\n!/*/\n");
        let parts: Vec<&str> = folder.split('/').collect();
        for n in 1..parts.len() {
            text += &format!("/{0}/\n!/{0}/*/\n", parts[..n].join("/"));
        }
        (true, text + &format!("/{folder}/\n"))
    } else {
        let mut text = String::new();
        for _ in 0..1 + rng.below(4) {
            let not = if rng.chance(30) { "!" } else { "" };
            text += &match rng.below(4) {
                0 => format!("{not}/{}\n", NAMES[rng.below(NAMES.len())]),
                1 => format!("{not}/{}/\n", FOLDERS[rng.below(FOLDERS.len())]),
                2 => format!("{not}x\n"),
                _ => "/*\n".to_string(),
            };
        }
        (false, text)
    }
}

/// Removes a file or a folder, whatever is there.
fn clear(d: &Path, name: &str) {
    let path = d.join(name);
    if path.is_dir() {
        std::fs::remove_dir_all(path).unwrap();
    } else {
        let _ = std::fs::remove_file(path);
    }
}

/// Writes `text`, unless a file stands where a folder is needed or the other way round.
fn put(d: &Path, name: &str, text: &str) {
    let path = d.join(name);
    if std::fs::create_dir_all(path.parent().unwrap()).is_ok() && !path.is_dir() {
        std::fs::write(path, text).unwrap();
    }
}

#[test]
#[ignore = "waits for switch, fast-forward and pull in a sparse checkout"]
fn generated_moves_in_a_sparse_checkout_end_as_gits_or_lose_nothing() {
    generated(engine);
}

#[test]
fn the_generated_moves_can_be_met() {
    generated(stand_in);
}

fn generated(mover: Mover) {
    let number = |name: &str, default: u64| match std::env::var(name) {
        Ok(text) => text.parse().unwrap_or_else(|_| panic!("{name} is not a number: {text}")),
        Err(_) => default,
    };
    let seed = number("SPARSE_SWITCH_SEED", 20_261_223);
    let rounds = number("SPARSE_SWITCH_ROUNDS", 60);
    let (mut done, mut refused, mut kept) = (0, 0, 0);
    for round in 0..rounds {
        let rng = &mut Rng(seed ^ (round + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let sb = Sandbox::new("sparse-switch-generated");
        let pair = Pair::empty(&sb);
        let mut trees: Vec<Vec<(&str, String)>> = vec![Vec::new(); 3];
        for tree in &mut trees {
            for name in NAMES {
                if rng.chance(65) {
                    tree.push((name, format!("{}\n", rng.below(3))));
                }
            }
        }
        let first = generated_patterns(rng);
        pair.both(|d| {
            for (n, tree) in trees.iter().enumerate() {
                if n > 0 {
                    git_ok(d, &["switch", "-q", "-c", &format!("b{n}"), "main"]);
                    NAMES.iter().for_each(|name| clear(d, name));
                }
                tree.iter().for_each(|(name, text)| put(d, name, text));
                git_ok(d, &["add", "-A"]);
                git_dated_ok(d, T0 + n as i64, &["commit", "-q", "--allow-empty", "-m", &format!("tree {n}")]);
            }
            git_ok(d, &["switch", "-q", "main"]);
            sparse_on(d, first.0, &first.1);
        });
        let mut log = vec![format!("patterns {first:?}")];
        for step in 0..4 {
            if rng.chance(25) {
                let next = generated_patterns(rng);
                log.push(format!("patterns {next:?}"));
                pair.both(|d| patterns(d, next.0, &next.1));
            }
            for _ in 0..rng.below(3) {
                let name = NAMES[rng.below(NAMES.len())];
                let text = if rng.chance(50) { MINE.to_string() } else { format!("{}\n", rng.below(3)) };
                log.push(format!("write {name} {text:?}"));
                pair.both(|d| put(d, name, &text));
            }
            let act = match rng.below(4) {
                0 => Switch("main"),
                1 => Switch("b1"),
                2 => Switch("b2"),
                _ => Forward(["b1", "b2"][rng.below(2)]),
            };
            // the app's merge names the branch it is on
            let on_main = read(&git_dir(&pair.git), "HEAD").trim() == "ref: refs/heads/main";
            let act = if matches!(act, Forward(_)) && !on_main { Switch("main") } else { act };
            log.push(format!("{act:?}"));
            let others = untracked(&pair.git);
            // Git first in a third copy: what it loses decides what is expected of us
            let trial = sb.path(&format!("trial{step}"));
            copy(&pair.git, &trial);
            let ended_well = git_act(&trial, act).ok();
            let lost = if ended_well { missing(&others, &trial) } else { None };
            if let Err(error) = compare(&pair, mover, act, lost.as_deref(), None) {
                panic!("SPARSE_SWITCH_SEED={seed}, round {round}, step {step}\n{}\n{error}", log.join("\n"));
            }
            match (ended_well, lost.is_some()) {
                (_, true) => kept += 1,
                (true, false) => done += 1,
                (false, false) => refused += 1,
            }
            if lost.is_some() {
                break; // the two copies are no longer alike
            }
        }
    }
    println!(
        "seed {seed}: {rounds} rounds, {done} moves as Git, {refused} refused by both, {kept} refused to keep a file"
    );
    assert!(done > 0 && refused > 0 && kept > 0, "a kind of move did not occur");
}

/// A copy with the times of the files, so that Git finds them as clean as in the original.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
            let time = entry.metadata().unwrap().modified().unwrap();
            let _ = std::fs::File::options().write(true).open(&target).and_then(|file| file.set_modified(time));
        }
    }
}
