//! What was staged when a stash was made, brought back over an index that already has a part of it: Git applies the staged
//! changes as a patch, and a patch that only changes a file's mode applies again where one that changes its text does not.

#[path = "common/mod.rs"]
mod common;
#[path = "common/git_does.rs"]
mod git_does;
#[path = "native_local_writes/support.rs"]
mod support;

use git_does::{Plain, Writes as _};
use sgd_core::Cancel;
use std::path::Path;
use support::*;

const BINARY: &str = "\u{0}\u{1}\u{2}binary\n\u{0}\u{3}\n";

fn oracle(time: i64) -> Plain {
    let mut variables = base_variables();
    variables.extend(dated(time));
    Plain::with(variables)
}

fn commit_all(d: &Path, time: i64, message: &str) {
    git_ok(d, &["add", "-A"]);
    git_dated_ok(d, time, &["commit", "-q", "-m", message]);
}

fn whole_state(d: &Path) -> String {
    let folder = git_dir(d);
    let file = |name: &str| std::fs::read_to_string(folder.join(name)).unwrap_or_else(|_| "none".into());
    format!("{}\nORIG_HEAD {}\nAUTO_MERGE {}", snapshot(d), file("ORIG_HEAD"), file("AUTO_MERGE"))
}

/// One repository twice: `base` committed, `stashed` changed (and staged as it says) and put into a stash, `head`
/// committed after it.
fn pair(sb: &Sandbox, stashed: &dyn Fn(&Path), head: &dyn Fn(&Path)) -> Pair {
    let pair = Pair::empty(sb);
    pair.both(|d| {
        write(d, "text", "1\n2\n3\n");
        write(d, "empty", "");
        write(d, "binary", BINARY);
        write(d, "other", "other\n");
        write(d, "run", &"a\n".repeat(10));
        write(d, "head", "head\n");
        commit_all(d, T0, "base");
        stashed(d);
        git_dated_ok(d, T0 + 60, &["stash", "push", "-q"]);
        head(d);
        write(d, "head", "head\nmore\n");
        commit_all(d, T0 + 120, "head");
    });
    pair
}

/// Applies (or pops) the stash in both copies: Git as this app runs it (`--index`, and without it when the staged state does
/// not fit). None when both did the same, else what differs.
fn differs(pair: &Pair, pop: bool) -> Option<String> {
    let at = |d: &Path| native().open(d).unwrap();
    let entry = |d: &Path| native().stashes(&at(d)).unwrap().remove(0);
    let before = whole_state(&pair.native);
    let gits = oracle(T0 + 600).apply_stash(&at(&pair.git), &entry(&pair.git), pop, &Cancel::new());
    let ours = native_dated(T0 + 600).apply_stash(&at(&pair.native), &entry(&pair.native), pop, &Cancel::new());
    let (by_git, by_us) = (whole_state(&pair.git), whole_state(&pair.native));
    let same = match (&gits, &ours) {
        (Ok(a), Ok(b)) => format!("{a:?}") == format!("{b:?}") && by_git == by_us,
        _ => false,
    };
    // (two mode changes the merge itself still refuses: of a file that the other side moved, and of one with a NUL byte
    // whose content changed too)
    let changed = |name: &str| {
        let blob = |commit: &str| git_ok(&pair.native, &["rev-parse", &format!("{commit}:{name}")]);
        blob("stash@{0}^1") != blob("stash@{0}")
    };
    let declined = ours.as_ref().err().is_some_and(|e| {
        let said = e.to_string();
        said.contains("'run' was made executable") || said.contains("'binary' was made executable") && changed("binary")
    });
    if declined && by_us == before && native().stashes(&at(&pair.native)).unwrap().len() == 1 {
        return None;
    }
    (!same).then(|| format!("Git {gits:?}\nthe engine {ours:?}\n--- Git:\n{by_git}\n--- the engine:\n{by_us}"))
}

