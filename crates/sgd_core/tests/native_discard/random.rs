//! Made-up states of up to 12 files over all kinds of rows, a random selection of one list, and five comparisons: the discard
//! with Git's commands, what Git shows of the copy, the copy applied by Git over what the discard left, the engine's own apply,
//! and Undo with the state before. All of them are made for each state, also when one is wrong. `SGD_DISCARD_SEED` begins
//! elsewhere, `SGD_DISCARD_CASES` runs more; a failure names its seed.

use super::*;

/// The number, and whether Git converts line ends in this repository: the texts have some of both kinds then.
struct Random(u64, bool);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % below as u64) as usize
    }

    fn of<'a, T: ?Sized>(&mut self, all: &[&'a T]) -> &'a T {
        all[self.next(all.len())]
    }
}

/// Names that get in each other's way as files and folders, and ones that do not.
const NAMES: &[&str] = &[
    "a",
    "a/b",
    "a/c",
    "d",
    "d/e",
    "d/e/f",
    "g.txt",
    "h.txt",
    "i j.txt",
    "k/l.txt",
    "k/m.txt",
    "n\u{e9}.txt",
    "o.log",
];

fn text(random: &mut Random) -> String {
    // (some alike enough to be a rename, some the same)
    let base = random.next(3) * 100;
    let mut lines: Vec<String> = (0..12).map(|at| format!("line {}\n", base + at)).collect();
    for _ in 0..random.next(3) {
        let at = random.next(12);
        lines[at] = format!("changed {}\n", random.next(4));
    }
    if random.1 {
        let all = random.next(2) == 0;
        for line in &mut lines {
            if all || random.next(3) == 0 {
                line.insert(line.len() - 1, '\r');
            }
        }
    }
    if random.next(8) == 0 { String::new() } else { lines.concat() }
}

fn clear(dir: &Path, name: &str) {
    let path = dir.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&path).unwrap(),
        Ok(_) => std::fs::remove_file(&path).unwrap(),
        Err(_) => {}
    }
}

/// A file (or a link, or an executable) at `name`, with whatever stood in its way gone.
fn put(random: &mut Random, dir: &Path, name: &str) {
    for (at, _) in name.match_indices('/') {
        if std::fs::symlink_metadata(dir.join(&name[..at])).is_ok_and(|meta| !meta.is_dir()) {
            clear(dir, &name[..at]);
        }
    }
    clear(dir, name);
    if cfg!(unix) && random.next(8) == 0 {
        if let Some(folder) = dir.join(name).parent() {
            std::fs::create_dir_all(folder).unwrap();
        }
        link(dir, random.of(&["g.txt", "nowhere", "../outside"]), name);
        return;
    }
    let text = text(random);
    write(dir, name, &text);
    if random.next(6) == 0 {
        executable(&dir.join(name), true);
    }
}

fn change_some(random: &mut Random, dir: &Path, count: usize) {
    for _ in 0..count {
        let name = random.of(NAMES);
        match random.next(4) {
            0 => clear(dir, name),
            1 => {
                // a move, with or without a change
                let from = random.of(NAMES);
                let is_file = std::fs::symlink_metadata(dir.join(from)).is_ok_and(|meta| meta.is_file());
                if is_file && from != name && !name.starts_with(&format!("{from}/")) && !from.starts_with(name) {
                    let bytes = std::fs::read(dir.join(from)).unwrap();
                    put(random, dir, name);
                    if dir.join(from).exists() && std::fs::symlink_metadata(dir.join(name)).unwrap().is_file() {
                        std::fs::write(dir.join(name), bytes).unwrap();
                        clear(dir, from);
                    }
                }
            }
            _ => put(random, dir, name),
        }
    }
}

/// `name` for Git as this one file: a plain name also takes everything below it, where HEAD has a folder of that name.
fn only(name: &str) -> String {
    let mut letters = name.chars();
    let first = letters.next().expect("a name");
    assert!(!name.contains(['*', '?', '[', '\\']), "{name}");
    format!(":(glob)[{first}]{}", letters.as_str())
}

