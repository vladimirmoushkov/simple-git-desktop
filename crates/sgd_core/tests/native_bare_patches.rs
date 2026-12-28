//! What a commit changed in a file, in a repository without a working folder: the comparison, the saved patch and the text for
//! the colours, as Git shows them there. Git takes `.gitattributes` in such a repository from `info/attributes`,
//! `core.attributesFile` and `attr.tree` only: not from the index it may have, not from its commits, not from a file of that
//! name in its own folder.

mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use common::oracle;
use sgd_core::*;
use std::path::{Path, PathBuf};
use support::*;

/// A commit and the parent it is compared with.
type Step = (String, Option<String>);

/// Puts `content` into the index at `path` as it is, with the mode given. Empty content of mode 0 removes it.
fn put(dir: &Path, mode: &str, path: &str, content: &[u8]) {
    if mode == "0" {
        git_ok(dir, &["update-index", "--force-remove", path]);
        return;
    }
    let id = if mode == "160000" {
        String::from_utf8(content.to_vec()).unwrap()
    } else {
        let file = dir.join("content");
        std::fs::write(&file, content).unwrap();
        git_ok(dir, &["hash-object", "-w", "--no-filters", "content"]).trim().to_string()
    };
    git_ok(dir, &["update-index", "--add", "--cacheinfo", &format!("{mode},{id},{path}")]);
}

fn lines(count: usize, changed: usize) -> Vec<u8> {
    (0..count)
        .map(|n| if n == changed { "other\n".to_string() } else { format!("line {n}\n") })
        .collect::<String>()
        .into()
}

const PROGRAM: &str = "class One:\n    def first(self):\n        return 1\n";

/// A repository whose commits have every kind of file, and what to compare in it.
fn history(sb: &Sandbox, format: &str) -> (PathBuf, Vec<Step>) {
    let dir = sb.path("work");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main", &format!("--object-format={format}")]);
    for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
        git_ok(&dir, &["config", key, value]);
    }
    let commit = |time: i64, what: &str| {
        git_dated_ok(&dir, T0 + time, &["commit", "-q", "-m", what]);
        head_id(&dir)
    };
    let id = |digit: &str| digit.repeat(if format == "sha1" { 40 } else { 64 });
    let pointer = |digit: &str| {
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 12\n", digit.repeat(64)).into_bytes()
    };
    let python = |last: &str| format!("{PROGRAM}{}{last}", "        x = 0\n".repeat(20)).into_bytes();
    for (mode, path, content) in [
        ("100644", "text.txt", lines(40, 99)),
        ("100644", "binary.bin", b"a\0b".to_vec()),
        ("100644", "before/moved.txt", lines(40, 5)),
        ("100644", "plain.txt", b"one\n".to_vec()),
        ("100644", "run.sh", b"echo\n".to_vec()),
        ("100644", "gone.txt", b"gone\n".to_vec()),
        ("100644", "crlf.txt", b"a\r\nb\r\n".to_vec()),
        ("100644", "program.txt", python("")),
        ("100644", "large.bin", pointer("a")),
        ("100644", "to-link", b"text\n".to_vec()),
        ("100644", "folder/name \u{fc}.txt", b"one\n".to_vec()),
        ("120000", "link", b"text.txt".to_vec()),
        ("160000", "sub", id("1").into_bytes()),
        ("100644", ".gitattributes", b"plain.txt binary\nprogram.txt diff=python\n".to_vec()),
        ("100644", "config", b"[core]\n\tbare = false\n".to_vec()),
    ] {
        put(&dir, mode, path, &content);
    }
    let root = commit(0, "root");
    for (mode, path, content) in [
        ("100644", "text.txt", lines(40, 20)),
        ("100644", "binary.bin", b"a\0c".to_vec()),
        ("0", "before/moved.txt", Vec::new()),
        ("100644", "after/moved.txt", lines(40, 6)),
        ("100644", "plain.txt", b"two\n".to_vec()),
        ("100755", "run.sh", b"echo\n".to_vec()),
        ("0", "gone.txt", Vec::new()),
        ("100644", "new.txt", b"new, without an end of line".to_vec()),
        ("100644", "empty.txt", Vec::new()),
        ("100644", "crlf.txt", b"a\r\nc\r\n".to_vec()),
        ("100644", "program.txt", python("last\n")),
        ("100644", "large.bin", pointer("b")),
        ("120000", "to-link", b"text.txt".to_vec()),
        ("100644", "folder/name \u{fc}.txt", b"two\n".to_vec()),
        ("120000", "link", b"plain.txt".to_vec()),
        ("160000", "sub", id("2").into_bytes()),
        ("100644", "config", b"[core]\n\tbare = true\n".to_vec()),
    ] {
        put(&dir, mode, path, &content);
    }
    let second = commit(10, "second");
    git_ok(&dir, &["branch", "side", &root]);
    git_ok(&dir, &["symbolic-ref", "HEAD", "refs/heads/side"]);
    git_ok(&dir, &["read-tree", "side"]);
    put(&dir, "100644", "side.txt", b"side\n");
    put(&dir, "100644", "crlf.txt", b"a\r\nside\r\n");
    let side = commit(20, "side");
    git_ok(&dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git_ok(&dir, &["read-tree", "main"]);
    put(&dir, "100644", "side.txt", b"side\n");
    let tree = git_ok(&dir, &["write-tree"]);
    let merge = git_dated_ok(&dir, T0 + 30, &["commit-tree", tree.trim(), "-p", &second, "-p", &side, "-m", "merge"]);
    git_ok(&dir, &["update-ref", "refs/heads/main", merge.trim()]);
    let merge = merge.trim().to_string();
    let steps = vec![
        (root.clone(), None),
        (second.clone(), Some(root.clone())),
        (side.clone(), Some(root.clone())),
        (merge.clone(), Some(second.clone())),
        (merge.clone(), Some(side.clone())),
        // two commits of a comparison: neither is the parent of the other
        (second.clone(), Some(side.clone())),
        (side, Some(second)),
        (merge, Some(root)),
    ];
    (dir, steps)
}

