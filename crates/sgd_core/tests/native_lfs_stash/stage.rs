//! Staging Git LFS files: the same contents, pointers and refusals as `git add -A` with git-lfs gives.

use super::*;
use sgd_core::Change;

fn change(path: &str) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code: '.',
        worktree_code: 'M',
        is_untracked: false,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

fn entries(folder: &Path) -> String {
    run(folder, &["ls-files", "--stage"])
}

impl Case {
    /// Everything that is changed or new.
    fn stage_all_as_git(&self) {
        let git = engine();
        let status = git.status(&git.open(&self.ours).unwrap()).unwrap();
        let paths: Vec<&str> = status.changes.iter().map(|change| change.path.as_str()).collect();
        assert!(!paths.is_empty());
        self.assert_stage_twin(&paths);
    }

    fn stage(&self, paths: &[&str]) -> anyhow::Result<()> {
        self.stage_with(paths, &Cancel::new(), |_| None)
    }

    fn stage_with(
        &self,
        paths: &[&str],
        cancel: &Cancel,
        hook: impl FnMut(&str) -> Option<bool> + 'static,
    ) -> anyhow::Result<()> {
        let git = engine();
        let location = git.open(&self.ours)?;
        let changes: Vec<Change> = paths.iter().map(|path| change(path)).collect();
        sgd_core::native_write::set_failpoint(Some(Box::new(hook)));
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            git.stage_with_progress(&location, &changes, None, None, cancel)
        }));
        sgd_core::native_write::set_failpoint(None);
        done.unwrap_or_else(|_| Err(anyhow::anyhow!("died")))
    }

    /// `git add -A` in a copy, and the engine here: the same index, store and status.
    fn assert_stage_twin(&self, paths: &[&str]) {
        let oracle = self.sandbox.path(&["stage-oracle"]);
        let _ = std::fs::remove_dir_all(oracle.as_path());
        copy_folder(&self.ours, &oracle);
        run(&oracle, &[&["add", "-A", "--"], paths].concat());
        self.stage(paths).unwrap();
        assert_eq!(entries(&self.ours), entries(&oracle));
        assert_eq!(differing(&stored(&self.ours), &stored(&oracle)), [""; 0], "the stores differ");
        assert_eq!(files(&self.ours), files(&oracle));
        let status = ["status", "--porcelain"];
        // (asked in a copy of ours as well: where the times in the index still fit, Git does not look into the file again, so
        // that the answer would depend on how long the test took)
        let copy = self.sandbox.path(&["stage-ours"]);
        let _ = std::fs::remove_dir_all(copy.as_path());
        copy_folder(&self.ours, &copy);
        assert_eq!(run(&copy, &status), run(&oracle, &status));
        assert_eq!(waiting(&self.ours), [""; 0]);
    }

    fn assert_nothing_staged(&self, paths: &[&str], names: &[&str]) {
        let before = (state(&self.ours), stored(&self.ours));
        let error = format!("{:#}", self.stage(paths).expect_err("a refusal"));
        assert!(names.iter().all(|name| error.contains(name)), "{error}");
        assert!(before == (state(&self.ours), stored(&self.ours)), "something changed: {error}");
        assert_eq!(waiting(&self.ours), [""; 0]);
    }
}