/// Why the engine did not apply the copy, for each reason that the app names and has a way for (`docs/REFUSALS.md`).
fn known_refusal(said: &str) -> Option<&'static str> {
    const KNOWN: &[(&str, &str)] = &[
        ("something else is staged", "Index was not unstashed"),
        ("a move with two sources", "a moved file could come from more than one file"),
        ("a new file below a deleted one", "of the stash needs a folder where this branch has the"),
        ("a new file in the place of a deleted folder", "already exists, no checkout"),
        ("another kind of file", "became something else (a file, a folder, a link or a submodule)"),
    ];
    KNOWN.iter().find(|(_, words)| said.contains(words)).map(|(kind, _)| *kind)
}

/// Whether the state has what makes Git take a move for one of the whole folder: a staged move out of a folder, and a staged file
/// that is new in the folder or was moved into it, one of the two chosen and the other not. The apply of the copy can stop there,
/// in more than one form, as that of Git's own stash does (`a_move_that_git_takes_for_one_of_its_folder`).
fn a_folder_looks_moved(status: &str, chosen: &[&str]) -> bool {
    // (the name now, and the one before a move)
    let staged: Vec<(&str, Option<&str>)> = status
        .lines()
        .filter_map(|row| match row.split_at_checked(3)? {
            ("1 A", _) => Some((row.splitn(9, ' ').last()?, None)),
            ("2 R", _) => row.splitn(10, ' ').last()?.split_once('\t').map(|(to, from)| (to, Some(from))),
            _ => None,
        })
        .collect();
    staged.iter().any(|(comes, _)| {
        let Some(at) = comes.rfind('/') else { return false };
        let folder = &comes[..=at];
        staged.iter().any(|(to, from)| {
            from.is_some_and(|from| from.starts_with(folder))
                && !to.starts_with(folder)
                && chosen.contains(comes) != chosen.contains(to)
        })
    })
}

/// (A folder that is left empty: `git clean` and `git restore` of two calls differ from one call in some orders.)
fn without_empty_folders(state: &State) -> State {
    let mut state = state.clone();
    let names: Vec<String> = state.files.keys().cloned().collect();
    state.files.retain(|name, _| {
        !name.ends_with('/') || names.iter().any(|other| !other.ends_with('/') && other.starts_with(name.as_str()))
    });
    state
}

/// A copy has the line ends of Git, as each stash has. So where Git converts them the files are those of a checkout, and a file
/// that Git calls changed for them alone is not one.
fn as_applied(state: &State, converts: bool) -> State {
    let mut state = without_empty_folders(state);
    if converts {
        state.files.values_mut().for_each(|text| *text = text.replace("\\r\\n", "\\n"));
        state.status = String::new();
    }
    state
}

fn differ(what: &str, one: &State, other: &State) -> Option<String> {
    (one != other).then(|| format!("{what}\n  is     {one:?}\n  should {other:?}"))
}

/// The copy in `dir` as Git sees it: what it shows of it, and the files after `git stash apply` over what the discard left. Gives
/// what is wrong, and whether the apply went through only without Git's guess about folders. That setting is the one difference
/// between the two applies, and the state has to have the cause: no words of Git's are compared.
fn copy_for_git(sb: &Sandbox, dir: &Path, before: &State, chosen: &[&str], converts: bool) -> (Vec<String>, bool) {
    let mut wrong = Vec::new();
    let shown = git_try(dir, &["stash", "show", "--include-untracked", "--name-only", "--no-renames", "-z"]);
    let mut not_ours: Vec<&str> = shown.stdout.split_terminator('\0').filter(|name| !chosen.contains(name)).collect();
    if !shown.ok() {
        not_ours.push("(Git does not show it)");
    }
    let mut trial = sb.path("apply");
    copy_folder(dir, &trial);
    let mut said = git_try(&trial, &["stash", "apply"]);
    let guessed = !said.ok() && a_folder_looks_moved(&before.status, chosen);
    if guessed {
        trial = sb.path("apply-without-the-guess");
        copy_folder(dir, &trial);
        said = git_try(&trial, &["-c", "merge.directoryRenames=false", "stash", "apply"]);
    }
    let files_only =
        |state: &State| State { index: String::new(), status: String::new(), ..as_applied(state, converts) };
    wrong.extend(differ("git stash apply", &files_only(&state(&trial)), &files_only(before)));
    if !said.ok() {
        wrong.push(format!("git stash apply: {}", said.text()));
    }
    if !not_ours.is_empty() {
        wrong.push(format!("the copy shows {not_ours:?}: {}", shown.text()));
    }
    (wrong, guessed)
}