/// The files of the step, by the names Git gives them: the path, and the old one of a rename.
fn changed(at: &Path, step: &Step) -> Vec<(String, Option<String>)> {
    let from = step.1.as_deref().unwrap_or("--root");
    let text = git_ok(at, &["diff-tree", "--no-commit-id", "-r", "-M", "-z", "--name-status", from, &step.0]);
    let mut parts = text.split_terminator('\0');
    let mut found = Vec::new();
    while let (Some(kind), Some(path)) = (parts.next(), parts.next()) {
        match kind.starts_with('R') {
            true => found.push((parts.next().unwrap().to_string(), Some(path.to_string()))),
            false => found.push((path.to_string(), None)),
        }
    }
    found
}

/// A side of a commit's file as Git has it: the blob at the parent (by the old name) or at the commit.
fn gits_side(request: &DiffRequest, new_side: bool) -> Option<String> {
    let (revision, path) = match new_side {
        true => (request.commit.as_deref(), &request.path),
        false => (request.parent.as_deref(), request.old_path.as_ref().unwrap_or(&request.path)),
    };
    let spec = format!("{}:{path}", revision?);
    oracle::text(&oracle::blob(&request.directory, &spec, 2 * 1024 * 1024)?)
}

/// Every file of every step, by the engine in `at` and by Git in `gits`: the comparison (also with all lines, and without
/// white space), the saved patch and both texts for the colours. How many comparisons there were, and what the engine
/// refused. (`gits` is another clone where the index can't be read: `git diff-tree` ends with an error then, though `git show`,
/// `git log -p` and `git diff` go on.)
fn compared(what: &str, at: &Path, gits: &Path, steps: &[Step]) -> (usize, Vec<String>) {
    let ours = native();
    let (place, their_place) = (ours.open(at).unwrap(), native().open(gits).unwrap());
    let (mut count, mut refused) = (0, Vec::new());
    for step in steps {
        for (path, old_path) in changed(gits, step) {
            for (ignore_whitespace, full_context) in [(false, false), (true, false), (false, true)] {
                let request = DiffRequest {
                    directory: place.command_directory().clone(),
                    path: path.clone(),
                    old_path: old_path.clone(),
                    kind: DiffKind::Commit,
                    commit: Some(step.0.clone()),
                    parent: step.1.clone(),
                    ignore_whitespace,
                    full_context,
                };
                let request_of_git =
                    DiffRequest { directory: their_place.command_directory().clone(), ..request.clone() };
                let what = format!("{what}: {path}, {ignore_whitespace}, {full_context}");
                let mut shown = match ours.patch(&place, &request) {
                    Ok(shown) => shown,
                    Err(error) => {
                        assert!(unsupported(&error).is_some(), "{what}: {error:#}");
                        refused.push(format!("{path}: {error:#}"));
                        continue;
                    }
                };
                let mut by_git = oracle::patch(&request_of_git).unwrap();
                assert!(!by_git.is_empty() || ignore_whitespace, "{what}: nothing to compare");
                let mut saved = Vec::new();
                match ours.export_patch(&place, &request, &mut saved, None) {
                    Ok(()) => {
                        let saved_by_git = oracle::diff(&request_of_git, false).unwrap();
                        assert_eq!(String::from_utf8_lossy(&saved), String::from_utf8_lossy(&saved_by_git), "{what}");
                        assert!(!saved.is_empty() || ignore_whitespace, "{what}: nothing was compared");
                    }
                    Err(error) => {
                        assert!(unsupported(&error).is_some() && saved.is_empty(), "{what}: {error:#}");
                        refused.push(format!("{path}, saved: {error:#}"));
                        // (only the words after `@@` are not the driver's)
                        for lines in [&mut shown, &mut by_git] {
                            let heads = lines.iter_mut().filter(|line| line.kind == PatchLineKind::Hunk);
                            heads.for_each(|line| line.text.truncate(line.text.rfind("@@").unwrap() + 2));
                        }
                    }
                }
                assert_eq!(shown, by_git, "{what}");
                for new_side in [false, true] {
                    let text = ours.side_text(&place, &request, new_side).unwrap();
                    assert_eq!(text, gits_side(&request_of_git, new_side), "{what}, {new_side}");
                }
                count += 1;
            }
        }
    }
    assert!(ours.cli_attempts().is_empty(), "{:?}", ours.cli_attempts());
    (count, refused)
}

