//! What is flushed to the disk, against Git's `core.fsync`, `core.fsyncMethod` and `core.fsyncObjectFiles`: counted, with
//! the order. What a power cut leaves cannot be tested here. (The recording is the whole process's,
//! so one test runs at a time.)

mod common;

use common::{Sandbox, run};
use sgd_core::native_write::flush::{record_for_tests, sizes_for_tests};
use sgd_core::native_write::set_failpoint;
use sgd_core::{Cancel, CherryPickOptions, Git, RepositoryLocation};
use std::path::PathBuf;
use std::sync::Mutex;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Case {
    _sandbox: Sandbox,
    git: Git,
    folder: PathBuf,
}

impl Case {
    fn new(name: &str, settings: &[(&str, &str)]) -> Case {
        let sandbox = Sandbox::new(name);
        let folder = sandbox.path(&["repo"]);
        std::fs::create_dir_all(&folder).unwrap();
        run(&folder, &["init", "-q", "-b", "main"]);
        run(&folder, &["config", "user.name", "A"]);
        run(&folder, &["config", "user.email", "a@example.invalid"]);
        std::fs::write(folder.join("a.txt"), "one\n").unwrap();
        run(&folder, &["add", "-A"]);
        run(&folder, &["commit", "-qm", "one"]);
        for (key, value) in settings {
            run(&folder, &["config", "--add", key, value]);
        }
        Case { _sandbox: sandbox, git: common::native([]), folder }
    }

    fn at(&self) -> RepositoryLocation {
        self.git.open(&self.folder).unwrap()
    }

    /// What is flushed while `write` runs, in its order.
    fn flushes(&self, write: impl FnOnce(&RepositoryLocation) -> anyhow::Result<()>) -> anyhow::Result<Vec<String>> {
        let at = self.at();
        record_for_tests(true);
        let done = write(&at);
        let notes = record_for_tests(false);
        done.map(|()| notes)
    }

    fn stage(&self) -> anyhow::Result<Vec<String>> {
        std::fs::write(self.folder.join("a.txt"), "two\n").unwrap();
        let changes = self.git.status(&self.at()).unwrap().changes;
        self.flushes(|at| self.git.stage(at, &changes))
    }

    fn commit(&self) -> anyhow::Result<Vec<String>> {
        self.flushes(|at| self.git.commit(at, "two", None, None, &Cancel::new()).map(|_| ()))
    }
}

fn count(notes: &[String], what: &str) -> usize {
    notes.iter().filter(|note| *note == what).count()
}

const FSYNC: (&str, &str) = ("core.fsyncMethod", "fsync");
/// A method with which the objects of a write are flushed together by somebody who set nothing else. (On Windows each is flushed
/// by itself with `fsync`: Git for Windows asks for that unasked.)
const TOGETHER: (&str, &str) = if cfg!(windows) { ("core.fsyncMethod", "batch") } else { FSYNC };
const WRITEOUT: (&str, &str) = ("core.fsyncMethod", "writeout-only");

/// A table is flushed whole, with its end, before its name is in the list; then the list. The same for the table that takes the
/// place of several. (Git 2.56.1 flushes a table before its last 68 bytes are written, and only when `core.fsync` asks;
/// Git 2.98.0 writes them first.) The engine refuses its writes to a reftable, so libgit2 is called directly.
#[test]
fn a_reftable_is_flushed_with_its_end() {
    common::require_git_at_least(2, 48);
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let case = Case::new("flush_table", &[]);
    run(&case.folder, &["refs", "migrate", "--ref-format=reftable"]);
    let tables = case.folder.join(".git/reftable");
    let repo = git2::Repository::open(&case.folder).unwrap();
    let id = repo.head().unwrap().target().unwrap();
    let how = if cfg!(target_vendor = "apple") { "written out" } else { "flushed" };
    let (mut added, mut joined) = (0, 0);
    for n in 0..6 {
        sizes_for_tests();
        record_for_tests(true);
        let written = repo.reference(&format!("refs/heads/branch-{n}"), id, false, "new").map(drop);
        let notes = record_for_tests(false);
        written.unwrap();
        let sizes = sizes_for_tests();
        let list = std::fs::read_to_string(tables.join("tables.list")).unwrap();
        let newest = std::fs::metadata(tables.join(list.lines().last().unwrap())).unwrap().len();
        // (the last two flushes are those of the newest table and of the list)
        assert!(sizes.len() >= 2 && sizes.len().is_multiple_of(2), "{notes:?}, {sizes:?}");
        assert_eq!(sizes[sizes.len() - 2..], [newest, list.len() as u64], "{sizes:?}");
        assert_eq!(notes, ["table", how].repeat(sizes.len()));
        if sizes.len() == 2 { added += 1 } else { joined += 1 }
    }
    assert!(added > 0 && joined > 0, "one of the two ways was not taken: {added}, {joined}");
}

type Settings = &'static [(&'static str, &'static str)];

/// The settings, one after the other; whether the index is flushed; how a file is.
const SETTINGS: &[(Settings, bool, &str)] = &[
    (&[FSYNC], false, "flushed"),
    (&[FSYNC, ("core.fsync", "index")], true, "flushed"),
    (&[FSYNC, ("core.fsync", "added")], true, "flushed"),
    (&[FSYNC, ("core.fsync", "all")], true, "flushed"),
    // the last value counts
    (&[FSYNC, ("core.fsync", "all"), ("core.fsync", "committed")], false, "flushed"),
    (&[WRITEOUT, ("core.fsync", "all")], true, "written out"),
    // Git warns of what it does not know, and goes on with what it had
    (&[WRITEOUT, ("core.fsyncMethod", "nonsense"), ("core.fsync", "all")], true, "written out"),
    (&[FSYNC, ("core.fsync", "nonsense")], false, "flushed"),
];