#[test]
fn every_kind_of_file_is_staged_as_git_with_git_lfs_does() {
    let case = case("lfs_stage_kinds");
    case.write("a.bin", &big(3, 6_000));
    case.write("b.bin", &big(2, 3_000)); // touched, and the same
    case.write("c.txt", b"other\n");
    case.write("folder/new.bin", &big(4, 2_000_000));
    case.write("folder/twice.bin", &big(4, 2_000_000));
    case.write("folder/beside.txt", b"beside\n");
    case.write("empty.bin", b"");
    case.write("pointer.bin", &pointer(b"somewhere else"));
    let text = String::from_utf8(pointer(b"x")).unwrap();
    case.write("nearly.bin", text.replace("size", "sise").as_bytes());
    case.write("extended.bin", text.replacen("oid", &format!("ext-0-x sha256:{}\noid", hex(b"y")), 1).as_bytes());
    case.write("one.bin", b"x");
    for name in ["x.lf", "x.crlf", "x.id"] {
        case.write(name, b"one\r\ntwo $Id$\r\n");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        case.write("run.bin", &big(5, 100));
        std::fs::set_permissions(case.ours.join("run.bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("a.bin", case.ours.join("link.bin")).unwrap();
    }
    case.assert_stage_twin(&["a.bin", "b.bin", "folder"]);
    case.stage_all_as_git();
}

#[test]
fn rules_that_are_new_or_deleted_in_the_same_request_count_as_with_git() {
    let case = case("lfs_stage_rules");
    case.write(".gitattributes", format!("{RULES}*.dat filter=lfs\n\"with space.big\" filter=lfs\n").as_bytes());
    case.write("with space.big", &big(9, 4_000));
    case.write("folder/.gitattributes", b"*.raw filter=lfs\n*.bin -filter\n");
    case.write("x.dat", &big(3, 4_000));
    case.write("folder/x.raw", &big(4, 4_000));
    case.write("folder/x.bin", &big(5, 4_000));
    case.stage_all_as_git();
    std::fs::remove_file(case.ours.join(".gitattributes")).unwrap();
    std::fs::remove_file(case.ours.join("folder/.gitattributes")).unwrap();
    case.write("a.bin", &big(6, 4_000));
    case.write("folder/x.raw", &big(7, 4_000));
    case.write("new.bin", &big(8, 4_000));
    case.stage_all_as_git();
}

#[test]
fn a_marked_file_and_a_conflict_are_staged_as_with_git() {
    let case = case("lfs_stage_marked");
    case.write("meant.bin", &big(3, 4_000));
    run(&case.ours, &["add", "--intent-to-add", "meant.bin"]);
    case.assert_stage_twin(&["meant.bin"]);
    run(&case.ours, &["update-index", "--assume-unchanged", "a.bin"]);
    case.write("a.bin", &big(4, 4_000));
    case.assert_stage_twin(&["a.bin"]);
    run(&case.ours, &["update-index", "--no-assume-unchanged", "a.bin"]);
    case.sandbox.commit(&case.ours, "mine");
    run(&case.ours, &["switch", "--quiet", "-c", "other", "HEAD^"]);
    case.write("a.bin", &big(5, 4_000));
    case.sandbox.commit(&case.ours, "theirs");
    let merged = common::command().current_dir(&case.ours).args(["merge", "main"]).output().unwrap();
    assert!(!merged.status.success());
    case.write("a.bin", &big(6, 4_000));
    case.assert_stage_twin(&["a.bin"]);
}

/// The entry has the file's stat, so that a later status compares nothing: a filter that fails would be seen.
#[test]
fn a_status_after_staging_does_not_read_the_large_files() {
    let case = case("lfs_stage_stat");
    for name in ["a.bin", "b.bin", "new.bin"] {
        if name != "b.bin" {
            case.write(name, &big(3, 4_000));
        }
        let file = std::fs::File::options().write(true).open(case.ours.join(name)).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(100)).unwrap();
    }
    case.stage(&["a.bin", "b.bin", "new.bin"]).unwrap();
    run(&case.ours, &["config", "filter.lfs.process", ""]);
    run(&case.ours, &["config", "filter.lfs.clean", "false"]);
    assert_eq!(run(&case.ours, &["status", "--porcelain"]), "M  a.bin\nA  new.bin\n");
}

#[test]
fn what_is_refused_is_refused_before_a_content_is_copied() {
    let case = case("lfs_stage_refused");
    case.write("a.bin", &big(3, 4_000));
    case.write("c.txt", b"other\n");
    for (key, value) in [("filter.lfs.clean", "other %f"), ("lfs.storage", "elsewhere"), ("lfs.extension.x.clean", "x")]
    {
        let known = common::command().current_dir(&case.ours).args(["config", key]).output().unwrap().stdout;
        run(&case.ours, &["config", key, value]);
        case.assert_nothing_staged(&["a.bin", "c.txt"], &["lfs", "nothing was changed"]);
        match String::from_utf8(known).unwrap().trim() {
            "" => run(&case.ours, &["config", "--unset", key]),
            known => run(&case.ours, &["config", key, known]),
        };
    }
    let rules =
        format!("{RULES}*.u16 filter=lfs working-tree-encoding=UTF-16LE\n*.nt filter=lfs text\n*.x filter=other\n");
    case.write(".gitattributes", rules.as_bytes());
    case.write("x.u16", b"x\0\n\0");
    case.assert_nothing_staged(&["a.bin", "x.u16"], &["x.u16", "working-tree-encoding"]);
    run(&case.ours, &["config", "filter.other.clean", "cat"]);
    case.write("x.x", b"x\n");
    case.assert_nothing_staged(&["a.bin", "x.x"], &["x.x", "“other” filter"]);
    // the line ends of the pointer itself, as Git says it
    case.write("x.nt", &big(4, 4_000));
    run(&case.ours, &["config", "core.autocrlf", "true"]);
    run(&case.ours, &["config", "core.safecrlf", "true"]);
    case.assert_nothing_staged(&["a.bin", "x.nt"], &["fatal: LF would be replaced by CRLF in x.nt"]);
    let gits = common::command().current_dir(&case.ours).args(["add", "x.nt"]).output().unwrap();
    assert!(String::from_utf8_lossy(&gits.stderr).contains("fatal: LF would be replaced by CRLF in x.nt"), "{gits:?}");
}

/// The question about a conflict outside a sparse checkout comes before a content is copied.
#[test]
fn a_question_comes_before_a_content_is_copied() {
    let case = case("lfs_stage_question");
    case.write("out/x.txt", b"one\n");
    case.sandbox.commit(&case.ours, "outside");
    run(&case.ours, &["switch", "--quiet", "-c", "other"]);
    std::fs::remove_file(case.ours.join("out/x.txt")).unwrap();
    case.sandbox.commit(&case.ours, "deleted");
    run(&case.ours, &["switch", "--quiet", "main"]);
    case.write("out/x.txt", b"two\n");
    case.sandbox.commit(&case.ours, "changed");
    let merged = common::command().current_dir(&case.ours).args(["merge", "other"]).output().unwrap();
    assert!(!merged.status.success());
    run(&case.ours, &["sparse-checkout", "set", "--cone", "in"]);
    let _ = std::fs::remove_file(case.ours.join("out/x.txt"));
    case.write("new.bin", &big(3, 4_000));
    let (git, before) = (engine(), (state(&case.ours), stored(&case.ours)));
    let location = git.open(&case.ours).unwrap();
    let changes = [change("new.bin"), change("out/x.txt")];
    let error = git.stage(&location, &changes).unwrap_err();
    let asked = sgd_core::stage_deletes(&error).unwrap_or_else(|| panic!("{error:#}")).clone();
    assert!(before == (state(&case.ours), stored(&case.ours)));
    git.stage_with_progress(&location, &changes, Some(&asked), None, &Cancel::new()).unwrap();
    assert!(case.object(&big(3, 4_000)).exists());
    assert!(run(&case.ours, &["show", ":new.bin"]).as_bytes() == pointer(&big(3, 4_000)));
}

#[test]
fn a_kill_or_an_error_at_each_step_stages_nothing_and_the_next_try_all() {
    let steps =
        ["lfs:copy", "lfs:part", "lfs:entered", "lfs:full", "lfs:rename", "lfs:space", "lfs:folder", "index:install"];
    for dies in [true, false] {
        for at in steps {
            let case = case(&format!("lfs_stage_kill_{dies}_{}", at.replace(':', "_")));
            case.write("a.bin", &big(3, 1_500_000));
            case.write("new.bin", &big(4, 9_000));
            let before = state(&case.ours);
            let done = case.stage_with(&["a.bin", "new.bin"], &Cancel::new(), move |step| (step == at).then_some(dies));
            let error = format!("{:#}", done.expect_err("it stopped"));
            assert!(state(&case.ours) == before, "{at}: {error}");
            for (name, bytes) in stored(&case.ours) {
                assert!(name.ends_with(&hex(&bytes)), "{at}: {name} is not whole");
            }
            assert!(dies || waiting(&case.ours).is_empty(), "{at}: {:?}", waiting(&case.ours));
            // (the lock of a process that is gone: this test's process lives on)
            let _ = std::fs::remove_file(case.ours.join(".git/index.lock"));
            case.stage(&["a.bin", "new.bin"]).unwrap_or_else(|error| panic!("{at}: {error:#}"));
            assert!(case.object(&big(3, 1_500_000)).exists() && case.object(&big(4, 9_000)).exists(), "{at}");
            assert_eq!(run(&case.ours, &["status", "--porcelain"]), "M  a.bin\nA  new.bin\n", "{at}");
        }
    }
}

#[test]
fn cancel_within_a_large_file_stages_nothing() {
    let case = case("lfs_stage_cancel");
    case.write("a.bin", &big(3, 9_000_000));
    case.write("c.txt", b"other\n");
    let (before, cancel) = ((state(&case.ours), stored(&case.ours)), Cancel::new());
    let (stop, parts) = (cancel.clone(), Rc::new(Cell::new(0)));
    let counted = parts.clone();
    let done = case.stage_with(&["a.bin", "c.txt"], &cancel, move |step| {
        if step == "lfs:part" {
            counted.set(counted.get() + 1);
            if counted.get() == 2 {
                stop.cancel();
            }
        }
        None
    });
    assert!(done.unwrap_err().is::<sgd_core::Cancelled>());
    assert!(parts.get() < 9, "{} parts", parts.get());
    assert!(before == (state(&case.ours), stored(&case.ours)));
    assert_eq!(waiting(&case.ours), [""; 0]);
}

#[test]
fn staging_tells_how_far_it_is() {
    let case = case("lfs_stage_progress");
    case.write("a.bin", &big(3, 9_000_000));
    let told = RefCell::new(Vec::new());
    let git = engine();
    let location = git.open(&case.ours).unwrap();
    let progress = |progress: Progress| told.borrow_mut().push(progress);
    git.stage_with_progress(&location, &[change("a.bin")], None, Some(&progress), &Cancel::new()).unwrap();
    let mut told = told.into_inner();
    let last = told.pop().unwrap();
    assert_eq!((last.phase.as_str(), last.can_cancel), (Progress::FINISHING, false));
    assert!(told.iter().all(|progress| progress.phase == Progress::STORING_LARGE_FILES && progress.can_cancel));
    assert_eq!(told[0].detail.as_deref(), Some("0 of 9 MB"));
}