/// What is refused in every repository, and is here, too: a file that became a link; and by a rule, the saved patch of a file
/// whose driver chooses the words after `@@`, and a file with NUL bytes that is to be shown as text.
fn as_everywhere(refused: &[String], rules: bool) -> bool {
    let is = |said: &String, start: &str, words: &str| said.starts_with(start) && said.contains(words);
    let by_a_rule = |said: &String| {
        is(said, "program.txt, saved: ", "the diff driver")
            || is(said, "new.txt, saved: ", "the diff driver")
            || is(said, "binary.bin: ", "content with a NUL byte as text")
    };
    let (ruled, others): (Vec<&String>, Vec<&String>) = refused.iter().partition(|said| by_a_rule(said));
    ruled.is_empty() != rules
        && !others.is_empty()
        && others.iter().all(|said| is(said, "to-link: ", "the path changed between a file, a link"))
}

/// A bare clone, one that has a linked worktree (seen from both), and a repository that was made bare where it is.
#[test]
fn every_kind_of_file_is_compared_as_git_does() {
    for format in ["sha1", "sha256"] {
        let sb = Sandbox::new("bare_patches");
        let (work, steps) = history(&sb, format);
        let clone = |name: &str| {
            let bare = sb.path(name);
            git_ok(&sb.root, &["clone", "-q", "--bare", &work.to_string_lossy(), &bare.to_string_lossy()]);
            bare
        };
        let (bare, with_worktree, linked) = (clone("bare.git"), clone("with.git"), sb.path("linked"));
        git_ok(&with_worktree, &["worktree", "add", "-q", "--detach", &linked.to_string_lossy(), &steps[0].0]);
        let packed = clone("packed.git");
        git_ok(&packed, &["repack", "-q", "-a", "-d"]);
        for (what, at) in
            [("bare", &bare), ("with a worktree", &with_worktree), ("linked", &linked), ("packed", &packed)]
        {
            assert_eq!(native().open(at).unwrap().is_bare, what != "linked");
            let (count, refused) = compared(&format!("{format}, {what}"), at, at, &steps);
            println!("EVIDENCE|{format}, {what}: {count} comparisons");
            // (the linked worktree has the `.gitattributes` of its commit)
            assert!(count > 100 && as_everywhere(&refused, what == "linked"), "{what}: {count}, {refused:?}");
        }
        git_ok(&work, &["config", "core.bare", "true"]);
        let (count, refused) =
            compared(&format!("{format}, made bare"), &work.join(".git"), &work.join(".git"), &steps);
        assert!(count > 100 && as_everywhere(&refused, false), "{count}, {refused:?}");
    }
}