/// What the case came to, for the count at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum End {
    NothingToChoose,
    Refused,
    Done,
}

fn one(seed: u64, applies: &mut BTreeMap<String, usize>) -> (End, String) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1, false);
    for _ in 0..4 {
        random.next(2);
    }
    random.1 = random.next(4) == 0;
    let sb = Sandbox::new("random");
    let dir = sb.path("engine");
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [
        ("user.name", COMMITTER.0),
        ("user.email", COMMITTER.1),
        ("core.autocrlf", if random.1 { "true" } else { "false" }),
    ] {
        git_ok(&dir, &["config", key, value]);
    }
    write(&dir, ".gitignore", "*.log\n");
    for _ in 0..6 + random.next(6) {
        let name = random.of(NAMES);
        put(&mut random, &dir, name);
    }
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    let count = 1 + random.next(6);
    change_some(&mut random, &dir, count);
    git_ok(&dir, &["add", "-A"]);
    if random.next(4) == 0 {
        let name = random.of(NAMES);
        git_try(&dir, &["rm", "-r", "-q", "--cached", "--", name]);
    }
    let count = random.next(7);
    change_some(&mut random, &dir, count);

    let git = engine();
    let list = if random.next(2) == 0 { DiscardList::Unstaged } else { DiscardList::Staged };
    let status = git.status(&location(&dir)).unwrap();
    let mut rows: Vec<Change> = status
        .changes
        .into_iter()
        .filter(|change| match list {
            DiscardList::Unstaged => change.is_untracked || change.worktree_code != '.',
            DiscardList::Staged => !change.is_untracked && change.index_code != '.',
        })
        .collect();
    let all = random.next(3) == 0;
    rows.retain(|_| all || random.next(2) == 0);
    if rows.is_empty() {
        return (End::NothingToChoose, String::new());
    }
    let before = state(&dir);
    let told = format!(
        "seed {seed}, {list:?}: {:?}\n{}",
        rows.iter().map(|row| format!("{}{} {}", row.index_code, row.worktree_code, row.path)).collect::<Vec<_>>(),
        before.status
    );
    let twin = sb.path("git");
    copy_folder(&dir, &twin);

    let done = git.discard_preview(&location(&dir), &rows, list).and_then(|seen| {
        assert_eq!(state(&dir), before, "the preview changed something: {told}");
        git.discard(&location(&dir), &seen, &keep(), None, &Cancel::new())
    });
    let done = match done {
        Ok(done) => done,
        Err(error) => {
            assert_eq!(state(&dir), before, "refused with a change: {error:#}\n{told}");
            assert_eq!(stash_list(&dir), "", "refused with a copy: {error:#}\n{told}");
            return (End::Refused, format!("{error:#}"));
        }
    };
    assert!(done.notices.is_empty(), "{:?}\n{told}", done.notices);

    // (each comparison is made, so that a wrong one does not hide the next: a copy that is wrong hid Undo)
    let mut wrong: Vec<String> = Vec::new();

    // Git's commands: the new files first, as the engine deletes before it writes
    let (new, old): (Vec<&Change>, Vec<&Change>) = rows.iter().partition(|row| row.is_untracked);
    let run = |first: &[&str], paths: Vec<&str>| {
        if !paths.is_empty() {
            let paths: Vec<String> = paths.into_iter().map(only).collect();
            let arguments: Vec<&str> = first.iter().copied().chain(paths.iter().map(String::as_str)).collect();
            git_ok(&twin, &arguments);
        }
    };
    run(&["clean", "-f", "-q", "--"], new.iter().map(|row| row.path.as_str()).collect());
    let names = old.iter().flat_map(|row| {
        let from = row.old_path.as_deref().filter(|_| list == DiscardList::Staged && row.index_code == 'R');
        std::iter::once(row.path.as_str()).chain(from)
    });
    match list {
        DiscardList::Unstaged => run(&["restore", "--worktree", "--"], names.collect()),
        DiscardList::Staged => {
            // (in one call Git finds no file that has to go where HEAD has one with the name of its folder)
            let is_file = |name: &&str| {
                let kind = git_try(&twin, &["cat-file", "-t", &format!("HEAD:{name}")]);
                kind.ok() && kind.stdout.trim() == "blob"
            };
            let (back, gone): (Vec<&str>, Vec<&str>) = names.partition(is_file);
            for names in [gone, back] {
                run(&["restore", "--staged", "--worktree", "--source=HEAD", "--"], names);
            }
        }
    }
    let after = state(&dir);
    let mut same = |what: &str, one: &State, other: &State| wrong.extend(differ(what, one, other));
    same("beside Git", &without_empty_folders(&after), &without_empty_folders(&state(&twin)));

    // the copy alone, shown and applied by Git, and applied by the engine
    let converts = random.1;
    let chosen: Vec<&str> =
        rows.iter().flat_map(|row| std::iter::once(row.path.as_str()).chain(row.old_path.as_deref())).collect();
    let (for_git, guessed) = copy_for_git(&sb, &dir, &before, &chosen, converts);
    if guessed {
        *applies.entry("(Git's apply only without its guess about a folder)".to_string()).or_default() += 1;
    }
    let trial = sb.path("own");
    copy_folder(&dir, &trial);
    let kind = match git.apply_stash(&location(&trial), &entry(&git, &trial), false, &Cancel::new()) {
        Ok(applied) => {
            same("the engine's apply", &as_applied(&state(&trial), converts), &as_applied(&before, converts));
            if !applied.index_restored { "applied without the staged part" } else { "applied" }.to_string()
        }
        Err(error) => {
            let error = format!("{error:#}");
            same("a refused apply changed something", &state(&trial), &after);
            known_refusal(&error).map_or_else(|| format!("ANOTHER REFUSAL: {error}"), str::to_string)
        }
    };
    let undone = git.undo_discard(&location(&dir), &done, None, &Cancel::new());
    same("after Undo", &without_empty_folders(&state(&dir)), &without_empty_folders(&before));
    wrong.extend(for_git);
    if kind.starts_with("ANOTHER") || kind.starts_with("applied without") {
        wrong.push(format!("the engine's apply: {kind}"));
    }
    *applies.entry(kind).or_default() += 1;
    match undone {
        Ok(notices) if notices.is_empty() => {}
        Ok(notices) => wrong.push(format!("Undo says {notices:?}")),
        Err(error) => wrong.push(format!("no Undo: {error:#}")),
    }
    if !stash_list(&dir).is_empty() {
        wrong.push("the copy is still there after Undo".to_string());
    }
    if !git_try(&dir, &["fsck", "--strict"]).ok() {
        wrong.push("git fsck".to_string());
    }
    assert!(wrong.is_empty(), "WRONG: {told}\n{}", wrong.join("\n"));
    (End::Done, String::new())
}