/// The stash is refused by name, with nothing changed; it is still in the list.
fn refused(pair: &Pair, pop: bool, reason: &str) -> Option<String> {
    let at = native().open(&pair.native).unwrap();
    let entry = native().stashes(&at).unwrap().remove(0);
    let before = whole_state(&pair.native);
    let ours = native_dated(T0 + 600).apply_stash(&at, &entry, pop, &Cancel::new());
    let after = whole_state(&pair.native);
    let kept = native().stashes(&at).unwrap().first().map(|left| left.id.clone()) == Some(entry.id);
    let said = ours.as_ref().err().is_some_and(|e| {
        sgd_core::unsupported(e).is_some() && e.to_string().to_lowercase().contains(&reason.to_lowercase())
    });
    (!said || before != after || !kept)
        .then(|| format!("the engine {ours:?}\n--- before:\n{before}\n--- after:\n{after}"))
}

#[cfg(unix)]
fn program(d: &Path, name: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(d.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A file made a program in the stash, and in HEAD since: Git warns, and brings everything back that was staged.
#[cfg(unix)]
#[test]
fn a_mode_that_head_has_already_does_not_lose_the_staged_state() {
    let mut wrong = Vec::new();
    for name in ["text", "empty", "binary"] {
        for staged in [true, false] {
            for beside in ["nothing", "another file", "the same file"] {
                for pop in [false, true] {
                    let sb = Sandbox::new("stash_mode");
                    let stashed = |d: &Path| {
                        program(d, name);
                        match beside {
                            "another file" => write(d, "other", "other\nstaged\n"),
                            "the same file" => write(d, name, &(read(d, name) + "staged\n")),
                            _ => {}
                        }
                        if staged {
                            git_ok(d, &["add", "-A"]);
                        } else {
                            // (something is staged all the same)
                            write(d, "run", "staged\n");
                            git_ok(d, &["add", "run"]);
                        }
                    };
                    let pair = pair(&sb, &stashed, &|d| program(d, name));
                    if let Some(told) = differs(&pair, pop) {
                        wrong.push(format!("{name}, staged {staged}, with {beside}, pop {pop}: {told}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

type Step<'a> = &'a dyn Fn(&Path);

/// The mode and the text apart: whichever of the two HEAD changed, the staged change of the other comes back.
#[cfg(unix)]
#[test]
fn a_staged_change_comes_back_over_another_mode_or_another_text() {
    let edit = |d: &Path| write(d, "text", "1\n2\nstaged\n");
    let cases: [(&str, Step<'_>, Step<'_>); 5] = [
        ("an edit over a mode", &edit, &|d| program(d, "text")),
        ("a mode over an edit", &|d| program(d, "text"), &edit),
        ("a rename over a mode", &|d| std::fs::rename(d.join("run"), d.join("new")).unwrap(), &|d| program(d, "run")),
        (
            "both over both",
            &|d| {
                edit(d);
                program(d, "text");
            },
            &|d| {
                edit(d);
                program(d, "text");
            },
        ),
        (
            "both over the edit",
            &|d| {
                edit(d);
                program(d, "text");
            },
            &edit,
        ),
    ];
    let mut wrong = Vec::new();
    for (case, stashed, head) in cases {
        for pop in [false, true] {
            let sb = Sandbox::new("stash_mode_and_text");
            let stashed = |d: &Path| {
                stashed(d);
                write(d, "other", "other\nstaged\n");
                git_ok(d, &["add", "-A"]);
            };
            let pair = pair(&sb, &stashed, head);
            if let Some(told) = differs(&pair, pop) {
                wrong.push(format!("{case}, pop {pop}: {told}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// A staged text that HEAD has too: the patch does not apply, and the changes come back unstaged. In a run of lines that
/// are all the same it does apply, a second time, and Git stages the line twice: that is refused by name.
#[test]
fn a_staged_text_that_head_has_already_comes_back_unstaged_unless_git_would_stage_it_twice() {
    let run = |lines: usize| move |d: &Path| write(d, "run", &"a\n".repeat(lines));
    let (longer, shorter) = (run(11), run(9));
    let same: [(&str, Step<'_>); 7] = [
        ("an edit", &|d| write(d, "text", "1\n2\nstaged\n")),
        ("a line at the end", &|d| write(d, "text", "1\n2\n3\n4\n")),
        ("a line at the start", &|d| write(d, "text", "0\n1\n2\n3\n")),
        ("a new file", &|d| write(d, "new", "new\n")),
        ("a file emptied", &|d| write(d, "text", "")),
        ("a file deleted", &|d| std::fs::remove_file(d.join("text")).unwrap()),
        ("a binary file", &|d| write(d, "binary", "\u{0}\u{1}other\n\u{0}\u{3}\n")),
    ];
    let twice: [(&str, Step<'_>); 2] = [("a line more in a run", &longer), ("a line less in a run", &shorter)];
    let mut wrong = Vec::new();
    for pop in [false, true] {
        for (case, change) in same.iter().chain(&twice) {
            let sb = Sandbox::new("stash_text_twice");
            let stashed = |d: &Path| {
                change(d);
                write(d, "other", "other\nstaged\n");
                git_ok(d, &["add", "-A"]);
            };
            let pair = pair(&sb, &stashed, change);
            let told = if twice.iter().any(|(name, _)| name == case) {
                refused(&pair, pop, "a second time")
            } else {
                differs(&pair, pop)
            };
            if let Some(told) = told {
                wrong.push(format!("{case}, pop {pop}: {told}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// `apply.whitespace` and `apply.ignoreWhitespace` count for the staged changes of a stash: `fix` stages another text than the
/// one that was staged, `error` stages nothing, and with `change` a patch fits where only white space differs. Refused by
/// name where that may be so, for any rule of `core.whitespace`.
#[test]
fn a_whitespace_setting_that_changes_what_git_stages_is_refused_by_name() {
    let (space, ignore) = ("apply.whitespace", "apply.ignoreWhitespace");
    let mut wrong = Vec::new();
    // (setting, value, the staged text, HEAD has that text too, refused)
    for (key, value, text, in_head, refuse) in [
        (space, "fix", "1\n2  \n3\n", false, true),
        (space, "strip", "1\n2\n3\n\n", false, true),
        (space, "error", "1\n2\t\n3\n", false, true),
        (space, "error", "1\n2\r\n3\n", false, true),
        (space, "error-all", "1\n \t2\n3\n", false, true),
        (space, "fix", "1\n\t2\n3\n", false, true),
        (space, "nonsense", "1\n2\nstaged\n", false, true),
        (space, "fix", "1\n2\nstaged\n", false, false),
        (space, "fix", "1\n\n2\n3\n", false, false),
        (space, "error", "1\n2\nstaged\n", false, false),
        (space, "warn", "1\n2  \n3\n", false, false),
        (space, "nowarn", "1\n2  \n3\n", false, false),
        (ignore, "change", "1\n2\nx  y\n", true, true),
        (ignore, "nonsense", "1\n2\nstaged\n", false, true),
        (ignore, "change", "1\n2\nstaged\n", false, false),
        (ignore, "never", "1\n2\nx  y\n", true, false),
    ] {
        for pop in [false, true] {
            let sb = Sandbox::new("stash_whitespace");
            let stashed = |d: &Path| {
                write(d, "text", text);
                git_ok(d, &["add", "-A"]);
            };
            let pair = pair(&sb, &stashed, &|d| {
                if in_head {
                    write(d, "text", text);
                }
                git_ok(d, &["config", key, value]);
            });
            let reason = if in_head { "a second time" } else { key };
            let told = if refuse { refused(&pair, pop, reason) } else { differs(&pair, pop) };
            if let Some(told) = told {
                wrong.push(format!("{key} {value} {text:?}, pop {pop}: {told}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// An untracked file of the stash goes where a tracked file was, which is deleted on the disk and not staged so: the index
/// keeps the tracked one. The same for a file that takes the place of a tracked folder.
#[test]
fn an_untracked_file_in_the_place_of_a_deleted_one_does_not_stage_the_deletion() {
    let mut wrong = Vec::new();
    for (tracked, untracked, text) in [
        ("text", "text/new", "mine\n"),
        ("folder/a", "folder", "mine\n"),
        ("folder/a", "folder/a/b/c", "mine\n"),
        // the same name: the file comes back, whatever it holds
        ("text", "text", "mine\n"),
        ("text", "text", "1\n2\n3\n"),
    ] {
        for staged in [false, true] {
            for pop in [false, true] {
                let sb = Sandbox::new("stash_displaced");
                let pair = Pair::empty(&sb);
                pair.both(|d| {
                    write(d, "text", "1\n2\n3\n");
                    write(d, "folder/a", "a\n");
                    write(d, "folder/z", "z\n");
                    write(d, "other", "other\n");
                    commit_all(d, T0, "base");
                    git_ok(d, &["branch", "with"]);
                    git_ok(d, &["rm", "-r", "-q", "--cached", tracked.split('/').next().unwrap()]);
                    git_dated_ok(d, T0 + 30, &["commit", "-q", "-m", "without"]);
                    let gone = || {
                        let _ = std::fs::remove_dir_all(d.join("folder"));
                        let _ = std::fs::remove_file(d.join("text"));
                    };
                    gone();
                    write(d, untracked, text);
                    write(d, "other", "other\nmore\n");
                    if staged {
                        git_ok(d, &["add", "other"]);
                    }
                    git_dated_ok(d, T0 + 60, &["stash", "push", "-q", "--include-untracked"]);
                    git_ok(d, &["reset", "-q", "--hard"]);
                    git_dated_ok(d, T0 + 90, &["reset", "-q", "--hard", "with"]);
                    gone();
                });
                if let Some(told) = differs(&pair, pop) {
                    wrong.push(format!("{untracked} ({text:?}) for {tracked}, staged {staged}, pop {pop}: {told}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

/// A staged change of a file that the stash leaves as it was on the disk, over a changed file: Git writes the files, then stops
/// at the index ("Entry 'text' not uptodate") with a part of it staged. The engine stops before that.
#[test]
fn a_staged_change_does_not_come_back_under_a_changed_file() {
    let mut wrong = Vec::new();
    for kind in ["untracked again", "staged and reverted"] {
        for changed in ["nothing", "text", "deleted"] {
            for pop in [false, true] {
                let sb = Sandbox::new("stash_under");
                let stashed = |d: &Path| {
                    if kind == "untracked again" {
                        git_ok(d, &["rm", "-q", "--cached", "text"]);
                    } else {
                        write(d, "text", "staged\n");
                        git_ok(d, &["add", "text"]);
                        write(d, "text", "1\n2\n3\n");
                    }
                    write(d, "other", "other\nmore\n");
                };
                let pair = pair(&sb, &stashed, &|_| {});
                pair.both(|d| match changed {
                    "text" => write(d, "text", "1\n2\n3\nmine\n"),
                    "deleted" => std::fs::remove_file(d.join("text")).unwrap(),
                    _ => {}
                });
                let told = if changed == "text" {
                    let at = native().open(&pair.git).unwrap();
                    let entry = native().stashes(&at).unwrap().remove(0);
                    let gits = oracle(T0 + 600).apply_stash(&at, &entry, pop, &Cancel::new());
                    assert!(gits.is_err(), "{kind}: Git stops: {gits:?}");
                    refused(&pair, pop, "text")
                } else {
                    differs(&pair, pop)
                };
                if let Some(told) = told {
                    wrong.push(format!("{kind}, {changed} changed, pop {pop}: {told}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
