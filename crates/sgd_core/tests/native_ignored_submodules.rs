//! Submodules that a setting says to ignore, beside Git 2.56.1: the files of a commit and of two commits leave out what Git
//! leaves out, a stash shows it and says so, and the text of a submodule's change is Git's.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use support::*;

const ONE: &str = "1111111111111111111111111111111111111111";
const TWO: &str = "2222222222222222222222222222222222222222";

/// The paths of the submodules, each with its name in `.gitmodules`.
const SUBMODULES: [(&str, &str); 4] = [("s", "sub"), ("m", "old/place"), ("n", "new/place"), ("k", "kind")];

struct Made {
    sb: Sandbox,
    dir: PathBuf,
    /// The commits of the history, the first one first, by what they do.
    commits: Vec<(&'static str, String)>,
}

fn repository(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [("user.name", COMMITTER.0), ("user.email", COMMITTER.1), ("core.autocrlf", "false")] {
        git_ok(dir, &["config", key, value]);
    }
}

fn pointer(dir: &Path, path: &str, commit: &str) {
    git_ok(dir, &["update-index", "--add", "--cacheinfo", &format!("160000,{commit},{path}")]);
}

fn gone(dir: &Path, path: &str) {
    git_ok(dir, &["update-index", "--force-remove", path]);
}

/// A history in which submodules are added, moved to another commit, to another path, removed, and take a file's place.
fn made(name: &str) -> Made {
    let sb = Sandbox::new(name);
    let dir = sb.path("repo");
    repository(&dir);
    let mut commits = Vec::new();
    let mut commit = |what: &'static str, change: &dyn Fn()| {
        write(&dir, "a.txt", what);
        git_ok(&dir, &["add", "a.txt"]);
        change();
        git_dated_ok(&dir, T0 + commits.len() as i64, &["commit", "-q", "-m", what]);
        commits.push((what, head_id(&dir)));
    };
    commit("the first commit has submodules", &|| {
        pointer(&dir, "sub", ONE);
        pointer(&dir, "old/place", TWO);
        write(&dir, "kind", "a file\n");
        git_ok(&dir, &["add", "kind"]);
    });
    commit("no submodule changes", &|| {});
    commit("a submodule is at another commit", &|| pointer(&dir, "sub", TWO));
    commit("a submodule goes to another path", &|| {
        gone(&dir, "old/place");
        pointer(&dir, "new/place", TWO);
    });
    commit("a file becomes a submodule", &|| {
        std::fs::remove_file(dir.join("kind")).unwrap();
        pointer(&dir, "kind", ONE);
    });
    commit("a submodule is removed", &|| gone(&dir, "sub"));
    commit("a submodule is added", &|| pointer(&dir, "sub", ONE));
    Made { sb, dir, commits }
}

fn declared(extra: impl Fn(&str) -> String) -> String {
    let section = |(name, path): &(&str, &str)| format!("[submodule \"{name}\"]\n\tpath = {path}\n{}", extra(name));
    SUBMODULES.iter().map(section).collect()
}

fn append(file: &Path, text: &str) {
    let before = std::fs::read_to_string(file).unwrap_or_default();
    std::fs::write(file, before + text).unwrap();
}

/// `M<tab>path` as Git prints it.
fn lines(files: &[CommitFile]) -> Vec<String> {
    let line = |file: &CommitFile| match &file.old_path {
        Some(old) => format!("{}\t{old}\t{}", file.code, file.path),
        None => format!("{}\t{}", file.code, file.path),
    };
    files.iter().map(line).collect()
}

/// The lines of `--name-status` without the number of a rename. None: Git stops.
fn said(out: &Out) -> Option<Vec<String>> {
    if out.code != 0 {
        assert_eq!(out.code, 128, "{}", out.stderr);
        return None;
    }
    let line = |line: &str| match line.split_once('\t') {
        Some((code, rest)) => format!("{}\t{rest}", &code[..1]),
        None => line.to_string(),
    };
    Some(out.stdout.lines().filter(|text| !text.is_empty()).map(line).collect())
}