#[test]
fn the_settings_of_git_say_what_is_flushed_and_how() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (settings, index, how) in SETTINGS {
        let case = Case::new("flush_rules", settings);
        let other = if *how == "flushed" { "written out" } else { "flushed" };
        for (write, objects, notes) in [("stage", 1, case.stage().unwrap()), ("commit", 2, case.commit().unwrap())] {
            let label = format!("{write} with {settings:?}: {notes:?}");
            assert_eq!(count(&notes, "object"), objects, "{label}");
            // (the objects are written out and flushed together, unless each was asked for)
            if *how == "written out" || settings.iter().any(|(_, value)| ["added", "all"].contains(value)) {
                assert!(count(&notes, how) >= objects && count(&notes, other) == 0, "{label}");
            }
            // (a commit writes the index only when it has something new to say)
            let placed = count(&notes, "the index is in its place");
            if write == "stage" {
                assert_eq!(placed, 1, "{label}");
                assert_eq!(count(&notes, "index") > 0, *index, "{label}");
            }
            if placed == 1 && *index {
                let at = |what: &str| notes.iter().rposition(|note| note == what).expect(what);
                assert!(at("index") < at("the index is in its place"), "{label}");
            }
        }
    }
    // a value that Git dies of stops the write before anything is changed
    let case = Case::new("flush_refused", &[("core.fsyncObjectFiles", "perhaps")]);
    let before = std::fs::read(case.folder.join(".git/index")).unwrap();
    let error = case.stage().expect_err("a value that Git refuses").to_string();
    assert!(error.to_lowercase().contains("core.fsyncobjectfiles"), "{error}");
    assert_eq!(std::fs::read(case.folder.join(".git/index")).unwrap(), before);
}

/// Which parts Git flushes with a value of `core.fsync`: a command for each part, and Git's own count of its flushes
/// (`GIT_TRACE2_EVENT`).
struct FlushesOfGit {
    folder: PathBuf,
    pack: Vec<u8>,
    asked: usize,
}

impl FlushesOfGit {
    fn new(case: &Case) -> FlushesOfGit {
        let mut command = common::command();
        let packed = command.current_dir(&case.folder).args(["pack-objects", "--all", "--stdout", "-q"]);
        let packed = packed.stdin(std::process::Stdio::null()).output().unwrap();
        assert!(packed.status.success() && !packed.stdout.is_empty(), "{packed:?}");
        FlushesOfGit { folder: case.folder.clone(), pack: packed.stdout, asked: 0 }
    }

    fn count(&self, settings: &[(&str, &str)], arguments: &[&str], input: &[u8]) -> u64 {
        use std::io::Write;
        let mut command = common::command();
        command.current_dir(&self.folder).args(arguments).env("GIT_TRACE2_EVENT", "1");
        command.env("GIT_CONFIG_COUNT", (settings.len() + 1).to_string());
        for (number, (key, value)) in [FSYNC].iter().chain(settings).enumerate() {
            command.env(format!("GIT_CONFIG_KEY_{number}"), key).env(format!("GIT_CONFIG_VALUE_{number}"), value);
        }
        let piped = std::process::Stdio::piped;
        let mut child = command.stdin(piped()).stdout(piped()).stderr(piped()).spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(input); // (some of the commands read nothing)
        let output = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{settings:?} {arguments:?}: {said}");
        let events = said.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok());
        events
            .filter(|event| event["event"] == "counter" && event["category"] == "fsync")
            .map(|event| event["count"].as_u64().unwrap())
            .sum()
    }

    fn parts(&mut self, settings: &[(&str, &str)]) -> Vec<&'static str> {
        self.asked += 1;
        let new = format!("n{}", self.asked);
        let pack = self.folder.join(format!(".git/{new}.pack"));
        let graph = self.folder.join(".git/objects/info/commit-graph");
        if graph.exists() {
            let mut permissions = graph.metadata().unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)] // Windows does not delete a read-only file
            permissions.set_readonly(false);
            std::fs::set_permissions(&graph, permissions).unwrap();
            std::fs::remove_file(&graph).unwrap();
        }
        // (a pack is one file, and two more tell what is in it)
        let packs = self.count(settings, &["index-pack", "--stdin", pack.to_str().unwrap()], &self.pack);
        assert!(packs <= 3, "{settings:?}: {packs}");
        let any = |arguments: &[&str]| self.count(settings, arguments, new.as_bytes()) > 0;
        [
            ("loose-object", any(&["hash-object", "-w", "--stdin"])),
            ("pack", packs % 2 == 1),
            ("pack-metadata", packs >= 2),
            ("commit-graph", any(&["commit-graph", "write", "--reachable"])),
            ("index", any(&["update-index", "--force-write-index"])),
            ("reference", any(&["update-ref", &format!("refs/heads/{new}"), "HEAD"])),
        ]
        .into_iter()
        .filter_map(|(part, is_flushed)| is_flushed.then_some(part))
        .collect()
    }
}

