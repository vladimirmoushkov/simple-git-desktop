//! Speed-up twins T4, T5 and T6 (artifacts design note "speedup-native", section 7) for the incremental status
//! (`Git::status_since`): its journal handed over as a watch hands it (`since`, `now`, the working-tree paths, or None
//! when events were lost), its answers against Git 2.56.1's own status.
//!
//! - T4: lost events (an injected None) and a flood of 200,000 events both end in a full scan with Git's answer.
//! - T5: another program switches branches (`git switch`) between two statuses: ours equals Git's after it, whether the
//!   journal holds what the switch wrote or nothing of it.
//! - T6: with Git's own file monitor (the built-in daemon) and untracked-files cache on, the incremental statuses and a
//!   stage by the engine leave no FSMN or UNTR in the index, our statuses stay Git's, and Git sees a change made after
//!   the write.

use super::rawindex::RawIndex;
use super::*;
use sgd_core::{Git, ReadOptions, ReadRoute, RepositoryLocation, RepositoryStatus, WatchJournal};

/// What two statuses must agree on: the branch line and every row.
fn describe(status: &RepositoryStatus) -> String {
    let mut text = format!(
        "{:?}|{:?}|{:?}|{}|{}|{:?}",
        status.head, status.branch, status.upstream, status.ahead, status.behind, status.operation
    );
    for change in &status.changes {
        text.push_str(&format!("\n{change:?}"));
    }
    text
}

/// The built-in engine, and the command Git (2.56.1 in the gates) whose parsed `git status` is the oracle.
struct Twins {
    ours: Git,
    theirs: Git,
    location: RepositoryLocation,
    position: u64,
}

impl Twins {
    fn open(dir: &Path) -> Twins {
        let ours = common::native(Vec::new());
        let theirs = common::git();
        theirs.set_read_options(ReadOptions { status: ReadRoute::Command, ..ReadOptions::default() });
        let location = ours.open(dir).expect("the checkout opens");
        let twins = Twins { ours, theirs, location, position: 0 };
        // The first status has no journal: a full scan, kept at position 0.
        twins.ours.status_since(&twins.location, &WatchJournal { since: u64::MAX, now: 0, paths: None }).unwrap();
        twins
    }

    /// Our status given `paths` (None: the watch lost events) since the last one, checked against Git's; the route it
    /// took.
    fn read(&mut self, paths: Option<Vec<String>>, what: &str) -> &'static str {
        let journal = WatchJournal { since: self.position, now: self.position + 1, paths };
        self.position += 1;
        let ours = self.ours.status_since(&self.location, &journal).expect("our status");
        let route = self.ours.last_route("status").expect("a route");
        let theirs = self.theirs.status_command(&self.location).expect("git status");
        assert_eq!(describe(&ours), describe(&theirs), "{what}: ours (route {route}) against Git's");
        route
    }

    fn change(&self, path: &str) -> sgd_core::Change {
        let status = self.ours.status(&self.location).expect("status");
        status.changes.into_iter().find(|change| change.path == path).unwrap_or_else(|| panic!("no row for {path}"))
    }
}

