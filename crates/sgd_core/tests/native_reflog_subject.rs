//! The first line of a message in the reflog, as Git writes it: for a commit, a cherry-pick and the commit that ends a merge.
//! What Git does, from runs of Git 2.56.1: it takes the first line of the message as it was recorded, even an empty one;
//! blanks, tabs and carriage returns at its ends are dropped, and a run of them inside becomes one blank. A vertical tab, a form
//! feed and the spaces of Unicode are letters like any other.
//! One known difference: libgit2 drops a vertical tab or form feed at the very end of the line, and Git keeps it.
//! (A merge writes no message there, and a squash is the app's own.)

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, CherryPickOptions};
use std::path::Path;
use support::*;

const MESSAGES: &[&str] = &[
    "\x0bone\ntwo\n",
    "\x0cone\ntwo\n",
    "  one\ntwo\n",
    "\tone\ntwo\n",
    "\n\none\ntwo\n",
    "\rone\ntwo\n",
    "\r\none\n",
    "\x0b\none\n",
    "\x0c\n\none\n",
    " \n\x0b \none\n",
    "one\x0bx\n",
    "one\x0cx \ntwo\n",
    "one\rx\n",
    "one \x0b\n\nb\n",
    "one\r\ntwo\r\n",
    "one  two\n",
    "one\t \ttwo\n",
    "\u{a0}one\u{a0} two\n",
    "\u{85}one\n",
    "\u{2003}one\u{2028}two\n",
    "\x1cone\x1f\n",
];

/// The last line of HEAD's log, without the ids, the person and the time.
fn logged(d: &Path) -> String {
    let log = std::fs::read_to_string(d.join(".git/logs/HEAD")).unwrap();
    log.trim_end_matches('\n').rsplit('\n').next().unwrap().split_once('\t').unwrap().1.to_string()
}

fn message(d: &Path) -> String {
    git_ok(d, &["cat-file", "commit", "HEAD"]).split_once("\n\n").unwrap().1.to_string()
}

#[test]
fn the_reflog_has_the_first_line_of_a_message_as_git_writes_it() {
    let mut wrong = Vec::new();
    for action in ["commit", "pick", "end of a merge"] {
        for cleanup in ["verbatim", "whitespace"] {
            for text in MESSAGES {
                let sandbox = Sandbox::new("reflog_subject");
                let pair = Pair::empty(&sandbox);
                pair.both(|d| {
                    write(d, "f", "base\n");
                    write(d, "k", "k\n");
                    git_ok(d, &["add", "-A"]);
                    git_dated_ok(d, T0, &["commit", "-q", "-m", "base"]);
                    git_ok(d, &["config", "commit.cleanup", cleanup]);
                    std::fs::write(d.join(".git/text"), text).unwrap();
                    if action != "commit" {
                        git_ok(d, &["switch", "-q", "-c", "side"]);
                        write(d, "f", "side\n");
                        git_ok(d, &["add", "-A"]);
                        git_dated_ok(d, T0 + 60, &["commit", "-q", "-F", ".git/text"]);
                        git_ok(d, &["switch", "-q", "main"]);
                    }
                    if action == "end of a merge" {
                        write(d, "f", "main\n");
                        git_dated_ok(d, T0 + 120, &["commit", "-q", "-a", "-m", "main"]);
                        assert!(!git_dated_try(d, T0 + 180, &["merge", "-q", "side"]).ok());
                        write(d, "f", "both\n");
                        git_ok(d, &["add", "f"]);
                    } else {
                        write(d, "k", "more\n");
                        git_ok(d, &["add", "k"]);
                        if action == "pick" {
                            git_dated_ok(d, T0 + 120, &["commit", "-q", "-m", "more"]);
                        }
                    }
                });
                let git = native_dated(T0 + 240);
                let (theirs, ours) = (&pair.git, location(&pair.native));
                let cancel = Cancel::new();
                let answer = if action == "pick" {
                    git_dated_ok(theirs, T0 + 240, &["cherry-pick", "-x", "side"]);
                    let side = branch_id(&pair.native, "side").unwrap();
                    git.cherry_pick(&ours, &[side], &CherryPickOptions::default(), None, &cancel).map(drop)
                } else {
                    git_dated_ok(theirs, T0 + 240, &["commit", "-q", "-F", ".git/text"]);
                    git.commit(&ours, text, None, None, &cancel)
                };
                let name = format!("{action}, {cleanup}, {text:?}");
                if let Err(error) = answer {
                    wrong.push(format!("{name}: {error}"));
                    continue;
                }
                // (the known difference: the end of the line)
                let expected = logged(theirs).trim_end_matches([' ', '\x0b', '\x0c']).to_string();
                let got = logged(&pair.native);
                if expected != got {
                    wrong.push(format!("{name}: Git {expected:?}, ours {got:?}"));
                }
                // (what a pick records is not this test's matter)
                if action != "pick" && message(theirs) != message(&pair.native) {
                    wrong.push(format!("{name}: another message: {:?}", message(&pair.native)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}