/// Every documented name alone and without the defaults, beginnings of names, and generated lists of them.
#[test]
fn generated_values_of_core_fsync_mean_what_they_mean_to_git() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    const NAMES: [&str; 11] = [
        "loose-object",
        "pack",
        "pack-metadata",
        "commit-graph",
        "index",
        "objects",
        "reference",
        "derived-metadata",
        "committed",
        "added",
        "all",
    ];
    const ODD: [&str; 16] = [
        "none",
        "none",
        "none",
        " none",
        "none ",
        "NONE",
        "index",
        "bogus",
        "",
        " ",
        "-",
        "- ",
        "--index",
        "+index",
        "index reference",
        "\u{b}index",
    ];
    let case = Case::new("flush_generated", &[]);
    let mut git = FlushesOfGit::new(&case);
    let mut values: Vec<String> = Vec::new();
    for name in NAMES {
        values.extend([format!("{name},none"), format!("-{name}"), format!("all,-{name}")]);
    }
    for value in [
        "none,",
        "none, ",
        "none,,",
        ",none",
        "index,none,",
        "index,none,none",
        "index,none,-",
        "-,none",
        "index,-",
        "index,-,reference,none",
        "-pack,-,none",
        "- ,index",
        "index,-none,none",
        "index,\nnone",
        "index\n,none",
        "index,none\n",
        "index,\rnone",
        "\tnone",
        "commit-,none",
        "commit,none",
        "committ,none",
        "no",
        "\u{e4},index",
        "index\u{a0},none",
        "index,-,-,none",
    ] {
        values.push(value.to_string());
    }
    let mut seed = 0xF5_1C_u64;
    let mut below = |limit: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % limit as u64) as usize
    };
    for _ in 0..120 {
        let words: Vec<String> = (0..1 + below(5))
            .map(|_| {
                let name = NAMES[below(NAMES.len())];
                match below(8) {
                    0 | 1 => ODD[below(ODD.len())].to_string(),
                    2 | 3 => format!("-{name}"),
                    4 => name[..1 + below(name.len())].to_string(),
                    5 => format!("{}{name}", [" ", "\t", "\n", "\r"][below(4)]),
                    _ => name.to_string(),
                }
            })
            .collect();
        values.push(words.join(",") + if below(3) == 0 { ",none" } else { "" });
    }
    let mut wrong = Vec::new();
    let mut met = std::collections::BTreeSet::new();
    for value in &values {
        let (theirs, ours) = (git.parts(&[("core.fsync", value)]), sgd_core::native_write::flushed_with(value, None));
        if ours != theirs {
            wrong.push(format!("{value:?}: Git {theirs:?}, ours {ours:?}"));
        }
        met.insert(theirs);
    }
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), values.len(), wrong.join("\n"));
    assert!(met.len() > 20, "the values say too little: {met:?}");
}

