//! A deleted `.gitattributes` staged in one call with files whose attributes it set. Which of them are still converted
//! by it depends on which files the call takes before them: tracked files and deletions by path, then the new files.
//! Compared with Git: the index, the objects and the status.
//! In the layout "both", Git no longer applies the deleted `sub/.gitattributes` to `sub/new.txt` once a file outside
//! `sub/` was staged in between.

use crate::compare::*;
use crate::support::*;

/// What a file holds when it is staged: CRLF line ends and an expanded `$Id$`, which `text` and `ident` take out.
const EDITED: &str = "one\r\n$Id: 0123456789012345678901234567890123456789 $\r\ntwo\r\n";

struct Layout {
    name: &'static str,
    /// The attribute files of the commit.
    rules: &'static [(&'static str, &'static str)],
    /// Committed and then edited.
    tracked: &'static [&'static str],
    /// Not in the commit.
    new: &'static [&'static str],
}

const LAYOUTS: [Layout; 4] = [
    Layout {
        name: "root",
        rules: &[(".gitattributes", "*.txt text ident\n")],
        tracked: &["!early.txt", "-dash.txt", "a.txt", "sub/in.txt", "z.txt"],
        new: &["!new.txt", "new.txt"],
    },
    Layout {
        name: "folder",
        rules: &[("sub/.gitattributes", "*.txt eol=crlf ident\n")],
        tracked: &["!top.txt", "sub/!early.txt", "sub/a.txt", "sub/deeper/in.txt", "sub/z.txt"],
        new: &["sub/!new.txt", "sub/new.txt"],
    },
    // a folder that sorts before the root's attribute file asks for it first
    Layout {
        name: "folder before the root file",
        rules: &[(".gitattributes", "*.txt eol=lf ident\n")],
        tracked: &["!dir/in.txt", "a.txt", "z.txt"],
        new: &["!dir/new.txt"],
    },
    Layout {
        name: "both",
        rules: &[(".gitattributes", "*.txt text\n"), ("sub/.gitattributes", "*.txt ident\n")],
        tracked: &["!early.txt", "a.txt", "sub/!early.txt", "sub/a.txt", "z.txt"],
        new: &["new.txt", "sub/new.txt"],
    },
];

/// Which of the files Git staged kept their CRLF, and which their `$Id: ... $`.
fn converted(dir: &std::path::Path, names: &[&str]) -> String {
    names
        .iter()
        .map(|name| {
            let blob = git_ok(dir, &["cat-file", "blob", &format!(":{name}")]);
            let ends = if blob.contains('\r') { "CRLF" } else { "LF" };
            let id = if blob.contains("$Id$") { "collapsed" } else { "expanded" };
            format!("{name}={ends}/{id}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One call: the attribute files `gone` are deleted and named together with `files`, in the order given or reversed.
fn one(layout: &Layout, gone: &[&str], files: &[&str], reversed: bool) {
    let rig = Rig::based("attributes_gone");
    rig.config("core.autocrlf", "false");
    rig.both(|d| {
        for (path, rule) in layout.rules {
            write(d, path, rule);
        }
        for path in layout.tracked {
            write(d, path, "one\n$Id$\n");
        }
    });
    rig.commit_all("attributes", T0 + 100);
    rig.both(|d| {
        for path in layout.tracked.iter().chain(layout.new) {
            write(d, path, EDITED);
            // Older than the index that is written next. Git looks into a file of the same second again, and it would depend on
            // the clock whether it sees that the file, its rule gone, is not what was stored.
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(5000);
            std::fs::File::options().write(true).open(d.join(path)).unwrap().set_modified(old).unwrap();
        }
        for path in gone {
            std::fs::remove_file(d.join(path)).unwrap();
        }
    });
    let mut paths: Vec<&str> = files.iter().chain(gone).copied().collect();
    if reversed {
        paths.reverse();
    }
    let what = format!("{}: gone {gone:?}, staged {paths:?}", layout.name);
    let outcome = rig.stage(&what, &paths);
    assert_eq!(outcome, Outcome::Done, "{what}");
    // (and the status with every file read)
    assert_same_light(&rig.pair, &what);
    evidence("attributes gone", format!("{what} -> {}", converted(&rig.pair.git, files)));
}

#[test]
fn a_deleted_attributes_file_staged_with_its_files_is_read_as_git_reads_it() {
    crate::common::require_git_at_least(2, 56);
    let (major, minor) = crate::common::git_version();
    evidence("attributes gone", format!("git version {major}.{minor}"));
    let mut wrong = Vec::new();
    let mut cases = 0;
    for layout in &LAYOUTS {
        let every: Vec<&str> = layout.tracked.iter().chain(layout.new).copied().collect();
        let mut gone: Vec<Vec<&str>> = layout.rules.iter().map(|(path, _)| vec![*path]).collect();
        if layout.rules.len() > 1 {
            gone.push(layout.rules.iter().map(|(path, _)| *path).collect());
        }
        // all files at once, then each alone with the deletion, then the first and the last tracked one
        let mut sets: Vec<Vec<&str>> = vec![every.clone(), layout.tracked.to_vec(), layout.new.to_vec()];
        sets.extend(every.iter().map(|path| vec![*path]));
        sets.push(vec![layout.tracked[0], layout.tracked[layout.tracked.len() - 1]]);
        for gone in &gone {
            for (number, files) in sets.iter().enumerate() {
                for reversed in [false, true] {
                    // the order of the request is tried with the larger sets only
                    if reversed && number > 2 {
                        continue;
                    }
                    cases += 1;
                    let run =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| one(layout, gone, files, reversed)));
                    if let Err(payload) = run {
                        let text = payload.downcast_ref::<String>().cloned();
                        let text = text.or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()));
                        wrong.push(format!(
                            "[{}: gone {gone:?}, staged {files:?}, reversed {reversed}] {}",
                            layout.name,
                            text.unwrap_or_default()
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {cases} cases differ:\n{}", wrong.len(), wrong.join("\n=========\n"));
    evidence("attributes gone", format!("{cases} cases, all equal"));
}