#[test]
fn made_up_states_are_discarded_as_by_git_and_come_back() {
    let number =
        |name: &str, default: u64| std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default);
    let (first, cases) = (number("SGD_DISCARD_SEED", 1), number("SGD_DISCARD_CASES", 60));
    let mut ends: BTreeMap<End, usize> = BTreeMap::new();
    let mut refusals: BTreeMap<String, usize> = BTreeMap::new();
    let mut applies: BTreeMap<String, usize> = BTreeMap::new();
    let mut wrong = Vec::new();
    for seed in first..first + cases {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| one(seed, &mut applies))) {
            Ok((end, why)) => {
                *ends.entry(end).or_default() += 1;
                if end == End::Refused {
                    // (the names out, to count the reasons)
                    let kind =
                        why.split(' ').filter(|word| !NAMES.iter().any(|name| word.contains(name))).collect::<Vec<_>>();
                    *refusals.entry(kind.join(" ")).or_default() += 1;
                }
            }
            Err(_) => wrong.push(seed),
        }
    }
    println!("{ends:?}\n{refusals:#?}\nthe copy with the engine: {applies:#?}");
    assert!(wrong.is_empty(), "wrong: seeds {wrong:?}");
    assert!(ends.get(&End::Done).is_some_and(|done| *done as u64 > cases / 4), "{ends:?}");
}

