//! The yes/no settings of a merge in every spelling that Git reads (git-config(1), "boolean", and the numbers that count as
//! one), beside Git: in a merge, a fast-forward, a cherry-pick and an applied stash. A setting that asks for more than the
//! engine does stops it by name, however it is written; it is never passed over.

mod common;

use common::{Sandbox, command, run};
use sgd_core::{Cancel, CherryPickOptions, Git};
use std::path::{Path, PathBuf};

const ON: &[&[u8]] =
    &[b"", b" = true", b" = YES", b" = on", b" = 1", b" = 2", b" = -1", b" = 0x1", b" = 1k", b" = 010"];
const OFF: &[&[u8]] = &[b" =", b" = false", b" = No", b" = off", b" = 0", b" = 0x0"];
/// (Git stops at each)
const UNKNOWN: &[&[u8]] = &[b" = perhaps", b" = 08", b" = \" true \"", b" = caf\xe9"];

const MERGE: &str = "merge";
const PICK: &str = "pick";
const STASH: &str = "stash";

enum Expected {
    /// Both end alike: the commit, the index, the files, `rr-cache`.
    Same,
    /// Both end alike but for `rr-cache`, which only Git writes. The engine says so, once.
    Said(&'static str),
    /// Git goes on, the engine says why it doesn't, and has changed nothing.
    Named(&'static str),
    /// Git stops, and so does the engine, before it has changed anything.
    Stops(&'static str),
}
use Expected::{Named, Said, Same, Stops};

fn copy_into(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_into(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

fn asked(repo: &Path, args: &[&str]) -> (bool, String) {
    let output = command().current_dir(repo).args(args).output().unwrap();
    (output.status.success(), String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned())
}

fn by_git(way: &str) -> &'static [&'static str] {
    match way {
        MERGE => &["merge", "--ff", "--no-edit", "side"],
        PICK => &["cherry-pick", "side"],
        _ => &["stash", "apply"],
    }
}

fn said(outcome: &anyhow::Result<Vec<String>>) -> String {
    match outcome {
        Ok(notices) => notices.join("\n"),
        Err(error) => format!("{error:#}"),
    }
}

/// `<main>` with a commit, `side` with another beside it, and the changes of `side` as a stash, too.
struct Scene {
    sandbox: Sandbox,
    start: PathBuf,
    main: String,
    copies: std::cell::Cell<usize>,
}

type Edit<'a> = &'a dyn Fn(&Sandbox, &Path);

impl Scene {
    fn new(name: &str, base: Edit<'_>, side: Edit<'_>, main: Option<Edit<'_>>) -> Scene {
        let sandbox = Sandbox::new(&format!("merge_settings_{name}"));
        let start = sandbox.init("start");
        base(&sandbox, &start);
        sandbox.commit(&start, "base");
        let on_main = run(&start, &["symbolic-ref", "--short", "HEAD"]).trim().to_string();
        side(&sandbox, &start);
        run(&start, &["stash", "push", "--quiet", "--include-untracked"]);
        run(&start, &["switch", "--quiet", "-c", "side"]);
        side(&sandbox, &start);
        sandbox.commit(&start, "on side");
        run(&start, &["config", "branch.side.description", "what it is about"]);
        run(&start, &["switch", "--quiet", &on_main]);
        if let Some(main) = main {
            main(&sandbox, &start);
            sandbox.commit(&start, "on main");
        }
        Scene { sandbox, start, main: on_main, copies: 0.into() }
    }

    /// The start with `settings` in its configuration, twice: for Git and for the engine.
    fn pair(&self, settings: &[u8]) -> [PathBuf; 2] {
        let at = self.copies.replace(self.copies.get() + 1);
        ["git", "ours"].map(|who| {
            let repo = self.sandbox.path(&[&format!("{at}-{who}")]);
            copy_into(&self.start, &repo);
            let config = repo.join(".git/config");
            std::fs::write(&config, [&std::fs::read(&config).unwrap()[..], settings].concat()).unwrap();
            repo
        })
    }

    fn check(&self, git: &Git, way: &str, settings: &[u8], expected: &Expected) {
        let [gits, engine] = self.pair(settings);
        let what = format!("{way} with {}", String::from_utf8_lossy(settings));
        let before = self.looks(&engine);
        let (worked, gits_words) = asked(&gits, by_git(way));
        let ours = self.by_the_engine(git, way, &engine);
        let words = said(&ours);
        match expected {
            Same => {
                assert_eq!(self.looks(&engine), self.looks(&gits), "{what}: {words} / {gits_words}");
                assert!(!gits_words.contains("fatal: ") && !words.contains("rerere"), "{what}: {words} / {gits_words}");
                // (only a merge says a conflict as an error)
                assert!(way != MERGE || ours.is_ok() == worked, "{what}: {words} / {gits_words}");
            }
            Said(note) => {
                let without_records = |repo| {
                    self.looks(repo).into_iter().filter(|look| !look.starts_with("rr-cache")).collect::<Vec<_>>()
                };
                assert_eq!(without_records(&engine), without_records(&gits), "{what}: {words} / {gits_words}");
                assert_eq!(words.matches(note).count(), 1, "{what}: {words}");
                assert!(gits.join(".git/rr-cache").exists() && !engine.join(".git/rr-cache").exists(), "{what}");
            }
            Named(why) | Stops(why) => {
                assert!(words.contains(why), "{what}: {words} / {gits_words}");
                assert_eq!(self.looks(&engine), before, "{what}: nothing is changed");
                // Git is a way out only where it goes on
                let sent_to_git = words.contains("with Git in a terminal");
                assert_eq!(sent_to_git, matches!(expected, Named(_)) || words.contains(" is on"), "{what}: {words}");
                let stops = gits_words.contains("fatal: ");
                assert_eq!(stops, matches!(expected, Stops(_)), "{what}: {gits_words}");
            }
        }
    }

    /// The notices, or the error, which has them too.
    fn by_the_engine(&self, git: &Git, way: &str, repo: &Path) -> anyhow::Result<Vec<String>> {
        let here = git.open(repo).unwrap();
        let cancel = Cancel::new();
        let head = run(&self.start, &["rev-parse", "HEAD"]);
        match way {
            MERGE => git.merge_branch_noticing(&here, &self.main, head.trim(), "side", None, &cancel),
            PICK => {
                let commit = run(&self.start, &["rev-parse", "side"]).trim().to_string();
                let options = CherryPickOptions { record_origin: false, ..Default::default() };
                git.cherry_pick(&here, &[commit], &options, None, &cancel).map(|result| result.notices)
            }
            _ => {
                let stash = git.stashes(&here)?.remove(0);
                git.apply_stash(&here, &stash, false, &cancel).map(|result| result.notices)
            }
        }
    }

    /// (asked with the settings of the start, which Git can read)
    fn looks(&self, repo: &Path) -> Vec<String> {
        let config = repo.join(".git/config");
        let own = std::fs::read(&config).unwrap();
        std::fs::copy(self.start.join(".git/config"), &config).unwrap();
        let mut looks: Vec<String> = [
            &["log", "-2", "--format=%T %an %s%n%b"][..],
            &["ls-files", "--stage"],
            &["status", "--porcelain", "--untracked-files=all"],
            &["stash", "list", "--format=%gs"],
        ]
        .iter()
        .map(|args| asked(repo, args).1)
        .collect();
        looks.push(asked(repo, &["log", "-1", "--format=%P"]).1.split_whitespace().count().to_string());
        looks.push(format!("rr-cache: {}", repo.join(".git/rr-cache").exists()));
        for path in run(repo, &["ls-files"]).lines() {
            looks.push(format!(
                "{path}: {:?}",
                std::fs::read(repo.join(path)).ok().map(|bytes| bytes.escape_ascii().to_string())
            ));
        }
        std::fs::write(&config, own).unwrap();
        looks
    }
}

fn line(section: &str, key: &str, value: &[u8]) -> Vec<u8> {
    [format!("[{section}]\n\t{key}").as_bytes(), value, b"\n"].concat()
}

/// Each spelling in each of the `ways`; `expected` for the ones that are on, off, and unknown to Git.
fn each_spelling(scene: &Scene, ways: &[&str], (section, key): (&str, &str), expected: [Expected; 3]) {
    let git = common::native([]);
    for way in ways {
        for (spellings, expected) in [ON, OFF, UNKNOWN].into_iter().zip(&expected) {
            for value in spellings {
                scene.check(&git, way, &line(section, key, value), expected);
            }
        }
    }
}

fn lines(range: std::ops::Range<usize>, end: &str) -> String {
    range.map(|n| format!("line {n}{end}")).collect()
}

fn write(sandbox: &Sandbox, repo: &Path, path: &str, text: &str) {
    sandbox.write(repo, path, text);
}

fn clean(name: &str, main: Option<Edit<'_>>) -> Scene {
    Scene::new(name, &|at, repo| write(at, repo, "k", "1\n"), &|at, repo| write(at, repo, "s", "s\n"), main)
}

/// Whoever asks for the check gets it, or no merge. The setting is Git's for a merge alone.
#[test]
fn a_signature_that_has_to_be_verified_stops_a_merge_and_a_fast_forward() {
    const KEY: (&str, &str) = ("merge", "verifySignatures");
    let expected = || [Stops("merge.verifysignatures is on"), Same, Stops("merge.verifysignatures")];
    let apart = clean("verify", Some(&|at, repo| write(at, repo, "m", "m\n")));
    each_spelling(&apart, &[MERGE], KEY, expected());
    each_spelling(&clean("verify_ahead", None), &[MERGE], KEY, expected());
    each_spelling(&apart, &[PICK, STASH], KEY, [Same, Same, Same]);
    // every line is read, the last one counts
    let git = common::native([]);
    apart.check(&git, MERGE, b"[merge]\n\tverifysignatures = perhaps\n\tverifysignatures = no\n", &Stops("perhaps"));
    apart.check(&git, MERGE, b"[merge]\n\tverifysignatures\n\tverifysignatures = no\n", &Same);
}

#[test]
fn descriptions_of_branches_in_the_message_stop_a_merge_that_makes_one() {
    const KEY: (&str, &str) = ("merge", "branchdesc");
    let apart = clean("description", Some(&|at, repo| write(at, repo, "m", "m\n")));
    each_spelling(&apart, &[MERGE], KEY, [Named("merge.branchDesc is on"), Same, Stops("merge.branchdesc")]);
    let git = common::native([]);
    clean("description_ahead", None).check(&git, MERGE, b"[merge]\n\tbranchdesc\n", &Same);
}

/// `k` differs in `side` (and the stash) and in `<main>`; `n` changed in `<main>` alone.
fn conflict_in_k(name: &str) -> Scene {
    Scene::new(
        name,
        &|at, repo| ["k", "n"].iter().for_each(|file| write(at, repo, file, "1\n")),
        &|at, repo| write(at, repo, "k", "side\n"),
        Some(&|at, repo| ["k", "n"].iter().for_each(|file| write(at, repo, file, "main\n"))),
    )
}

/// What a person reads about `rerere`.
const NOT_USED: &str = "Git would have looked for recorded resolutions of these conflicts (rerere). Simple Git Desktop \
                        does not use them, and does not record how you resolve these conflicts.";
const RERERE: &[u8] = b"[rerere]\n\tenabled\n";

/// `rerere` records a conflict and may resolve it. The engine goes on without, and says it where something conflicts.
#[test]
fn recorded_resolutions_are_left_out_and_that_is_said_at_a_conflict() {
    let conflict = conflict_in_k("rerere");
    let ways = [MERGE, PICK, STASH];
    each_spelling(&conflict, &ways, ("rerere", "enabled"), [Said(NOT_USED), Same, Stops("rerere.enabled")]);
    each_spelling(&conflict, &ways, ("rerere", "autoupdate"), [Same, Same, Stops("rerere.autoupdate")]);
    let apart = clean("rerere_clean", Some(&|at, repo| write(at, repo, "m", "m\n")));
    each_spelling(&apart, &ways, ("rerere", "enabled"), [Same, Same, Same]);
}

fn recorded(repo: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    for conflict in std::fs::read_dir(repo.join(".git/rr-cache")).into_iter().flatten().flatten() {
        for file in std::fs::read_dir(conflict.path()).unwrap().flatten() {
            files.push((file.path().strip_prefix(repo).unwrap().to_path_buf(), std::fs::read(file.path()).unwrap()));
        }
    }
    files.sort();
    files
}

/// A resolution of this very conflict is recorded already. The engine writes the conflict as Git does with `rerere` off, and
/// from there on Git, with it on, shows, commits and aborts as if it were off: nothing is recorded and nothing is lost.
#[test]
fn git_goes_on_from_a_conflict_without_a_record() {
    let scene = conflict_in_k("rerere_after");
    let git = common::native([]);
    const OFF_ONCE: &[&str] = &["-c", "rerere.enabled=false"];
    let without = |repo: &Path, args: &[&str]| asked(repo, &[OFF_ONCE, args].concat());
    // (without the setting the folder alone turns it on)
    for settings in [RERERE, b"[rerere]\n\tenabled\n\tautoupdate\n", b""] {
        for (way, commit, abort) in [
            (MERGE, &["commit", "-q", "--no-edit"][..], &["merge", "--abort"][..]),
            (PICK, &["commit", "-q", "--no-edit"], &["cherry-pick", "--abort"]),
            (STASH, &["commit", "-q", "-m", "by hand"], &["reset", "-q", "--hard"]),
        ] {
            for end in [commit, abort] {
                let what = format!("{way} with {}, then {end:?}", String::from_utf8_lossy(settings));
                let [gits, ours] = scene.pair(settings);
                for repo in [&gits, &ours] {
                    asked(repo, &["-c", "rerere.enabled", "merge", "side"]);
                    write(&scene.sandbox, repo, "k", "recorded\n");
                    run(repo, &["-c", "rerere.enabled", "commit", "-q", "-a", "-m", "to record it"]);
                    run(repo, &["reset", "-q", "--hard", "HEAD~1"]);
                }
                let before = recorded(&ours);
                assert!(before.iter().any(|(name, _)| name.ends_with("postimage")), "{what}: {before:?}");
                without(&gits, by_git(way));
                let outcome = scene.by_the_engine(&git, way, &ours);
                assert_eq!(said(&outcome).matches(NOT_USED).count(), 1, "{what}: {outcome:?}");
                assert_eq!(scene.looks(&ours), scene.looks(&gits), "{what}");
                for shown in [&["status"][..], &["rerere", "status"], &["rerere", "remaining"], &["rerere", "diff"]] {
                    let answer = asked(&ours, shown);
                    // (`git rerere` itself says nothing at all with it off)
                    let expected = if shown[0] == "status" { without(&gits, shown) } else { (true, String::new()) };
                    assert_eq!(answer, expected, "{what}: {shown:?}");
                }
                if end == commit {
                    for repo in [&gits, &ours] {
                        write(&scene.sandbox, repo, "k", "another way\n");
                        run(repo, &["add", "k"]);
                    }
                }
                assert_eq!(asked(&ours, end), without(&gits, end), "{what}");
                assert_eq!(asked(&ours, end).0, without(&gits, end).0, "{what}: again");
                assert_eq!(scene.looks(&ours), scene.looks(&gits), "{what}: at the end");
                assert_eq!(recorded(&ours), before, "{what}: something was recorded or taken away");
            }
        }
    }
}

/// Git notes the conflicts of an applied stash in `MERGE_RR`, and the notes stay when the person puts the files back. Its next
/// conflict in one of them is noted in that place. Were the old note there beside the engine's conflict, Git would record
/// its resolution for the old conflict and use it there later: the last case has it so. The note of a file that is not in
/// conflict now stays for Git, which settles it at its next conflict or commit.
#[test]
fn the_note_of_an_earlier_conflict_in_the_file_goes() {
    let scene = conflict_in_k("rerere_noted");
    let git = common::native([]);
    let notes = |repo: &Path| {
        let bytes = std::fs::read(repo.join(".git/MERGE_RR")).unwrap_or_default();
        String::from_utf8(bytes).unwrap().split_terminator('\0').map(str::to_string).collect::<Vec<_>>()
    };
    for (way, old_note_stays) in [(MERGE, false), (PICK, false), (STASH, false), (MERGE, true)] {
        let [gits, ours] = scene.pair(RERERE);
        for repo in [&gits, &ours] {
            run(repo, &["switch", "-q", "--detach", &format!("{}~1", scene.main)]);
            // (another text in each: conflicts with the same two sides are one for Git, whatever the file)
            ["k", "n"].iter().for_each(|file| write(&scene.sandbox, repo, file, &format!("earlier {file}\n")));
            run(repo, &["stash", "push", "-q", "-m", "earlier"]);
            run(repo, &["switch", "-q", &scene.main]);
            assert!(!asked(repo, &["stash", "apply"]).0, "{way}: the premise");
            run(repo, &["restore", "--staged", "--worktree", "k", "n"]);
            // (the scene's own stash is the newest again)
            run(repo, &["stash", "store", "-q", "-m", "the change", "stash@{1}"]);
        }
        let before = notes(&ours);
        assert_eq!(before.len(), 2, "{way}: {before:?}");
        assert!(!asked(&gits, by_git(way)).0, "{way}");
        let outcome = scene.by_the_engine(&git, way, &ours);
        assert_eq!(said(&outcome).matches("rerere").count(), 1, "{way}: {outcome:?}");
        assert!(std::fs::read_to_string(ours.join("k")).unwrap().contains("<<<<<<<"), "{way}: {outcome:?}");
        let (by_git, by_engine) = (notes(&gits), notes(&ours));
        assert!(by_git.len() == 1 && by_git[0].ends_with("\tk") && !before.contains(&by_git[0]), "{way}: {by_git:?}");
        assert!(by_engine.len() == 1 && by_engine[0].ends_with("\tn") && before.contains(&by_engine[0]), "{way}");
        if old_note_stays {
            std::fs::write(ours.join(".git/MERGE_RR"), before.join("\0") + "\0").unwrap();
        }
        // the new conflict is resolved and committed, and the old one comes again
        write(&scene.sandbox, &ours, "k", "both\n");
        run(&ours, &["add", "k"]);
        run(&ours, &["commit", "-q", "-m", "resolved"]);
        run(&ours, &["reset", "-q", "--hard", "HEAD~1"]);
        asked(&ours, &["stash", "apply", "stash@{1}"]);
        let again = std::fs::read_to_string(ours.join("k")).unwrap();
        assert_eq!(again == "both\n", old_note_stays, "{way}: {again}");
        assert!(old_note_stays || again.contains("earlier"), "{way}: {again}");
    }
}

/// Another program is at Git's notes: Git merges and then fails. The engine asks first, and only where `rerere` is on.
#[test]
fn a_conflict_waits_for_the_program_that_holds_the_notes_of_conflicts() {
    let scene = conflict_in_k("rerere_held");
    let git = common::native([]);
    for way in [MERGE, PICK, STASH] {
        for (settings, waits) in [(RERERE, true), (&b"[rerere]\n\tenabled = no\n"[..], false)] {
            let [_, ours] = scene.pair(settings);
            write(&scene.sandbox, &ours, ".git/MERGE_RR.lock", "");
            let before = scene.looks(&ours);
            let outcome = scene.by_the_engine(&git, way, &ours);
            assert_eq!(said(&outcome).contains("MERGE_RR.lock"), waits, "{way}: {outcome:?}");
            assert_eq!(scene.looks(&ours) == before, waits, "{way}: {outcome:?}");
        }
    }
}

/// One side moves a file, the other changes it: off, that is a conflict, and on, the change goes along. Without a value Git
/// stops, unlike for the other settings here.
#[test]
fn a_moved_file_is_found_or_not_as_the_settings_say() {
    let text = lines(0..30, "\n");
    let moved = Scene::new(
        "renames",
        &|at, repo| write(at, repo, "f", &text),
        &|at, repo| write(at, repo, "f", &text.replace("line 3\n", "line three\n")),
        Some(&|_, repo| drop(run(repo, &["mv", "f", "h"]))),
    );
    let git = common::native([]);
    for (section, named) in [("merge", "merge.renames"), ("diff", "diff.renames")] {
        for way in [MERGE, PICK, STASH] {
            let check = |value: &[u8], expected: &Expected| {
                moved.check(&git, way, &line(section, "renames", value), expected);
            };
            check(b"", &Stops(named));
            ON[1..].iter().chain(OFF).for_each(|value| check(value, &Same));
            UNKNOWN.iter().for_each(|value| check(value, &Stops(named)));
            check(b" = copies", &Named(named));
        }
    }
}

/// One side stores the file with LF and says so, the other still has CRLF.
#[test]
fn line_ends_are_made_alike_before_a_merge_or_not_as_the_setting_says() {
    let crlf = lines(0..20, "\r\n");
    let ends = Scene::new(
        "renormalize",
        &|at, repo| write(at, repo, "a.txt", &crlf),
        &|at, repo| write(at, repo, "a.txt", &crlf.replace("line 15\r", "line fifteen\r")),
        Some(&|at, repo| {
            write(at, repo, "a.txt", &crlf.replace("\r\n", "\n").replace("line 3\n", "line three\n"));
            write(at, repo, ".gitattributes", "a.txt text eol=lf\n");
        }),
    );
    let expected = [Named("merge.renormalize"), Same, Stops("merge.renormalize")];
    each_spelling(&ends, &[MERGE, PICK, STASH], ("merge", "renormalize"), expected);
}

/// A folder moved on one side and a file added to it on the other: on, and with `conflict`, the engine doesn't merge that.
/// Git takes a word it doesn't know for `conflict`.
#[test]
fn a_moved_folder_takes_new_files_along_or_not_as_the_setting_says() {
    let texts = [lines(0..30, "\n"), lines(40..70, "\n")];
    let moved = Scene::new(
        "folder",
        &|at, repo| {
            write(at, repo, "d/f", &texts[0]);
            write(at, repo, "d/g", &texts[1]);
        },
        &|at, repo| write(at, repo, "d/new", "new\n"),
        Some(&|_, repo| drop(run(repo, &["mv", "d", "e"]))),
    );
    let git = common::native([]);
    for way in [MERGE, PICK] {
        let check = |value: &[u8], expected: &Expected| {
            moved.check(&git, way, &line("merge", "directoryrenames", value), expected)
        };
        check(b"", &Stops("merge.directoryrenames"));
        let words: [&[u8]; 2] = [b" = conflict", b" = perhaps"];
        ON[1..].iter().chain(&words).for_each(|value| check(value, &Named("the folder 'd' was moved")));
        OFF.iter().for_each(|value| check(value, &Same));
    }
}