/// T4: an injected None and a flood of 200,000 events (more than the checkout's entries can justify) both end in a
/// full scan, and its answer is Git's.
#[test]
fn t4_lost_events_and_a_flood_end_in_a_full_scan_with_gits_answer() {
    let sb = Sandbox::new("speed_t4");
    let dir = recipe(&sb, "t4");
    for n in 0..300 {
        write(&dir, &format!("many/f{}/file{n}.txt", n % 12), &format!("file {n}\n"));
    }
    git_ok(&dir, &["add", "-A"]);
    git_ok(&dir, &["commit", "-q", "-m", "many files"]);
    let mut twins = Twins::open(&dir);
    write(&dir, "d.txt", "delta, changed\n");
    assert_eq!(twins.read(Some(vec!["d.txt".into()]), "an edit"), "incremental");

    write(&dir, "a.txt", "alpha, changed while events were lost\n");
    write(&dir, "lost/new.txt", "new\n");
    assert_eq!(twins.read(None, "lost events"), "native");
    assert_eq!(twins.read(Some(Vec::new()), "nothing changed after the full scan"), "incremental");

    write(&dir, "many/f3/file3.txt", "changed in the flood\n");
    std::fs::remove_file(dir.join("many/f4/file4.txt")).unwrap();
    write(&dir, "flood/kept.txt", "kept\n");
    let mut flood: Vec<String> = (0..200_000).map(|n| format!("flood/gone{}/f{n}.tmp", n % 97)).collect();
    flood.extend(["many/f3/file3.txt", "many/f4/file4.txt", "flood/kept.txt"].map(String::from));
    assert_eq!(twins.read(Some(flood), "a flood of 200,000 events"), "native");
    assert_eq!(twins.read(Some(vec!["d.txt".into()]), "after the flood"), "incremental");
    evidence(
        "incremental-twins",
        "T4: lost events and a flood of 200,000 paths read in full, each equal to Git's status",
    );
}

/// A journal path libgit2 cannot take (a NUL in it) is never left out of the answer: the status is read in full.
#[test]
fn a_journal_path_libgit2_cannot_take_ends_in_a_full_scan() {
    let sb = Sandbox::new("unusable_path");
    let dir = recipe(&sb, "unusable");
    let mut twins = Twins::open(&dir);
    write(&dir, "d.txt", "delta, changed\n");
    write(&dir, "dir/b.txt", "bravo, changed\n");
    assert_eq!(twins.read(Some(vec!["d.txt".into(), "dir/b.txt\0".into()]), "a path with a NUL"), "native");
    assert_eq!(twins.read(Some(vec!["d.txt".into()]), "the next one"), "incremental");
}