/// `core.fsyncObjectFiles` beside `core.fsync`, and each alone. What Git for Windows does with the older setting off is not known yet:
/// there the rows are printed past the test runner, for the log, and only those with it on or not set are held against Git.
#[test]
fn the_older_setting_is_added_to_core_fsync() {
    use std::io::Write;
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let case = Case::new("flush_older", &[]);
    let mut git = FlushesOfGit::new(&case);
    let mut wrong = Vec::new();
    for older in [None, Some("true"), Some("false")] {
        for value in
            [None, Some(""), Some("none"), Some("index"), Some("index,none"), Some("-loose-object"), Some("all")]
        {
            let mut settings: Vec<(&str, &str)> = value.iter().map(|value| ("core.fsync", *value)).collect();
            settings.extend(older.map(|older| ("core.fsyncObjectFiles", older)));
            let theirs = git.parts(&settings);
            let ours = sgd_core::native_write::flushed_with(value.unwrap_or(""), older.map(|older| older == "true"));
            let row = format!("{settings:?}: Git {theirs:?}, ours {ours:?}");
            if cfg!(windows) {
                let _ = writeln!(std::io::stderr(), "EVIDENCE|fsync|{row}");
            }
            if ours != theirs && !(cfg!(windows) && older == Some("false")) {
                wrong.push(row);
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `core.fsync` in every form that artifacts/nogit/design/abort-and-flush-behaviour.md lists: whether Git flushes each loose
/// object, and whether the index. (Seen on Linux. Git for Windows flushes each loose object with all of them.)
const WORDS: &[(&str, bool, bool)] = &[
    ("loose-object", true, false),
    ("objects", true, false),
    ("index", false, true),
    ("reference", false, false),
    ("pack", false, false),
    ("pack-metadata", false, false),
    ("commit-graph", false, false),
    ("derived-metadata", false, false),
    ("committed", true, false),
    ("added", true, true),
    ("all", true, true),
    ("none", false, false),
    ("", false, false),
    ("default", false, false),
    ("loose-object,index", true, true),
    ("-pack", false, false),
    ("-all", false, false),
    ("-all,index", false, true),
    ("index,-all", false, true),
    ("index,-index", false, true),
    ("-index,all", true, true),
    ("all,-index", true, true),
    ("objects,-loose-object", true, false),
    ("index,none", false, true),
    ("none,index", false, true),
    ("none,none", false, false),
    ("i", false, true),
    ("ref", false, false),
    ("loose", true, false),
    ("al", true, true),
    ("p", false, false),
    ("c", true, false),
    ("commit", true, false),
    ("pack-", false, false),
    ("LOOSE-OBJECT", false, false),
    ("bogus", false, false),
    ("+index", false, false),
    ("-none", false, false),
    ("bogus,index", false, true),
    ("index,bogus", false, true),
    ("index,", false, true),
    (",index", false, true),
    (" loose-object , index ", false, false),
    ("index\tpack", false, false),
    ("loose-object index", false, false),
    ("loose-object;index", false, false),
    ("-", false, false),
    ("-,index", false, false),
    ("index,none,", false, true),
    ("all,none", true, true),
    ("-,none", false, false),
    ("index,-", false, true),
];

#[test]
fn every_form_of_core_fsync_means_what_it_means_to_git() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut wrong = Vec::new();
    let mut check = |settings: &[(&str, &str)], loose: bool, index: bool| {
        let case = Case::new("flush_words", &[&[FSYNC], settings].concat());
        let notes = case.stage().unwrap_or_else(|error| panic!("{settings:?}: {error:#}"));
        assert_eq!(count(&notes, "object"), 1, "{settings:?}: {notes:?}");
        // (an object that is not flushed itself waits for the flush of the batch)
        let ours = (count(&notes, "written out") == 0, count(&notes, "index") > 0);
        let theirs = (loose || cfg!(windows), index);
        if ours != theirs {
            wrong.push(format!("{settings:?}: object and index {ours:?}, Git {theirs:?}: {notes:?}"));
        }
    };
    for (value, loose, index) in WORDS {
        check(&[("core.fsync", value)], *loose, *index);
    }
    // of several lines the last counts, from the default again
    check(&[("core.fsync", "all"), ("core.fsync", "index")], false, true);
    check(&[("core.fsync", "index"), ("core.fsync", "none")], false, false);
    check(&[("core.fsync", "index"), ("core.fsync", "bogus")], false, false);
    // the older setting is added to it, in either order
    for value in ["true", "yes", "1"] {
        check(&[("core.fsyncObjectFiles", value)], true, false);
    }
    for value in ["false", "0", ""] {
        check(&[("core.fsyncObjectFiles", value)], false, false);
    }
    check(&[("core.fsync", "index"), ("core.fsyncObjectFiles", "true")], true, true);
    check(&[("core.fsyncObjectFiles", "true"), ("core.fsync", "index")], true, true);
    check(&[("core.fsync", "none"), ("core.fsyncObjectFiles", "true")], true, false);
    check(&[("core.fsync", "loose-object"), ("core.fsyncObjectFiles", "false")], true, false);
    // (off, it leaves what `core.fsync` says)
    if !cfg!(windows) {
        check(&[("core.fsync", "index,none"), ("core.fsyncObjectFiles", "false")], false, true);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Without a setting: more than Git flushes where something would be left that Git cannot read or that lost a person's
/// work, and no reflog, `ORIG_HEAD`, `AUTO_MERGE` or fetched reference. A `MERGE_*` file is flushed once.
#[test]
fn each_write_flushes_what_it_must_and_nothing_twice() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let kinds = |notes: &[String]| -> String {
        let mut kinds: Vec<(&str, usize)> = Vec::new();
        for note in notes
            .iter()
            .filter(|note| !["flushed", "written out", "the index is in its place"].contains(&note.as_str()))
        {
            match kinds.iter_mut().find(|(kind, _)| kind == note) {
                Some((_, count)) => *count += 1,
                None => kinds.push((note, 1)),
            }
        }
        kinds.iter().map(|(kind, count)| format!("{kind} {count}")).collect::<Vec<_>>().join(", ")
    };
    // `side` changes the same line as `main` does, `other` another file
    let prepared = |settings: &[(&str, &str)]| {
        let case = Case::new("flush_kinds", &[&[TOGETHER], settings].concat());
        for (branch, file, text) in
            [("side", "a.txt", "side\n"), ("other", "b.txt", "b\n"), ("main", "a.txt", "main\n")]
        {
            if branch != "main" {
                run(&case.folder, &["checkout", "-qb", branch, "main"]);
            } else {
                run(&case.folder, &["checkout", "-q", branch]);
            }
            std::fs::write(case.folder.join(file), text).unwrap();
            run(&case.folder, &["add", "-A"]);
            run(&case.folder, &["commit", "-qm", branch]);
        }
        case
    };
    let cancel = Cancel::new();
    // the write, what it flushes, and what it does with `core.fsync=reference` (the fetch is from the repository itself, so
    // no pack comes; `native_pack_flush` has those)
    let expected: &[(&str, &str, &str)] = &[
        ("create a branch", "reference 1, Head 1", "reference 1, Head 1"),
        ("switch", "Head 1", "Head 1"),
        ("undo", "reference 1", "reference 2"),
        ("stash", "object 4, the batch 1, StashLog 2", "object 4, the batch 1, StashLog 2, PseudoReference 1"),
        (
            "a clean merge",
            "object 2, the batch 2, MergeNote 1, reference 1",
            "PseudoReference 2, object 2, the batch 2, MergeNote 1, reference 1",
        ),
        (
            "a merge with a conflict",
            "object 2, the batch 1, MergeNote 1, MergeState 3",
            "PseudoReference 4, object 2, the batch 1, MergeNote 1, MergeState 3",
        ),
        (
            "a pick with a conflict",
            "object 2, the batch 1, PickHead 1",
            "object 2, the batch 1, PseudoReference 2, PickHead 1",
        ),
        ("fetch", "", "reference 4"),
    ];
    let mut wrong = Vec::new();
    for (write, plain, asked) in expected {
        for (settings, expected) in [(&[][..], plain), (&[("core.fsync", "reference")][..], asked)] {
            let case = prepared(settings);
            let git = &case.git;
            let head = run(&case.folder, &["rev-parse", "HEAD"]).trim().to_string();
            let side = run(&case.folder, &["rev-parse", "side"]).trim().to_string();
            if *write == "stash" {
                std::fs::write(case.folder.join("a.txt"), "changed\n").unwrap();
            }
            if *write == "fetch" {
                let address = case.folder.to_string_lossy().into_owned();
                run(&case.folder, &["remote", "add", "origin", &address]);
            }
            let notes = case.flushes(|at| match *write {
                "create a branch" => git.create_branch(at, "new"),
                "switch" => git.switch(at, "other", None, &cancel),
                "undo" => git.undo_commit(at, "main", &head).map(|_| ()),
                "stash" => git.stash(at, None, false, &cancel).map(|_| ()),
                "a clean merge" => git.merge_branch(at, "main", &head, "other", None, &cancel),
                "a merge with a conflict" => {
                    git.merge_branch(at, "main", &head, "side", None, &cancel).expect_err("a conflict");
                    Ok(())
                }
                "a pick with a conflict" => {
                    let _ =
                        git.cherry_pick(at, std::slice::from_ref(&side), &CherryPickOptions::default(), None, &cancel);
                    assert!(case.folder.join(".git/CHERRY_PICK_HEAD").exists(), "a conflict");
                    Ok(())
                }
                "fetch" => git.fetch(at, &cancel, None),
                other => panic!("{other}"),
            });
            let found = kinds(&notes.unwrap());
            if found != **expected {
                wrong.push(format!("{write} with {settings:?}: {found}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// One rule for one file and for many: every object is written out, one flush follows for all of them, and only then the
/// index that names them is put in its place.
#[test]
fn staged_objects_are_on_the_disk_before_the_index_names_them() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let batch = ("core.fsyncMethod", "batch");
    for (method, files) in [(FSYNC, 1), (FSYNC, 3), (FSYNC, 40), (batch, 1), (batch, 40)] {
        let case = Case::new("flush_batch", &[method]);
        for number in 0..files {
            std::fs::write(case.folder.join(format!("new{number}")), format!("{number}\n")).unwrap();
        }
        let changes = case.git.status(&case.at()).unwrap().changes;
        let notes = case.flushes(|at| case.git.stage(at, &changes)).unwrap();
        let label = format!("{files} files, {method:?}: {notes:?}");
        let last = |what: &str| notes.iter().rposition(|note| note == what).expect(what);
        assert_eq!(count(&notes, "object"), files, "{label}");
        if cfg!(windows) && method == FSYNC {
            // (each by itself)
            assert_eq!((count(&notes, "written out"), count(&notes, "flushed")), (0, files), "{label}");
            assert_eq!(count(&notes, "the batch"), 0, "{label}");
        } else {
            assert_eq!((count(&notes, "written out"), count(&notes, "flushed")), (files, 1), "{label}");
            assert_eq!(count(&notes, "the batch"), 1, "{label}");
            assert!(last("written out") < last("the batch"), "{label}");
        }
        assert!(last("flushed") < last("the index is in its place"), "{label}");
        // nothing new to store: nothing to flush
        run(&case.folder, &["reset", "-q"]);
        let notes = case.flushes(|at| case.git.stage(at, &changes)).unwrap();
        assert_eq!(count(&notes, "flushed") + count(&notes, "written out"), 0, "{files} files again: {notes:?}");
        let left = std::fs::read_dir(case.folder.join(".git/objects")).unwrap().flatten();
        assert!(!left.map(|entry| entry.file_name()).any(|name| name.to_string_lossy().starts_with("tmp_")));
    }
}

/// The working file of Git LFS may be the only copy of its content: it is on the disk in the store before the first file
/// goes, also when Git's settings ask for no flush, or only for one into the drive's memory.
#[test]
fn a_large_file_is_on_the_disk_in_the_store_before_the_working_file_goes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for method in ["fsync", "writeout-only", "batch"] {
        is_flushed_before_it_goes(method);
    }
}

fn is_flushed_before_it_goes(method: &str) {
    let case = Case::new("flush_large_file", &[("core.fsyncMethod", method), ("core.fsync", "none")]);
    run(&case.folder, &["branch", "without"]);
    // (the digest of "hello\n")
    let oid = "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";
    std::fs::write(case.folder.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
    let pointer = format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 6\n");
    std::fs::write(case.folder.join("a.bin"), pointer).unwrap();
    run(&case.folder, &["add", "-A"]);
    run(&case.folder, &["commit", "-qm", "large"]);
    std::fs::write(case.folder.join("a.bin"), "hello\n").unwrap();
    let object = case.folder.join(".git/lfs/objects").join(&oid[..2]).join(&oid[2..4]).join(oid);
    let at = case.at();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (note, stored, file) = (seen.clone(), object.clone(), case.folder.join("a.bin"));
    record_for_tests(true);
    sgd_core::native_write::set_failpoint(Some(Box::new(move |name| {
        if name.starts_with("worktree:") && note.borrow().is_none() {
            *note.borrow_mut() = Some((record_for_tests(false), stored.exists(), file.exists()));
        }
        None
    })));
    let switched = case.git.switch(&at, "without", None, &Cancel::new());
    sgd_core::native_write::set_failpoint(None);
    record_for_tests(false);
    switched.unwrap();
    let (notes, stored, there) = seen.borrow_mut().take().expect("the writer was reached");
    assert!(notes.windows(2).any(|pair| pair == ["LargeFile", "flushed"]), "{method}: {notes:?}");
    assert!(stored && there);
    assert_eq!(std::fs::read(&object).unwrap(), b"hello\n");
    assert!(!case.folder.join("a.bin").exists());
}

impl Case {
    /// A changed file, a staged one and an untracked one.
    fn edited(&self) {
        std::fs::write(self.folder.join("staged.txt"), "staged\n").unwrap();
        run(&self.folder, &["add", "staged.txt"]);
        std::fs::write(self.folder.join("a.txt"), "changed\n").unwrap();
        std::fs::write(self.folder.join("new.txt"), "new\n").unwrap();
    }

    fn stash(&self) -> anyhow::Result<Vec<String>> {
        self.flushes(|at| self.git.stash(at, None, true, &Cancel::new()).map(|_| ()))
    }

    /// The references, the index, the state of the files and what a flush left in the folder of the objects.
    fn state(&self) -> (String, Vec<u8>, String, Vec<String>) {
        let left = std::fs::read_dir(self.folder.join(".git/objects")).unwrap().flatten();
        let left = left.map(|entry| entry.file_name().to_string_lossy().into_owned());
        (
            run(&self.folder, &["for-each-ref"]),
            std::fs::read(self.folder.join(".git/index")).unwrap(),
            run(&self.folder, &["--no-optional-locks", "status", "--porcelain"]),
            left.filter(|name| name.starts_with("tmp_")).collect(),
        )
    }
}

/// The step `flush:batch` fails the `which`th time it is met.
fn fail_the_batch(which: usize) {
    let mut met = 0;
    set_failpoint(Some(Box::new(move |step: &str| {
        met += usize::from(step == "flush:batch");
        (step == "flush:batch" && met == which).then_some(false)
    })));
}

/// One flush for all objects of a stash; for a commit one for the trees, before the index names them, and one for the
/// commit, before the branch does.
#[test]
fn the_objects_of_a_commit_and_of_a_stash_are_on_the_disk_before_anything_names_them() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let case = Case::new("flush_commit_batch", &[TOGETHER]);
    case.stage().unwrap();
    let notes = case.commit().unwrap();
    let first = |what: &str| notes.iter().position(|note| note == what).expect(what);
    let last = |what: &str| notes.iter().rposition(|note| note == what).expect(what);
    assert_eq!((count(&notes, "object"), count(&notes, "written out")), (2, 2), "{notes:?}");
    assert_eq!((count(&notes, "the batch"), count(&notes, "reference")), (2, 1), "{notes:?}");
    assert_eq!(count(&notes, "flushed"), 3, "{notes:?}");
    assert!(first("the batch") < first("the index is in its place"), "{notes:?}");
    assert!(first("the index is in its place") < last("object"), "{notes:?}");
    assert!(last("written out") < last("the batch") && last("the batch") < first("reference"), "{notes:?}");

    let case = Case::new("flush_stash_batch", &[TOGETHER]);
    case.edited();
    let notes = case.stash().unwrap();
    let last = |what: &str| notes.iter().rposition(|note| note == what).expect(what);
    assert_eq!(count(&notes, "object"), count(&notes, "written out"), "{notes:?}");
    assert!(count(&notes, "object") >= 7, "{notes:?}");
    assert_eq!((count(&notes, "the batch"), count(&notes, "StashLog")), (1, 2), "{notes:?}");
    assert_eq!(count(&notes, "flushed"), 3, "{notes:?}");
    let named = notes.iter().position(|note| note == "StashLog").unwrap();
    assert!(last("written out") < last("the batch") && last("the batch") < named, "{notes:?}");

    // each object is flushed for who asks for that
    let case = Case::new("flush_stash_each", &[FSYNC, ("core.fsync", "loose-object")]);
    case.edited();
    let notes = case.stash().unwrap();
    assert_eq!((count(&notes, "the batch"), count(&notes, "written out")), (0, 0), "{notes:?}");
    assert!(count(&notes, "flushed") > count(&notes, "object"), "{notes:?}");
}

/// The disk refuses the flush: nothing names an object, and nothing else changed. The objects are there, so the next try
/// stores none of them again, and flushes them all the same.
#[test]
fn a_flush_that_fails_stops_the_write_and_the_next_one_makes_up_for_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // (the trees of a commit, the commit, the stash)
    for (what, which) in [("commit", 1), ("commit", 2), ("stash", 1)] {
        let mut case = Case::new("flush_fails", &[TOGETHER]);
        // (dated, so that the second try makes the same commit in another second too)
        let date = |name: &str| (name.to_string(), "1700000000 +0000".to_string());
        case.git = common::native([date("GIT_AUTHOR_DATE"), date("GIT_COMMITTER_DATE")]);
        if what == "stash" {
            case.edited();
        } else {
            case.stage().unwrap();
        }
        let write = || if what == "stash" { case.stash() } else { case.commit() };
        let before = case.state();
        fail_the_batch(which);
        let error = write().expect_err("the flush failed").to_string();
        set_failpoint(None);
        let label = format!("{what}, flush {which}: {error}");
        assert!(error.contains("cannot flush the objects"), "{label}");
        let after = case.state();
        assert_eq!((&after.0, &after.2, &after.3), (&before.0, &before.2, &before.3), "{label}");
        // (the index of a commit has its trees by the time the commit is made, as Git's has)
        if which == 1 {
            assert_eq!(after.1, before.1, "{label}");
        }
        assert!(!case.folder.join(".git/index.lock").exists(), "{label}");
        let notes = write().unwrap();
        // (the commit of the failed try is another one when the clock has gone on)
        let batches = if what == "commit" { 1 + count(&notes, "written out") } else { 1 };
        assert_eq!(count(&notes, "the batch"), batches, "{label}: {notes:?}");
        run(&case.folder, &["fsck", "--strict"]);
    }
}

/// The same for what a merge, a cherry-pick and a stash that comes back work out: one flush, before the note of the merge, the
/// index or a state file names an object. When it fails nothing is changed, and the next try, which finds the objects there,
/// flushes them. (The commit of a clean merge or pick has the second flush.)
#[test]
fn the_objects_of_a_merge_are_on_the_disk_before_anything_names_them() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let long = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n{last}\n");
    for what in ["merge", "pick", "stash apply"] {
        for conflict in [false, true] {
            let case = Case::new("flush_merge", &[TOGETHER]);
            let write = |text: String| std::fs::write(case.folder.join("a.txt"), text).unwrap();
            write(long("1", "7"));
            run(&case.folder, &["commit", "-qam", "long"]);
            if what == "stash apply" {
                write(long("theirs", "7"));
                run(&case.folder, &["stash", "-q"]);
            } else {
                run(&case.folder, &["checkout", "-qb", "side"]);
                write(long("theirs", "7"));
                run(&case.folder, &["commit", "-qam", "side"]);
                run(&case.folder, &["checkout", "-q", "main"]);
            }
            write(if conflict { long("ours", "7") } else { long("1", "ours") });
            run(&case.folder, &["commit", "-qam", "main"]);
            let id = |name: &str| run(&case.folder, &["rev-parse", name]).trim().to_string();
            let (git, head, cancel) = (&case.git, id("HEAD"), Cancel::new());
            let said = std::cell::RefCell::new(String::new());
            let run_it = || {
                case.flushes(|at| {
                    *said.borrow_mut() = match what {
                        "merge" => format!("{:?}", git.merge_branch(at, "main", &head, "side", None, &cancel)),
                        "pick" => {
                            let options = CherryPickOptions::default();
                            format!("{:?}", git.cherry_pick(at, &[id("side")], &options, None, &cancel))
                        }
                        _ => {
                            let stash = git.stashes(at)?.remove(0);
                            format!("{:?}", git.apply_stash(at, &stash, false, &cancel))
                        }
                    };
                    Ok(())
                })
                .unwrap()
            };
            let before = case.state();
            let names = || {
                let files = std::fs::read_dir(case.folder.join(".git")).unwrap().flatten();
                let mut names: Vec<_> = files.map(|file| file.file_name().into_string().unwrap()).collect();
                // (Git's merge leaves it whatever becomes of the merge)
                names.retain(|name| name != "ORIG_HEAD");
                names.sort();
                names
            };
            let files = names();
            fail_the_batch(1);
            run_it();
            set_failpoint(None);
            assert!(said.borrow().contains("cannot flush the objects"), "{what} {conflict}: {said:?}");
            assert_eq!(case.state(), before, "{what} {conflict}");
            assert_eq!(names(), files, "{what} {conflict}");
            let notes = run_it();
            let label = format!("{what}, conflict {conflict}: {notes:?}");
            let commits = usize::from(!conflict && what != "stash apply");
            // (one that is there is asked for too, and not written)
            assert_eq!((count(&notes, "written out"), count(&notes, "the batch")), (commits, 1 + commits), "{label}");
            let naming = ["MergeNote", "the index is in its place", "MergeState", "PickHead", "reference"];
            let named = notes.iter().position(|note| naming.contains(&note.as_str())).expect("something names them");
            assert!(notes.iter().position(|note| note == "the batch").unwrap() < named, "{label}");
            run(&case.folder, &["fsck", "--strict"]);
            let text = std::fs::read_to_string(case.folder.join("a.txt")).unwrap();
            assert!(
                text.contains("theirs") && text.contains("ours") && text.contains("<<<") == conflict,
                "{label} {text}"
            );
        }
    }
}

/// What the files in conflict hold when a merge or a pick is aborted: it is on the disk before the first of them is replaced, with
/// one flush for all. Nothing names it, and it is all that is left of a resolution that was begun. When the flush fails nothing
/// is changed, and the next try, which finds the objects there, flushes them.
#[test]
fn what_an_abort_replaces_is_on_the_disk_first() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    const FILES: [&str; 3] = ["one.txt", "two.txt", "three.txt"];
    for (what, fails) in [("merge", false), ("merge", true), ("cherry-pick", false), ("cherry-pick", true)] {
        let case = Case::new("flush_abort", &[TOGETHER]);
        let write = |text: &str| {
            FILES.iter().for_each(|file| std::fs::write(case.folder.join(file), format!("{file} {text}\n")).unwrap());
        };
        let commit = |text: &str| {
            write(text);
            run(&case.folder, &["add", "-A"]);
            run(&case.folder, &["commit", "-qm", text]);
        };
        commit("base");
        run(&case.folder, &["checkout", "-qb", "side"]);
        commit("side");
        run(&case.folder, &["checkout", "-q", "main"]);
        commit("main");
        let stopped = common::command().current_dir(&case.folder).args([what, "side"]).output().unwrap();
        assert!(!stopped.status.success(), "{what}: Git finds conflicts");
        write("half done");

        // (what was flushed when the first file is about to be replaced)
        let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
        let abort = |fails: bool| {
            let note = seen.clone();
            record_for_tests(true);
            set_failpoint(Some(Box::new(move |step: &str| {
                if step.starts_with("worktree:") && note.borrow().is_none() {
                    *note.borrow_mut() = Some(record_for_tests(false));
                }
                (fails && step == "flush:batch").then_some(false)
            })));
            let (at, cancel) = (case.at(), Cancel::new());
            let done = match what {
                "merge" => {
                    let lost = case.git.count_lost_with_merge(&at).unwrap();
                    case.git.abort_merge(&at, &lost, None, &cancel)
                }
                _ => case.git.abort_cherry_pick_noticing(&at, None, &cancel),
            };
            set_failpoint(None);
            record_for_tests(false);
            done
        };
        if fails {
            let before = case.state();
            let error = abort(true).expect_err("the flush failed").to_string();
            assert!(error.contains("cannot flush the objects"), "{what}: {error}");
            assert_eq!(case.state(), before, "{what}");
            let text = std::fs::read_to_string(case.folder.join(FILES[0])).unwrap();
            assert_eq!(text, "one.txt half done\n", "{what}");
            assert!(seen.borrow().is_none(), "{what}: a file was replaced");
        }
        abort(false).unwrap();
        let notes = seen.borrow_mut().take().expect("the files were replaced");
        // (three files, and nothing else: the abort writes no tree)
        let (objects, last) = (if fails { 0 } else { 3 }, notes.iter().rposition(|note| note == "the batch"));
        let counts = ["written out", "the batch", "flushed"].map(|what| count(&notes, what));
        assert_eq!(counts, [objects, 1, 1], "{what}, failed before {fails}: {notes:?}");
        assert!(notes.iter().rposition(|note| note == "written out") < last, "{what}: {notes:?}");
        for file in FILES {
            assert_eq!(std::fs::read_to_string(case.folder.join(file)).unwrap(), format!("{file} main\n"), "{what}");
            let kept = case.folder.join("kept");
            std::fs::write(&kept, format!("{file} half done\n")).unwrap();
            let id = run(&case.folder, &["hash-object", "kept"]);
            std::fs::remove_file(kept).unwrap();
            assert_eq!(run(&case.folder, &["cat-file", "blob", id.trim()]), format!("{file} half done\n"), "{what}");
        }
        run(&case.folder, &["fsck", "--strict"]);
    }
}

/// The same where the files are so many that several threads store what they hold: one flush for all of it.
#[test]
fn what_an_abort_replaces_in_many_files_is_flushed_together() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    const FILES: usize = 600;
    let case = Case::new("flush_abort_many", &[TOGETHER]);
    let write = |text: &str| {
        for file in 0..FILES {
            std::fs::write(case.folder.join(format!("f{file}")), format!("{file} {text}\n")).unwrap();
        }
    };
    let commit = |text: &str| {
        write(text);
        run(&case.folder, &["add", "-A"]);
        run(&case.folder, &["commit", "-qm", text]);
    };
    commit("base");
    run(&case.folder, &["checkout", "-qb", "side"]);
    commit("side");
    run(&case.folder, &["checkout", "-q", "main"]);
    commit("main");
    let stopped = common::command().current_dir(&case.folder).args(["merge", "side"]).output().unwrap();
    assert!(!stopped.status.success(), "Git finds conflicts");
    write("half done");
    let (at, cancel) = (case.at(), Cancel::new());
    let lost = case.git.count_lost_with_merge(&at).unwrap();
    record_for_tests(true);
    let done = case.git.abort_merge(&at, &lost, None, &cancel);
    let notes = record_for_tests(false);
    done.unwrap();
    // (the index, the references and `ORIG_HEAD` have flushes of their own, in the rules' order)
    let before = notes.iter().position(|note| note == "the batch").expect("a flush for the objects");
    let counts = ["written out", "object", "flushed"].map(|what| count(&notes[..before], what));
    assert_eq!(counts, [FILES, FILES, 0], "{:?}", &notes[before..]);
    assert_eq!(count(&notes, "written out"), FILES, "{:?}", &notes[before..]);
}

/// While one write flushes its objects, another in the same process finds one of them there and stores nothing itself: it
/// flushes too before it names the object. (In the app the second one waits: both worktrees have one write lock. Here each
/// has an engine of its own.) So does one that comes after the first flush has failed.
#[test]
fn a_write_that_finds_an_object_of_an_unfinished_batch_flushes_it_too() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for fails in [false, true] {
        let case = Case::new("flush_two", &[TOGETHER]);
        let other = case._sandbox.path(&["other"]);
        run(&case.folder, &["worktree", "add", "-q", "-b", "other", other.to_str().unwrap()]);
        let engine = common::native([]);
        let at = engine.open(&other).unwrap();
        assert_eq!(at.common_directory, case.at().common_directory);
        std::fs::write(case.folder.join("a.txt"), "two\n").unwrap();
        std::fs::write(other.join("a.txt"), "two\n").unwrap();
        let first = case.git.status(&case.at()).unwrap().changes;
        let second = engine.status(&at).unwrap().changes;
        let (engine, at) = (std::sync::Arc::new(engine), at);
        let stage_second = move || {
            let (engine, at, second) = (engine.clone(), at.clone(), second.clone());
            // (a thread of its own, which has no failing step)
            std::thread::spawn(move || {
                record_for_tests(true);
                engine.stage(&at, &second).unwrap();
                record_for_tests(false)
            })
            .join()
            .unwrap()
        };
        let during = std::sync::Arc::new(Mutex::new(Vec::new()));
        let (seen, run_second) = (during.clone(), stage_second.clone());
        set_failpoint(Some(Box::new(move |step: &str| {
            if step != "flush:batch" {
                return None;
            }
            *seen.lock().unwrap() = run_second();
            fails.then_some(false)
        })));
        let done = case.git.stage(&case.at(), &first);
        set_failpoint(None);
        assert_eq!(done.is_err(), fails, "{done:?}");
        let during = during.lock().unwrap().clone();
        assert_eq!((count(&during, "object"), count(&during, "the batch")), (0, 1), "{during:?}");
        let at = |what: &str| during.iter().position(|note| note == what).expect(what);
        assert!(at("the batch") < at("the index is in its place"), "{during:?}");
        // the debt of the one that failed is still there: that other flush had begun before it failed
        run(&other, &["reset", "-q"]);
        let after = stage_second();
        assert_eq!((count(&after, "object"), count(&after, "the batch")), (0, usize::from(fails)), "{after:?}");
    }
}

/// What a killed process left of its flush goes with the next one.
#[test]
fn what_a_killed_process_left_of_its_flush_goes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for old in [true, false] {
        let case = Case::new("flush_left", &[TOGETHER]);
        let left = case.folder.join(".git/objects/tmp_obj_flush");
        let file = std::fs::File::create(&left).unwrap();
        if old {
            file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
        }
        drop(file);
        case.stage().unwrap();
        case.commit().unwrap();
        // (a new one may be in use)
        let expected: &[&str] = if old { &[] } else { &["tmp_obj_flush"] };
        assert_eq!(case.state().3, expected);
    }
}

/// A Cancel while the person's signing program is waited for leaves no batch open on the thread, and nothing behind.
#[cfg(unix)]
#[test]
fn a_cancel_while_a_signature_is_waited_for_leaves_no_batch_open() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let case = Case::new("flush_cancel", &[FSYNC]);
    let (program, waits) = (case.folder.join(".git/sign"), case.folder.join(".git/waits"));
    common::write_hook(&program, format!("#!/bin/sh\n: > '{}'\nexec sleep 60\n", waits.display())).unwrap();
    run(&case.folder, &["config", "gpg.program", program.to_str().unwrap()]);
    run(&case.folder, &["config", "commit.gpgSign", "true"]);
    case.stage().unwrap();
    let before = case.state();
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !waits.exists() && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            cancel.cancel();
        });
        let done = case.git.commit(&case.at(), "two", None, None, &cancel);
        assert!(sgd_core::is_cancelled(&done.expect_err("cancelled")));
    });
    assert!(waits.exists(), "the program was started");
    let after = case.state();
    assert_eq!((after.0, after.2, after.3), (before.0, before.2, before.3));
    run(&case.folder, &["config", "commit.gpgSign", "false"]);
    let notes = case.commit().unwrap();
    assert_eq!((count(&notes, "object"), count(&notes, "the batch")), (1, 1), "{notes:?}");
}
