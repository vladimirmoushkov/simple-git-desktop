//! libgit2-sys patch 141: a diff of two buffers can leave them unnamed (`DiffOptions::skip_buffer_ids`). Its bit is
//! the deprecated `GIT_DIFF_UPDATE_INDEX` for every other diff.

mod common;

use common::{Sandbox, run};

/// Unnamed buffers give the hunks of a diff that names them, also where libgit2 took "the same name" for "nothing to do".
#[test]
fn a_line_diff_that_names_nothing_has_the_same_hunks() {
    let pairs: [(&[u8], &[u8]); 6] = [
        (b"a\nb\nc\n", b"a\nB\nc\n"),
        (b"same\n", b"same\n"),
        (b"", b"one\n"),
        (b"one\n", b""),
        (b"", b""),
        (b"abc\nmore\n", b"abc\nmore\nand more\n"),
    ];
    for (old, new) in pairs {
        let diff = |skip| {
            let mut options = git2::DiffOptions::new();
            options.context_lines(0).force_text(true).skip_buffer_ids(skip);
            let patch = git2::Patch::from_buffers(old, None, new, None, Some(&mut options)).expect("a patch");
            let hunks: Vec<_> = (0..patch.num_hunks())
                .map(|at| {
                    let (hunk, _) = patch.hunk(at).expect("a hunk");
                    (hunk.old_start(), hunk.old_lines(), hunk.new_start(), hunk.new_lines())
                })
                .collect();
            let delta = patch.delta();
            (hunks, delta.old_file().id().is_zero(), delta.new_file().id().is_zero())
        };
        let (named, unnamed) = (diff(false), diff(true));
        assert_eq!(unnamed.0, named.0, "{old:?} {new:?}");
        assert_eq!(unnamed.0.is_empty(), old == new, "{old:?} {new:?}");
        assert_eq!((named.1, named.2), (false, false), "{old:?} {new:?}");
        assert_eq!((unnamed.1, unnamed.2), (true, true), "{old:?} {new:?}");
    }

    // blobs are named by who hands them in: the bit changes nothing for them
    let sandbox = Sandbox::new("buffer-diffs-blobs");
    let handle = git2::Repository::open(sandbox.init("repo")).unwrap();
    let blob = |text: &[u8]| handle.find_blob(handle.blob(text).unwrap()).unwrap();
    let (one, two) = (blob(b"a\n"), blob(b"b\n"));
    for (old, new) in [(&one, &one), (&one, &two)] {
        let diff = |bit| {
            let mut options = git2::DiffOptions::new();
            options.skip_buffer_ids(bit);
            let patch = git2::Patch::from_blobs(old, None, new, None, Some(&mut options)).expect("a patch");
            let delta = patch.delta();
            (patch.num_hunks(), delta.status(), delta.old_file().id(), delta.new_file().id())
        };
        assert_eq!(diff(true), diff(false));
    }
}

/// For a diff of the index, the working folder or trees the bit of patch 141 is the deprecated
/// `GIT_DIFF_UPDATE_INDEX` as before.
#[test]
fn the_bit_of_skipped_buffer_ids_keeps_its_old_meaning_for_a_diff() {
    let sandbox = Sandbox::new("buffer-diffs-old-bit");
    let folder = sandbox.init("repo");
    for (content, message) in [("1\n2\n", "one"), ("1\n3\n", "two")] {
        sandbox.write(&folder, "f.txt", content);
        run(&folder, &["add", "-A"]);
        run(&folder, &["commit", "-q", "-m", message]);
    }
    let handle = git2::Repository::open(&folder).unwrap();
    let index = folder.join(".git").join("index");
    for (at, (asked, writes)) in [("nothing", false), ("the bit", true), ("update_index", true)].into_iter().enumerate()
    {
        // a file whose time changed and not its content
        let file = std::fs::File::options().write(true).open(folder.join("f.txt")).unwrap();
        let time = std::time::Duration::from_secs(1_000_000_000 + at as u64);
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + time).unwrap();
        drop(file);
        let before = std::fs::read(&index).unwrap();
        let mut options = git2::DiffOptions::new();
        match asked {
            "the bit" => {
                options.skip_buffer_ids(true);
            }
            "update_index" => {
                options.update_index(true);
            }
            _ => {}
        }
        let diff = handle.diff_index_to_workdir(None, Some(&mut options)).unwrap();
        assert_eq!(diff.deltas().len(), 0, "{asked}");
        assert_eq!(std::fs::read(&index).unwrap() != before, writes, "{asked}");
    }

    let tree = |revision: &str| handle.revparse_single(revision).unwrap().peel_to_tree().unwrap();
    let patch = |bit| {
        let mut options = git2::DiffOptions::new();
        options.skip_buffer_ids(bit);
        let (old, new) = (tree("HEAD~1"), tree("HEAD"));
        let diff = handle.diff_tree_to_tree(Some(&old), Some(&new), Some(&mut options)).unwrap();
        let mut text = Vec::new();
        diff.print(git2::DiffFormat::Patch, |_, _, line| {
            text.push(line.origin() as u8);
            text.extend_from_slice(line.content());
            true
        })
        .unwrap();
        text
    };
    assert!(!patch(false).is_empty());
    assert_eq!(patch(true), patch(false));
}