/// A copy that is wrong is found in a state with Git's guess about folders too, where a stopped apply alone says nothing: one
/// without a file, with a file or a deletion that nobody chose, or with other bytes. And where both files were chosen, there is no
/// guess to excuse a stopped apply.
#[test]
fn a_spoilt_copy_is_found_beside_a_guess_about_a_folder() {
    let (sb, dir) = case("spoilt-copies");
    write(&dir, "k/m.txt", &lines(200, 212));
    git_ok(&dir, &["add", "-A"]);
    git_dated_ok(&dir, T0 + 1, &["commit", "-q", "-m", "k"]);
    git_ok(&dir, &["mv", "k/m.txt", "i j.txt"]);
    write(&dir, "g.txt", "chosen too\n");
    write(&dir, "k/l.txt", &lines(100, 112));
    git_ok(&dir, &["add", "-A"]);
    let before = state(&dir);
    let git = engine();
    discard(&git, &dir, DiscardList::Staged, &["g.txt", "i j.txt"]).unwrap();
    let chosen = ["g.txt", "i j.txt", "k/m.txt"];

    let judged = |name: &str, dir: &Path, chosen: &[&str]| {
        let trials = Sandbox::new(&format!("spoilt-{name}"));
        copy_for_git(&trials, dir, &before, chosen, false)
    };
    assert_eq!(judged("not", &dir, &chosen), (Vec::new(), true), "the copy as it is");
    let (wrong, guessed) = judged("both-chosen", &dir, &["g.txt", "i j.txt", "k/m.txt", "k/l.txt"]);
    assert!(!guessed && wrong.iter().any(|one| one.contains("CONFLICT (file location)")), "both chosen: {wrong:?}");

    let blob = |text: &str| common::run_input(&dir, text, &["hash-object", "-w", "--stdin"]).trim().to_string();
    let add =
        |text: &str, name: &str| vec!["--add".into(), "--cacheinfo".into(), format!("100644,{},{name}", blob(text))];
    let remove = |name: &str| vec!["--force-remove".to_string(), name.to_string()];
    for (name, change, found) in [
        ("a-file-missing", remove("g.txt"), "git stash apply\n"),
        ("other-bytes", add("chosen too, but not this\n", "g.txt"), "git stash apply\n"),
        ("a-file-nobody-chose", add("not chosen\n", "z.txt"), "the copy shows [\"z.txt\"]"),
        ("a-deletion-nobody-chose", remove("a.txt"), "the copy shows [\"a.txt\"]"),
    ] {
        let spoilt = sb.path(name);
        copy_folder(&dir, &spoilt);
        let index = std::fs::read(spoilt.join(".git/index")).unwrap();
        let tree = |of: &str| {
            git_ok(&spoilt, &["read-tree", of]);
            let arguments: Vec<&str> =
                std::iter::once("update-index").chain(change.iter().map(String::as_str)).collect();
            git_ok(&spoilt, &arguments);
            git_ok(&spoilt, &["write-tree"]).trim().to_string()
        };
        let (staged, work) = (tree("stash^2"), tree("stash"));
        std::fs::write(spoilt.join(".git/index"), index).unwrap();
        let staged = git_dated_ok(&spoilt, T0 + 2, &["commit-tree", &staged, "-p", "stash^1", "-m", "index on main"]);
        let work = ["commit-tree", &work, "-p", "stash^1", "-p", staged.trim(), "-m", "On main: spoilt"];
        let work = git_dated_ok(&spoilt, T0 + 2, &work);
        git_ok(&spoilt, &["stash", "store", "-m", "On main: spoilt", work.trim()]);
        let (wrong, guessed) = judged(name, &spoilt, &chosen);
        assert!(guessed, "{name}: it has to come to the second apply");
        assert!(wrong.iter().any(|one| one.starts_with(found)), "{name} is not found: {wrong:?}");
    }
}