/// What `git log --name-status` lists for each commit; Err: it stops, and what `git show` says to each then.
fn listed_by_git(dir: &Path, commits: &[(&'static str, String)]) -> BTreeMap<String, Option<Vec<String>>> {
    let last = &commits.last().unwrap().1;
    let options = ["--name-status", "-M", "-l500"];
    let whole = git_try(dir, &[&["log", "--format=commit %H", last][..], &options].concat());
    let Some(found) = said(&whole) else {
        let show = |id: &str| said(&git_try(dir, &[&["show", "--format=", id][..], &options].concat()));
        return commits.iter().map(|(_, id)| (id.clone(), show(id))).collect();
    };
    let mut by_commit = BTreeMap::new();
    let mut now = String::new();
    for line in found {
        match line.strip_prefix("commit ") {
            Some(id) => {
                now = id.to_string();
                by_commit.insert(now.clone(), Some(Vec::new()));
            }
            None => by_commit.get_mut(&now).unwrap().as_mut().unwrap().push(line),
        }
    }
    by_commit
}

/// Every commit of `commits`, and its first and last one compared, as Git lists them. All rows; None: some lists are errors,
/// here as with Git, with `wanted` in their words.
fn check(what: &str, dir: &Path, commits: &[(&'static str, String)], wanted: &[&str]) -> Option<Vec<String>> {
    let (git, location) = (native(), native().open(dir).unwrap());
    let theirs = listed_by_git(dir, commits);
    assert_eq!(theirs.len(), commits.len());
    let mut rows = Some(Vec::new());
    let mut compare =
        |list: &str, ours: anyhow::Result<Vec<CommitFile>>, theirs: &Option<Vec<String>>| match (ours, theirs) {
            (Ok(ours), Some(theirs)) => {
                assert_eq!(&lines(&ours), theirs, "{what}: {list}");
                if let Some(rows) = &mut rows {
                    rows.extend(lines(&ours));
                }
            }
            (Err(error), None) => {
                let text = format!("{error:#}");
                assert!(wanted.iter().all(|word| text.contains(word)), "{what}: {list}: {text}");
                rows = None;
            }
            (ours, theirs) => panic!("{what}: {list}: Git {theirs:?}, here {ours:?}"),
        };
    for (list, id) in commits {
        compare(list, git.commit_files(&location, id, None), &theirs[id]);
        // (the list may be kept only when no setting can change it)
        if let Ok((_, may_be_kept)) = git.commit_files_to_keep(&location, id, None) {
            assert_eq!(may_be_kept, *list == "no submodule changes" || *list == "a file becomes a submodule", "{list}");
        }
    }
    let (first, last) = (&commits[0].1, &commits.last().unwrap().1);
    let ends = said(&git_try(dir, &["diff", "--name-status", "-M", first, last, "--"]));
    compare("two commits", git.list_changed_files(&location, first, last, &Cancel::new()), &ends);
    compare("against a chosen parent", git.commit_files(&location, last, Some(first)), &ends);
    assert!(git.cli_attempts().is_empty(), "{what}: started a Git program: {:?}", git.cli_attempts());
    rows
}

/// Every word in each of the three places, one with the other.
#[test]
fn the_files_of_a_commit_leave_out_the_submodules_that_git_leaves_out() {
    let made = made("ignored_words");
    let (dir, config) = (&made.dir, git_dir(&made.dir).join("config"));
    let settings = std::fs::read_to_string(&config).unwrap();
    let everything = check("nothing is set", dir, &made.commits, &[]).unwrap();
    let mut hidden = 0;
    for general in ["", "all", "dirty", "none", "nonsense"] {
        for own in ["", "all", "none", "nonsense"] {
            for modules in ["", "all", "untracked", "All"] {
                let line = |word: &str| if word.is_empty() { String::new() } else { format!("\tignore = {word}\n") };
                std::fs::write(dir.join(".gitmodules"), declared(|_| line(modules))).unwrap();
                std::fs::write(&config, &settings).unwrap();
                if !general.is_empty() {
                    append(&config, &format!("[diff]\n\tignoreSubmodules = {general}\n"));
                }
                if !own.is_empty() {
                    append(
                        &config,
                        &format!("[submodule \"s\"]\n\tignore = {own}\n[submodule \"m\"]\n\tignore = {own}\n"),
                    );
                }
                let what =
                    format!("diff.ignoreSubmodules '{general}', submodule.s.ignore '{own}', .gitmodules '{modules}'");
                let key = if general == "nonsense" { "diff.ignoreSubmodules" } else { "submodule." };
                let rows = check(&what, dir, &made.commits, &["nonsense", key, "config\""]);
                assert_eq!(rows.is_none(), [general, own].contains(&"nonsense"), "{what}");
                hidden += usize::from(rows.is_some_and(|rows| rows != everything));
            }
        }
    }
    assert!(hidden > 20, "{hidden}");
}

/// The odd forms: several values, none, capitals, sections that belong to nothing.
#[test]
fn the_value_that_counts_is_the_one_that_counts_for_git() {
    let made = made("ignored_forms");
    let (dir, config) = (&made.dir, git_dir(&made.dir).join("config"));
    let settings = std::fs::read_to_string(&config).unwrap();
    let plain = declared(|_| String::new());
    let everything = check("nothing is set", dir, &made.commits, &[]);
    let rows = |what: &str, config_text: &str, modules: &str, wanted: &[&str]| {
        std::fs::write(&config, format!("{settings}{config_text}")).unwrap();
        std::fs::write(dir.join(".gitmodules"), modules).unwrap();
        check(what, dir, &made.commits, wanted)
    };
    let differs = |found: Option<Vec<String>>| found.unwrap() != *everything.as_ref().unwrap();
    let stops = [
        ("diff without a value", "[diff]\n\tignoreSubmodules\n", "diff.ignoreSubmodules"),
        ("diff with an empty value", "[diff]\n\tignoreSubmodules =\n", "diff.ignoreSubmodules"),
        (
            "diff, a bad word before a good one",
            "[diff]\n\tignoreSubmodules = x\n\tignoreSubmodules = all\n",
            "diff.ignoreSubmodules",
        ),
        ("own without a value", "[submodule \"s\"]\n\tignore\n", "submodule.s.ignore"),
        ("own with an empty value", "[submodule \"s\"]\n\tignore =\n", "submodule.s.ignore"),
        ("own, a bad word after a good one", "[submodule \"s\"]\n\tignore = all\n\tignore = x\n", "submodule.s.ignore"),
    ];
    for (what, text, key) in stops {
        assert_eq!(rows(what, text, &plain, &[key, "config\""]), None, "{what}");
    }
    for (what, text, hides) in [
        ("diff, all and then none", "[diff]\n\tignoreSubmodules = all\n\tignoreSubmodules = none\n", false),
        ("own, a bad word before a good one", "[submodule \"s\"]\n\tignore = x\n\tignore = all\n", true),
        ("own, all and then none", "[submodule \"s\"]\n\tignore = all\n\tignore = none\n", false),
        ("own, in capitals", "[SUBMODULE \"s\"]\n\tIGNORE = all\n", true),
        ("the name in capitals", "[submodule \"S\"]\n\tignore = all\n", false),
        (
            "a name that no submodule has",
            "[submodule \"x\"]\n\tignore = nonsense\n[submodule \"sub\"]\n\tignore\n",
            false,
        ),
    ] {
        assert_eq!(differs(rows(what, text, &plain, &[])), hides, "{what}");
    }
    for (what, modules, hides) in [
        ("an empty value", declared(|_| "\tignore =\n".into()), false),
        ("all and then nonsense", declared(|_| "\tignore = all\n\tignore = x\n".into()), true),
        ("all and then none", declared(|_| "\tignore = all\n\tignore = none\n".into()), false),
        (
            "the later section says none",
            declared(|_| "\tignore = all\n".into()) + "[submodule \"z\"]\n\tpath = sub\n\tignore = none\n",
            true,
        ),
        ("the later section says all", plain.clone() + "[submodule \"z\"]\n\tpath = sub\n\tignore = all\n", true),
        (
            "only the old path of a moved one",
            declared(|name| if name == "m" { "\tignore = all\n".into() } else { String::new() }),
            true,
        ),
        (
            "only the new path of a moved one",
            declared(|name| if name == "n" { "\tignore = all\n".into() } else { String::new() }),
            true,
        ),
        ("no section", String::new(), false),
    ] {
        assert_eq!(differs(rows(what, "", &modules, &[])), hides, "{what}");
    }
    // a name that is not declared has no rule of its own
    assert!(!differs(rows("no section, and a rule by name", "[submodule \"s\"]\n\tignore = all\n", "", &[])));
    assert!(differs(rows("no section, and the general rule", "[diff]\n\tignoreSubmodules = all\n", "", &[])));
    // what stops Git in the file stops this read, and only where a submodule is among the changes
    for (what, modules) in [
        ("ignore without a value", declared(|_| "\tignore\n".into())),
        ("a file that is no configuration", "[submodule \"s\n".to_string()),
        ("a command", declared(|_| "\tupdate = !x\n".into())),
    ] {
        assert_eq!(rows(what, "", &modules, &[]), None, "{what}");
        assert!(native().commit_files(&location(dir), &made.commits[1].1, None).is_ok(), "{what}");
    }
}

/// Which `.gitmodules` is read: the one on the disk, else that of the index, else that of HEAD.
#[test]
fn the_rules_come_from_the_file_that_git_reads() {
    let made = made("ignored_places");
    let dir = &made.dir;
    let file = dir.join(".gitmodules");
    let (all, plain) = (declared(|_| "\tignore = all\n".into()), declared(|_| String::new()));
    let everything = check("no .gitmodules", dir, &made.commits, &[]);
    let whole = |what: &str| check(what, dir, &made.commits, &[]) == everything;
    std::fs::write(&file, &all).unwrap();
    assert!(!whole("on the disk"));
    git_ok(dir, &["add", ".gitmodules"]);
    std::fs::remove_file(&file).unwrap();
    assert!(!whole("only in the index"));
    std::fs::write(&file, &plain).unwrap();
    assert!(whole("the disk before the index"));
    std::fs::remove_file(&file).unwrap();
    git_dated_ok(dir, T0 + 100, &["commit", "-q", "-m", "rules"]);
    git_ok(dir, &["rm", "-q", "--cached", ".gitmodules"]);
    assert!(!whole("only in HEAD"));
    std::fs::create_dir(&file).unwrap();
    assert!(whole("a folder of that name"));
    std::fs::remove_dir(&file).unwrap();
    #[cfg(unix)]
    {
        write(dir, "elsewhere", &all);
        std::os::unix::fs::symlink("elsewhere", &file).unwrap();
        assert!(!whole("a link to a file"));
        std::fs::remove_file(&file).unwrap();
    }
    // in conflict no name is known, and only the general rule counts
    std::fs::write(&file, &all).unwrap();
    let id = git_ok(dir, &["hash-object", "-w", ".gitmodules"]);
    let stages: String = (1..=3).map(|stage| format!("100644 {} {stage}\t.gitmodules\n", id.trim())).collect();
    common::run_input(dir, &stages, &["update-index", "--index-info"]);
    git_ok(dir, &["config", "submodule.s.ignore", "all"]);
    assert!(whole("in conflict"));
    git_ok(dir, &["config", "diff.ignoreSubmodules", "all"]);
    assert!(!whole("in conflict, with the general rule"));
    git_ok(dir, &["config", "--unset", "diff.ignoreSubmodules"]);
    gone(dir, ".gitmodules");
    assert!(!whole("after the conflict"));
    // a linked worktree has a file, an index, a HEAD, and with the extension settings of its own
    let linked = made.sb.path("linked");
    git_ok(dir, &["config", "--unset", "submodule.s.ignore"]);
    git_ok(dir, &["worktree", "add", "-q", "--detach", &linked.to_string_lossy(), &made.commits[2].1]);
    let there = |what: &str| check(what, &linked, &made.commits, &[]) == everything;
    assert!(there("a linked worktree without a rule"));
    git_ok(dir, &["config", "extensions.worktreeConfig", "true"]);
    git_ok(dir, &["config", "--worktree", "diff.ignoreSubmodules", "all"]);
    assert!(there("a rule of the main worktree alone"));
    std::fs::remove_file(&file).unwrap();
    git_ok(dir, &["config", "--worktree", "--unset", "diff.ignoreSubmodules"]);
    git_ok(&linked, &["config", "--worktree", "diff.ignoreSubmodules", "all"]);
    assert!(!there("a rule of the linked worktree alone"));
    git_ok(&linked, &["config", "--worktree", "--unset", "diff.ignoreSubmodules"]);
    std::fs::write(linked.join(".gitmodules"), &plain).unwrap();
    git_ok(&linked, &["config", "--worktree", "submodule.s.ignore", "all"]);
    assert!(!there("a rule by name of the linked worktree alone"));
    // a bare repository
    let bare = made.sb.path("bare.git");
    git_ok(&made.sb.root, &["clone", "-q", "--bare", &dir.to_string_lossy(), &bare.to_string_lossy()]);
    git_ok(&bare, &["config", "submodule.s.ignore", "nonsense"]);
    assert_eq!(check("a bare repository", &bare, &made.commits, &[]), everything);
    git_ok(&bare, &["config", "diff.ignoreSubmodules", "all"]);
    assert_ne!(check("a bare repository, the general rule", &bare, &made.commits, &[]), everything);
}

/// A stash lists the submodule that Git's own list leaves out, and says so: one that holds nothing else is not empty.
#[test]
fn a_stash_shows_the_submodule_that_git_hides() {
    let made = made("ignored_stash");
    let dir = &made.dir;
    let (head, tree) = (head_id(dir), |dir: &Path| git_ok(dir, &["write-tree"]).trim().to_string());
    let stash = |change: &dyn Fn()| {
        change();
        let kept = tree(dir);
        let index = git_dated_ok(dir, T0, &["commit-tree", "-p", &head, "-m", "index on main", &kept]);
        let both = ["commit-tree", "-p", &head, "-p", index.trim(), "-m", "WIP on main", &kept];
        let made = git_dated_ok(dir, T0, &both);
        git_ok(dir, &["stash", "store", "-m", "made", made.trim()]);
        git_ok(dir, &["read-tree", "HEAD"]);
    };
    stash(&|| pointer(dir, "sub", TWO));
    stash(&|| {
        pointer(dir, "sub", TWO);
        gone(dir, "new/place");
        pointer(dir, "old/place", TWO);
        write(dir, "a.txt", "changed\n");
        git_ok(dir, &["add", "a.txt"]);
    });
    git_ok(dir, &["read-tree", "HEAD"]);
    let (git, at) = (native(), location(dir));
    let shown = |number: usize, more: &[&str]| {
        let name = format!("stash@{{{number}}}");
        said(&git_try(dir, &[&["stash", "show", "--name-status", "-M", &name][..], more].concat())).unwrap()
    };
    let stashes = git.stashes(&at).unwrap();
    assert_eq!(stashes.len(), 2);
    for rule in ["", "\tignore = all\n", "\tignore = dirty\n"] {
        std::fs::write(dir.join(".gitmodules"), declared(|_| rule.to_string())).unwrap();
        for stash in &stashes {
            let files = git.stash_changes(&at, stash).unwrap();
            let as_line = |file: &StashFile| {
                lines(&[CommitFile { path: file.path.clone(), old_path: file.old_path.clone(), code: file.code }])
                    .remove(0)
            };
            let whole: Vec<String> = files.iter().map(as_line).collect();
            assert_eq!(whole, shown(stash.index, &["--ignore-submodules=none"]), "{rule}");
            let seen: Vec<String> = files.iter().filter(|file| !file.hidden_by_git).map(as_line).collect();
            assert_eq!(seen, shown(stash.index, &[]), "{rule}");
            assert!(files.iter().all(|file| file.is_submodule == (file.path != "a.txt")));
            for file in &files {
                let text = git.patch(&at, &Git::stash_diff_request(&at, stash, file)).unwrap();
                assert!(!text.is_empty(), "{rule}: {}", file.path);
            }
        }
    }
    // a word that stops Git is an error and no empty list
    git_ok(dir, &["config", "diff.ignoreSubmodules", "nonsense"]);
    let error = git.stash_changes(&at, &stashes[0]).unwrap_err().to_string();
    assert!(error.contains("diff.ignoreSubmodules") && error.contains("nonsense"), "{error}");
}

/// The text of a submodule's change in the working folder, staged and in a commit, with every word in each place.
#[test]
fn the_text_of_a_submodules_change_is_gits() {
    allow_folders();
    let sb = Sandbox::new("ignored_text");
    let lib = sb.path("lib");
    repository(&lib);
    for text in ["1\n", "2\n"] {
        write(&lib, "t.txt", text);
        git_ok(&lib, &["add", "t.txt"]);
        git_dated_ok(&lib, T0, &["commit", "-q", "-m", text.trim()]);
    }
    let oracle = Git::with_environment(common::git_executable(), base_variables());
    oracle.set_read_options(ReadOptions { patch: ReadRoute::Command, ..ReadOptions::default() });
    let ours = native();
    for state in ["moved", "modified", "untracked", "moved modified", "moved untracked", "moved staged modified"] {
        let dir = sb.path(&state.replace(' ', "_"));
        repository(&dir);
        git_ok(&dir, &["submodule", "add", "-q", "--name", "s", &lib.to_string_lossy().replace('\\', "/"), "sub"]);
        git_dated_ok(&dir, T0, &["commit", "-q", "-m", "a submodule"]);
        let inside = dir.join("sub");
        if state.contains("moved") {
            git_ok(&inside, &["checkout", "-q", "HEAD~1"]);
        }
        if state.contains("staged") {
            git_ok(&dir, &["add", "sub"]);
        }
        if state.contains("modified") {
            write(&inside, "t.txt", "9\n");
        }
        if state.contains("untracked") {
            write(&inside, "u.txt", "9\n");
        }
        let at = location(&dir);
        let request = |kind: DiffKind| DiffRequest {
            directory: dir.clone(),
            path: "sub".into(),
            old_path: None,
            kind,
            commit: (kind == DiffKind::Commit).then(|| head_id(&dir)),
            parent: None,
            ignore_whitespace: false,
            full_context: false,
        };
        let without_a_rule: Vec<Vec<PatchLine>> = [DiffKind::Worktree, DiffKind::Index, DiffKind::Commit]
            .map(|kind| oracle.patch(&at, &request(kind)).unwrap())
            .into();
        let (config, modules) = (git_dir(&dir).join("config"), dir.join(".gitmodules"));
        let (config_text, modules_text) =
            (std::fs::read_to_string(&config).unwrap(), std::fs::read_to_string(&modules).unwrap());
        for (file, before, section) in [
            (&modules, &modules_text, "submodule \"s\"]\n\tignore"),
            (&config, &config_text, "submodule \"s\"]\n\tignore"),
            (&config, &config_text, "diff]\n\tignoreSubmodules"),
        ] {
            for word in ["all", "dirty", "untracked", "none"] {
                std::fs::write(file, format!("{before}[{section} = {word}\n")).unwrap();
                for (kind, plain) in
                    [DiffKind::Worktree, DiffKind::Index, DiffKind::Commit].into_iter().zip(&without_a_rule)
                {
                    let what = format!("{state}, {section} = {word}, {kind:?}");
                    let theirs = oracle.patch(&at, &request(kind)).unwrap();
                    // (Git prints nothing with `all`; the row is in our lists, so it has the text it has without a rule)
                    let wanted = if word == "all" { plain } else { &theirs };
                    assert_eq!(&ours.patch(&at, &request(kind)).unwrap(), wanted, "{what}");
                    assert!(word != "all" || kind == DiffKind::Commit || theirs.is_empty(), "{what}");
                }
            }
            std::fs::write(file, before).unwrap();
        }
    }
}