/// The files outside the working folder that decide what a status shows: the watch does not report them, so a status
/// with an empty journal has to notice each of them itself.
#[test]
fn a_rule_file_outside_the_working_folder_that_changed_is_noticed() {
    /// The configuration (`<outside>` is the folder of the sandbox), the changed file, its text before and after.
    type Case = (&'static str, &'static str, &'static str, &'static str, &'static str);
    let attributes = ("# nothing\n", "*.txt text\n");
    let ignore = ("# nothing\n", "*.log\n");
    let cases: [Case; 7] = [
        ("core.attributesFile", "[core]\n\tattributesFile = <outside>/rules\n", "rules", attributes.0, attributes.1),
        ("info/attributes", "", "repo/.git/info/attributes", attributes.0, attributes.1),
        ("core.excludesFile", "[core]\n\texcludesFile = <outside>/rules\n", "rules", ignore.0, ignore.1),
        ("info/exclude", "", "repo/.git/info/exclude", ignore.0, ignore.1),
        (
            "an included configuration file",
            "[include]\n\tpath = <outside>/more\n",
            "more",
            "[core]\n\tautocrlf = false\n",
            "[core]\n\tautocrlf = input\n[core]\n\texcludesFile = <outside>/ignored\n",
        ),
        (
            "a file an included one includes",
            "[include]\n\tpath = <outside>/first\n",
            "more",
            "",
            "[core]\n\texcludesFile = <outside>/ignored\n",
        ),
        (
            "the worktree's own configuration",
            "[extensions]\n\tworktreeConfig = true\n",
            "repo/.git/config.worktree",
            "",
            "[core]\n\texcludesFile = <outside>/ignored\n",
        ),
    ];
    for (what, config, file, before, after) in cases {
        let sb = Sandbox::new("outside_rules");
        let dir = sb.init("repo");
        let outside = dir.parent().unwrap().to_path_buf();
        let place = |text: &str| text.replace("<outside>", &outside.to_string_lossy().replace('\\', "/"));
        write(&outside, "ignored", "*.log\n");
        write(&outside, "first", &place("[include]\n\tpath = <outside>/more\n"));
        write(&dir, "a.txt", "x\r\ny\r\n");
        sb.commit(&dir, "base");
        let own = std::fs::read_to_string(dir.join(".git/config")).unwrap();
        std::fs::write(dir.join(".git/config"), own + &place(config)).unwrap();
        std::fs::create_dir_all(dir.join(".git/info")).unwrap();
        write(&outside, file, &place(before));
        write(&dir, "new.log", "not tracked\n");
        // not as the index has it, so its content is compared
        let time = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
        std::fs::File::options().write(true).open(dir.join("a.txt")).unwrap().set_modified(time).unwrap();

        let mut twins = Twins::open(&dir);
        assert_eq!(twins.read(Some(Vec::new()), what), "incremental", "{what}");
        let rows = |twins: &Twins| twins.theirs.status_command(&twins.location).unwrap().changes;
        let old = rows(&twins);
        write(&outside, file, &place(after));
        assert_ne!(old, rows(&twins), "{what}: the case changes nothing in Git either");
        twins.read(Some(Vec::new()), what);
    }
}

/// T5: Git 2.56.1 switches branches between two statuses. Ours equals Git's after it, with the journal holding the
/// paths the switch wrote (as the watch reports them) and with a journal that holds none of them: the index and HEAD
/// changed, so the paths alone are not trusted. Every other pair of switches throws an edit away
/// (`--discard-changes`): a row of the kept status that is gone after it.
#[test]
fn t5_another_program_switches_between_two_statuses() {
    let sb = Sandbox::new("speed_t5");
    let dir = recipe(&sb, "t5");
    // more for the switch to write: a folder only on `other`, a file that becomes a folder, a removed folder
    git_ok(&dir, &["switch", "-q", "other"]);
    for n in 0..20 {
        write(&dir, &format!("only-other/o{n}.txt"), &format!("other {n}\n"));
    }
    std::fs::remove_file(dir.join("keep.txt")).unwrap();
    write(&dir, "keep.txt/inside.txt", "a folder now\n");
    std::fs::remove_dir_all(dir.join("dir/sub")).unwrap();
    git_ok(&dir, &["add", "-A"]);
    git_ok(&dir, &["commit", "-q", "-m", "other third"]);
    git_ok(&dir, &["switch", "-q", "main"]);
    let mut twins = Twins::open(&dir);
    let mut routes = Vec::new();
    for round in 0..12 {
        let branch = if round % 2 == 0 { "other" } else { "main" };
        // an edit the switch carries along, read before the switch
        let note = format!("notes/n{}.txt", round % 3);
        if round % 4 == 3 {
            let _ = std::fs::remove_file(dir.join(&note));
        } else {
            write(&dir, &note, &format!("note {round}\n"));
        }
        // an edit of a file both branches hold alike: the switch carries it along, or throws it away and so changes a
        // row the kept status has
        let discards = round % 4 >= 2;
        write(&dir, "d.txt", &format!("delta, round {round}\n"));
        twins.read(Some(vec![note.clone(), "d.txt".into()]), &format!("round {round}: the edits"));
        assert_eq!(twins.change("d.txt").worktree_code, 'M', "round {round}: the edit has no row");
        let before = git_ok(&dir, &["rev-parse", "HEAD"]);
        if discards {
            git_ok(&dir, &["switch", "-q", "--discard-changes", branch]);
        } else {
            git_ok(&dir, &["switch", "-q", branch]);
        }
        let after = git_ok(&dir, &["rev-parse", "HEAD"]);
        let mut written: Vec<String> =
            git_ok(&dir, &["diff", "--name-only", before.trim(), after.trim()]).lines().map(String::from).collect();
        assert!(!written.is_empty(), "round {round}: the switch to {branch} wrote nothing");
        if discards {
            written.push("d.txt".into());
        }
        // even rounds: the journal holds what the switch wrote; odd rounds: none of it
        let paths = if round % 2 == 0 { written } else { Vec::new() };
        routes.push(twins.read(Some(paths), &format!("round {round}: after git switch {branch}")));
        assert_eq!(std::fs::read(dir.join("d.txt")).unwrap() == b"delta\n", discards, "round {round}: the edit");
    }
    evidence(
        "incremental-twins",
        format!("T5: 12 switches by Git, each status equal to Git's after it (routes {routes:?})"),
    );
}

/// Stops the built-in daemon when the test ends (as `index_features::Daemon`, which is private there).
struct Daemon(PathBuf);

impl Drop for Daemon {
    fn drop(&mut self) {
        for _ in 0..3 {
            let stopped = git_try(&self.0, &["fsmonitor--daemon", "stop"]);
            let running = git_try(&self.0, &["fsmonitor--daemon", "status"]);
            if stopped.code != TIMED_OUT && running.code != 0 && running.code != TIMED_OUT {
                break;
            }
        }
    }
}

fn finished(out: Out) -> Out {
    assert!(out.code != TIMED_OUT, "{}", out.text());
    out
}

fn extensions(dir: &Path) -> RawIndex {
    RawIndex::read(&git_dir(dir).join("index")).expect("raw index")
}

/// T6: with Git's own file monitor and untracked-files cache on, the incremental statuses and a stage by the engine
/// leave no FSMN or UNTR, every status of ours equals Git's, and Git's next status sees a change made after the write.
#[test]
fn t6_with_gits_own_monitor_and_cache_on_our_statuses_and_write_leave_no_fsmn_or_untr() {
    let sb = Sandbox::new("speed_t6");
    let dir = recipe(&sb, "t6");
    let _daemon = Daemon(dir.clone());
    let probe = git_try(&dir, &["fsmonitor--daemon", "status"]);
    let supported = !probe.stderr.contains("not supported") && !probe.stderr.contains("not a git command");
    assert!(supported, "GAP: this Git has no built-in fsmonitor daemon; T6 cannot run (not a pass): {}", probe.text());
    git_ok(&dir, &["config", "core.fsmonitor", "true"]);
    git_ok(&dir, &["config", "core.untrackedCache", "true"]);
    write(&dir, "untracked/u.txt", "untracked\n");
    for _ in 0..2 {
        finished(git_try_default_locks(&dir, &["status", "--porcelain"]));
        finished(git_try_default_locks(&dir, &["update-index", "--refresh"]));
    }
    let before = extensions(&dir);
    assert!(
        before.has_extension("FSMN") && before.has_extension("UNTR"),
        "GAP: Git did not write FSMN and UNTR: {:?}",
        before.extensions
    );

    let mut twins = Twins::open(&dir);
    write(&dir, "d.txt", "delta, changed\n");
    write(&dir, "t6-new.txt", "new\n");
    assert_eq!(twins.read(Some(vec!["d.txt".into(), "t6-new.txt".into()]), "edits"), "incremental");
    let index = std::fs::read(git_dir(&dir).join("index")).unwrap();
    twins.read(Some(Vec::new()), "nothing changed");
    assert_eq!(std::fs::read(git_dir(&dir).join("index")).unwrap(), index, "a status of ours wrote the index");

    let change = twins.change("t6-new.txt");
    twins.ours.stage(&twins.location, &[change]).expect("the engine stages");
    let after = extensions(&dir);
    assert!(!after.has_extension("FSMN") && !after.has_extension("UNTR"), "our write kept {:?}", after.extensions);
    twins.read(Some(vec!["t6-new.txt".into()]), "after our stage");

    // without the token Git scans: a change made after our write is seen
    write(&dir, "dir/b.txt", "bravo, changed after the write\n");
    let git_status = finished(git_try_default_locks(&dir, &["status", "--porcelain"]));
    assert!(git_status.stdout.contains(" M dir/b.txt"), "Git missed a change after our write: {}", git_status.text());
    twins.read(Some(vec!["dir/b.txt".into()]), "a change after our write");
    let rebuilt = extensions(&dir);
    twins.read(Some(Vec::new()), "after Git rebuilt its extensions");
    evidence(
        "incremental-twins",
        format!(
            "T6: before {:?}; after our stage {:?}; after Git's next status {:?}; every status of ours equal to Git's",
            before.extensions, after.extensions, rebuilt.extensions
        ),
    );
}