/// Where the rules come from. `counts`: they do, in Git and here.
#[test]
fn the_attributes_of_a_bare_repository_are_gits() {
    const RULES: &str = "text.txt binary\nplain.txt -diff\nbinary.bin diff\nprogram.txt diff=python\ncrlf.txt eol=crlf\n\
                         large.bin filter=lfs diff=lfs merge=lfs -text\nnew.txt diff=own\n";
    let sb = Sandbox::new("bare_attributes");
    let (work, steps) = history(&sb, "sha1");
    type Change<'a> = &'a dyn Fn(&Path);
    let file = |bare: &Path, name: &str| {
        std::fs::create_dir_all(bare.join(name).parent().unwrap()).unwrap();
        std::fs::write(bare.join(name), RULES).unwrap();
    };
    let places: [(&str, Change, bool); 6] = [
        ("none", &|_| (), false),
        ("info/attributes", &|bare| file(bare, "info/attributes"), true),
        (
            "core.attributesFile",
            &|bare| {
                file(bare, "elsewhere/mine");
                let name = bare.join("elsewhere/mine").to_string_lossy().replace('\\', "/");
                git_ok(bare, &["config", "core.attributesFile", &name]);
            },
            true,
        ),
        ("a file in its own folder", &|bare| file(bare, ".gitattributes"), false),
        // (the commits have a rule for `plain.txt` and `program.txt`, and so has this index)
        ("an index", &|bare| drop(git_ok(bare, &["read-tree", "main"])), false),
        ("an index that cannot be read", &|bare| std::fs::write(bare.join("index"), "no index").unwrap(), false),
    ];
    for (n, (what, change, counts)) in places.into_iter().enumerate() {
        let bare = sb.path(&format!("bare-{n}.git"));
        git_ok(&sb.root, &["clone", "-q", "--bare", &work.to_string_lossy(), &bare.to_string_lossy()]);
        git_ok(&bare, &["config", "diff.own.xfuncname", "^line.*$"]);
        change(&bare);
        let text = git_ok(&bare, &["show", "--format=", &steps[1].0, "--", "text.txt"]);
        assert_eq!(text.contains("Binary files"), counts, "{what}: Git's own answer");
        let without = sb.path("bare-0.git");
        let gits = if what == "an index that cannot be read" { &without } else { &bare };
        let (count, refused) = compared(what, &bare, gits, &steps);
        println!("EVIDENCE|{what}: {count} comparisons");
        assert!(count > 100 && as_everywhere(&refused, counts), "{what}: {count}, {refused:?}");
    }
    // the tree that `attr.tree` names is not read, here as elsewhere, and that is said
    let bare = sb.path("bare-tree.git");
    git_ok(&sb.root, &["clone", "-q", "--bare", &work.to_string_lossy(), &bare.to_string_lossy()]);
    git_ok(&bare, &["config", "attr.tree", "main"]);
    let (count, refused) = compared("attr.tree", &bare, &bare, &steps[..2]);
    assert!(count == 0 && refused.iter().all(|said| said.contains("attr.tree")), "{count}, {refused:?}");
}

/// What needs a file of the working folder, or its index, is refused by name, and a request about another folder too.
#[test]
fn what_reads_the_working_folder_is_refused_in_a_bare_repository() {
    let sb = Sandbox::new("bare_refused");
    let (work, steps) = history(&sb, "sha1");
    let bare = sb.path("bare.git");
    git_ok(&sb.root, &["clone", "-q", "--bare", &work.to_string_lossy(), &bare.to_string_lossy()]);
    git_ok(&bare, &["read-tree", "main"]);
    let git = native();
    let place = git.open(&bare).unwrap();
    let request = |kind, directory: &Path| DiffRequest {
        directory: directory.to_path_buf(),
        path: "config".to_string(),
        old_path: None,
        kind,
        commit: Some(steps[1].0.clone()),
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    };
    for kind in [DiffKind::Worktree, DiffKind::Index, DiffKind::Untracked, DiffKind::Conflict] {
        let error = git.patch(&place, &request(kind, place.command_directory())).expect_err("no working folder");
        assert!(format!("{error:#}").contains("no working folder"), "{kind:?}: {error:#}");
        let mut saved = Vec::new();
        let error = git.export_patch(&place, &request(kind, place.command_directory()), &mut saved, None);
        assert!(format!("{:#}", error.expect_err("no working folder")).contains("no working folder"), "{kind:?}");
        assert!(saved.is_empty());
    }
    let error = git.patch(&place, &request(DiffKind::Commit, &work)).expect_err("another folder");
    assert!(format!("{error:#}").contains("another checkout"), "{error:#}");
}
