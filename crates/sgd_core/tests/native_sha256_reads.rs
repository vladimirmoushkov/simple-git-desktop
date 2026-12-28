//! The built-in engine reads a repository with SHA-256 object names, and one with its references in a reftable, as Git
//! does. Every read runs with the engine and with the same request answered by a Git program, on the standard fixture in
//! all four formats; the two answers must be equal, and an engine that declines counts as a difference.

mod common;
#[path = "common/formats.rs"]
mod formats;

use common::{oracle, run, run_input};
use formats::{Fixture, Kind};
use sgd_core::*;
use std::fmt::Debug;
use std::path::{Path, PathBuf};

const KINDS: [Kind; 4] = Kind::ALL;

/// The engine's answers that Git did not give.
struct Twins {
    ours: Git,
    context: String,
    compared: usize,
    wrong: Vec<String>,
}

impl Twins {
    fn new(context: impl Into<String>) -> Twins {
        Twins { ours: common::native([]), context: context.into(), compared: 0, wrong: Vec::new() }
    }

    /// The engine's answer against the one made from Git's.
    fn ask<T: Debug>(&mut self, what: impl AsRef<str>, read: impl Fn(&Git) -> anyhow::Result<T>, gits: T) {
        match read(&self.ours) {
            Ok(ours) => self.equal(what, format!("{ours:#?}"), format!("{gits:#?}")),
            Err(error) => self.wrong.push(format!("{}, {}: ours {error:#}", self.context, what.as_ref())),
        }
    }

    fn equal(&mut self, what: impl AsRef<str>, ours: String, theirs: String) {
        self.compared += 1;
        if ours != theirs {
            let line = ours.lines().zip(theirs.lines()).find(|(a, b)| a != b).unwrap_or(("(the length)", ""));
            self.wrong.push(format!("{}, {}: ours {} | Git's {}", self.context, what.as_ref(), line.0, line.1));
        }
    }

    fn finish(self, at_least: usize) {
        assert!(self.wrong.is_empty(), "{} differ:\n{}", self.wrong.len(), self.wrong.join("\n"));
        assert!(self.compared >= at_least, "{}: only {} answers were compared", self.context, self.compared);
    }
}

fn place(checkout: &Path) -> RepositoryLocation {
    common::native([]).open(checkout).unwrap()
}

fn id(checkout: &Path, revision: &str) -> String {
    run(checkout, &["rev-parse", "--verify", revision]).trim().to_string()
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(String::from).collect()
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names
}

fn request(place: &RepositoryLocation, kind: DiffKind, path: &str) -> DiffRequest {
    DiffRequest {
        directory: place.worktree_path.clone().unwrap(),
        path: path.to_string(),
        old_path: None,
        kind,
        commit: None,
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    }
}

type Store = (&'static str, fn(&Path));

/// How the objects are stored: what the fixture has (one pack and some loose ones) and the other ways Git reads.
const STORES: [Store; 5] = [
    ("as made", |_| {}),
    ("a commit-graph", |repo| drop(run(repo, &["commit-graph", "write", "--reachable"]))),
    ("a commit-graph without the newest commits", |repo| {
        run_input(repo, &format!("{}\n", id(repo, "main~2")), &["commit-graph", "write", "--stdin-commits", "--split"]);
    }),
    ("two packs and a multi-pack-index", |repo| {
        run(repo, &["repack", "--quiet", "-d", "--no-write-bitmap-index"]);
        run(repo, &["multi-pack-index", "write"]);
    }),
    ("loose objects", |repo| {
        for (name, folder) in packs(repo) {
            let away = folder.join(name.replace(".pack", ".moved"));
            std::fs::rename(folder.join(&name), &away).unwrap();
            std::fs::remove_file(folder.join(name.replace(".pack", ".idx"))).unwrap();
            let done = common::command()
                .current_dir(repo)
                .args(["unpack-objects", "-q"])
                .stdin(std::fs::File::open(&away).unwrap())
                .status()
                .unwrap();
            assert!(done.success());
        }
    }),
];

fn packs(repo: &Path) -> Vec<(String, PathBuf)> {
    let folder = place(repo).common_directory.join("objects").join("pack");
    let names = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let found: Vec<_> = names.filter(|name| name.ends_with(".pack")).map(|name| (name, folder.clone())).collect();
    assert!(!found.is_empty());
    found
}

#[test]
fn the_history_is_gits_however_the_objects_are_stored() {
    for kind in KINDS {
        for (store, arrange) in STORES {
            let fixture = formats::make(kind, "reads_history");
            let repo = &fixture.repo;
            arrange(repo);
            let at = place(repo);
            let mut twins = Twins::new(format!("{kind:?}, {store}"));
            let cancel = Cancel::new();
            let mut lacked = 0;
            for branch in ["main", "side", "feature/größe", "odd-names", "picked"] {
                let tip = id(repo, &format!("refs/heads/{branch}"));
                for (page, size) in [(0, 50), (0, 3), (1, 3), (2, 3), (3, 3)] {
                    let gits = oracle::page(repo, &[&tip], page, size);
                    assert!(page > 0 || !gits.items.is_empty(), "{branch} has commits");
                    let read = |git: &Git| git.history_page(&at, &tip, page, size);
                    twins.ask(format!("{branch}, page {page} of {size}"), read, gits);
                }
                let ours = twins.ours.history_page(&at, &tip, 0, 50).map(|page| page.items).unwrap_or_default();
                twins.equal(
                    format!("the ids of {branch}"),
                    format!("{:#?}", ours.iter().map(|commit| commit.id.clone()).collect::<Vec<_>>()),
                    format!("{:#?}", lines(&run(repo, &["rev-list", &tip]))),
                );
                // History-search patterns from the engine (history_arguments): to be written out at the removal.
                let words = common::git().history_arguments(&at, &tip, Some("file")).expect("the search");
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                let search = |git: &Git| git.history_search_page(&at, &tip, "file", 0, 50);
                twins.ask(format!("search in {branch}"), search, oracle::page(repo, &words, 0, 50));
                let count = oracle::count(repo, &[&tip]).expect("a branch") as u64;
                twins.ask(format!("commits of {branch}"), |git| git.count_commits(&at, &tip), count);
                let lacking = oracle::missing(repo, Some(&id(repo, "main")), &tip);
                lacked += lacking.len();
                twins.ask(
                    format!("what main lacks of {branch}"),
                    |git| {
                        let found = git.list_missing_commits(&at, Some(&id(repo, "main")), &tip, &cancel)?;
                        Ok((sorted(found.missing.into_iter().collect()), found.complete))
                    },
                    (lacking.into_iter().collect(), true),
                );
                for local_only in [false, true] {
                    let mut args = vec!["--max-count=1", tip.as_str()];
                    if local_only {
                        args.extend(["--not", "--remotes"]);
                    }
                    let read = |git: &Git| git.read_pending_tip(&at, &tip, local_only, &cancel);
                    let gits = oracle::log(repo, &args).expect("log").pop();
                    assert!(local_only || gits.is_some(), "{branch} has a tip");
                    twins.ask(format!("pending tip of {branch}, {local_only}"), read, gits);
                }
            }
            assert!(lacked > 0, "main lacks nothing of any branch");
            let main = [id(repo, "main"), id(repo, "main~1"), id(repo, "side")];
            let messages = oracle::messages(repo, &main).expect("the messages");
            twins.ask("messages", |git| git.read_messages(&at, &main, &cancel), messages);
            assert!(oracle::outgoing(repo, 50).count > 0, "main has nothing to push");
            for limit in [2, 50] {
                let gits = oracle::incoming(repo, limit);
                twins.ask(format!("incoming, {limit}"), |git| git.list_incoming_commits(&at, limit), gits);
                let gits = oracle::outgoing(repo, limit);
                twins.ask(format!("outgoing, {limit}"), |git| git.list_outgoing_commits(&at, limit), gits);
                // (without an upstream of its own: what no remote has)
                let gits = GitCommitRange { upstream: None, ..oracle::unpublished(repo, limit) };
                twins.ask(format!("unpublished, {limit}"), |git| git.list_unpublished_commits(&at, limit), gits);
                let gits = std::sync::Arc::new(oracle::unpushed(repo, limit));
                twins.ask(format!("not pushed, {limit}"), |git| git.list_unpushed_commits(&at, limit), gits);
            }
            twins.finish(60);
        }
    }
}

/// Every changed file of every commit, in every length of the ids Git can be asked for.
#[test]
fn the_files_and_patches_of_a_commit_are_gits() {
    for kind in KINDS {
        for abbreviation in ["", "4", "7", "12", "40", "64", "no", "auto"] {
            let fixture = formats::make(kind, "reads_commit");
            let repo = &fixture.repo;
            if abbreviation == "64" && !kind.is_sha256() {
                continue; // Git does not start with a length beyond the id's
            }
            if !abbreviation.is_empty() {
                run(repo, &["config", "core.abbrev", abbreviation]);
            }
            let at = place(repo);
            let mut twins = Twins::new(format!("{kind:?}, core.abbrev '{abbreviation}'"));
            for commit in lines(&run(repo, &["rev-list", "--branches"])) {
                let parents = run(repo, &["rev-parse", &format!("{commit}^@")]);
                let mut parents: Vec<Option<String>> = parents.lines().map(|parent| Some(parent.to_string())).collect();
                if parents.is_empty() {
                    parents.push(None);
                }
                for parent in parents {
                    let read = |git: &Git| git.commit_files(&at, &commit, parent.as_deref());
                    let files = oracle::commit_files(repo, &commit, parent.as_deref()).expect("Git's files");
                    twins.ask(format!("files of {commit}"), read, files.clone());
                    for file in files {
                        let request = DiffRequest {
                            old_path: file.old_path.clone(),
                            commit: Some(commit.clone()),
                            parent: parent.clone(),
                            ..request(&at, DiffKind::Commit, &file.path)
                        };
                        patches(&mut twins, &at, &request);
                    }
                }
            }
            twins.finish(60);
        }
    }
}

/// The patch as shown, as exported, and the text of its two sides.
fn patches(twins: &mut Twins, at: &RepositoryLocation, request: &DiffRequest) {
    let what = format!("{:?} {} {:?}", request.kind, request.path, request.commit);
    let gits = oracle::patch(request).expect("Git's patch");
    twins.ask(format!("patch: {what}"), |git| git.patch(at, request), gits);
    let exported = oracle::diff(request, false).expect("Git's patch");
    twins.ask(
        format!("exported: {what}"),
        |git| {
            let mut text = Vec::new();
            git.export_patch(at, request, &mut text, None)?;
            Ok(String::from_utf8_lossy(&text).into_owned())
        },
        String::from_utf8_lossy(&exported).into_owned(),
    );
    for new_side in [false, true] {
        let gits = side_of_git(request, new_side);
        twins.ask(format!("side {new_side}: {what}"), |git| git.side_text(at, request, new_side), gits);
    }
}

/// The text of one side: the file of the working folder, else the blob Git names; None where there is none or it is
/// no text.
fn side_of_git(request: &DiffRequest, new_side: bool) -> Option<String> {
    let path = request.old_path.as_deref().filter(|_| !new_side).unwrap_or(&request.path);
    let bytes = match (request.kind, new_side) {
        (DiffKind::Worktree | DiffKind::Untracked | DiffKind::Conflict, true) => {
            std::fs::read(request.directory.join(path)).ok()
        }
        (kind, _) => {
            let revision = match kind {
                DiffKind::Untracked => None,
                DiffKind::Worktree => Some(""),
                DiffKind::Index => Some(if new_side { "" } else { "HEAD" }),
                DiffKind::Conflict => Some("HEAD"),
                DiffKind::Commit => if new_side { &request.commit } else { &request.parent }.as_deref(),
            };
            revision.and_then(|at| oracle::blob(&request.directory, &format!("{at}:{path}"), 2 * 1024 * 1024))
        }
    };
    bytes.and_then(|bytes| oracle::text(&bytes))
}

/// Six thousand objects and names of four digits: many ids need a longer one to be told apart, in each kind of store.
#[test]
fn a_short_id_is_as_long_as_git_makes_it() {
    for kind in KINDS {
        for (store, arrange) in STORES {
            if store.contains("commit-graph") {
                continue;
            }
            let mut stream = String::new();
            for commit in 0..60u64 {
                stream.push_str(&format!(
                    "commit refs/heads/main\ncommitter A <a@example.com> {} +0000\ndata 1\n.\n",
                    1_600_000_000 + commit
                ));
                let text = format!("the text of commit {commit}\n");
                stream.push_str(&format!("M 100644 inline file.txt\ndata {}\n{text}\n", text.len()));
                for other in 0..100 {
                    let text = format!("{commit} {other}\n");
                    stream.push_str(&format!("M 100644 inline many/{other}.txt\ndata {}\n{text}\n", text.len()));
                }
            }
            stream.push_str("done\n");
            let fixture = formats::import(kind, "reads_short", &stream);
            let repo = &fixture.repo;
            run(repo, &["config", "core.abbrev", "4"]);
            arrange(repo);
            let at = place(repo);
            let mut twins = Twins::new(format!("{kind:?}, {store}"));
            let mut longer = 0;
            for commit in lines(&run(repo, &["rev-list", "--max-count=59", "main"])) {
                let request = DiffRequest {
                    commit: Some(commit.clone()),
                    parent: Some(id(repo, &format!("{commit}^"))),
                    ..request(&at, DiffKind::Commit, "file.txt")
                };
                let text = oracle::patch(&request).unwrap();
                let line = text.iter().find(|line| line.text.starts_with("index ")).unwrap();
                longer += usize::from(line.text.len() > "index 1234..1234 100644".len());
                twins.ask(&line.text, |git| git.patch(&at, &request), text.clone());
            }
            assert!(longer > 3, "hardly an id of the fixture needs more than four digits");
            twins.finish(59);
        }
    }
}

fn status_of(twins: &mut Twins, at: &RepositoryLocation, what: &str) {
    let rows = |status: RepositoryStatus| RepositoryStatus { notes: Vec::new(), ..status };
    let gits = oracle::workspace_status(at.worktree_path.as_deref().unwrap()).expect("Git's status");
    twins.ask(format!("status: {what}"), |git| git.status(at).map(rows), rows(gits));
}

#[test]
fn the_status_is_gits() {
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_status");
        let repo = &fixture.repo;
        let sandbox = &fixture.sandbox;
        let at = place(repo);
        let mut twins = Twins::new(format!("{kind:?}"));
        for checkout in fixture.checkouts() {
            status_of(&mut twins, &place(checkout), &checkout.file_name().unwrap().to_string_lossy());
        }
        for (kind, path) in [
            (DiffKind::Worktree, "src/code.txt"),
            (DiffKind::Worktree, "docs/größe.txt"),
            (DiffKind::Index, "notes.txt"),
            (DiffKind::Untracked, "new file ü.txt"),
        ] {
            patches(&mut twins, &at, &request(&at, kind, path));
        }
        let stopped = place(&fixture.stopped);
        let conflict = request(&stopped, DiffKind::Conflict, "shared.txt");
        let gits = oracle::patch(&conflict).expect("Git's patch");
        assert!(!gits.is_empty(), "the conflict shows nothing");
        twins.ask("conflict", |git| git.patch(&stopped, &conflict), gits);

        run(repo, &["mv", "data.bin", "moved.bin"]);
        sandbox.write(repo, "added.txt", "a file\n");
        run(repo, &["add", "added.txt"]);
        run(repo, &["update-index", "--chmod=+x", "shared.txt"]);
        status_of(&mut twins, &at, "renamed, added, mode");
        let mut renamed = request(&at, DiffKind::Index, "moved.bin");
        renamed.old_path = Some("data.bin".to_string());
        patches(&mut twins, &at, &renamed);
        patches(&mut twins, &at, &request(&at, DiffKind::Index, "added.txt"));
        patches(&mut twins, &at, &request(&at, DiffKind::Index, "shared.txt"));

        // the same size in the same moment: only the content tells the change
        for round in 0..5 {
            let side = &fixture.side;
            sandbox.write(side, "side.txt", &format!("{round}abc\n"));
            run(side, &["add", "side.txt"]);
            sandbox.write(side, "side.txt", &format!("{round}xyz\n"));
            status_of(&mut twins, &place(side), "a racy entry");
        }

        // read again from a journal
        let journal = |since, now, paths| WatchJournal { since, now, paths };
        let first = twins.ours.status_since(&at, &journal(u64::MAX, 0, None)).map(drop);
        assert!(first.is_ok(), "{kind:?}: {first:?}");
        sandbox.write(repo, "src/code.txt", "all of it\n");
        let ours = twins.ours.status_since(&at, &journal(0, 1, Some(vec!["src/code.txt".to_string()]))).unwrap();
        assert_eq!(twins.ours.last_route("status"), Some("incremental"), "{kind:?}");
        let theirs = oracle::workspace_status(repo).unwrap();
        twins.equal("from a journal", format!("{:#?}", ours.changes), format!("{:#?}", theirs.changes));

        run(&fixture.detached, &["sparse-checkout", "set", "--no-cone", "/src/"]);
        status_of(&mut twins, &place(&fixture.detached), "a sparse checkout");
        let empty = sandbox.path(&["empty"]);
        formats::init(kind, &empty, &[]);
        status_of(&mut twins, &place(&empty), "no commit, no index");
        sandbox.write(&empty, "one.txt", "one\n");
        run(&empty, &["add", "one.txt"]);
        status_of(&mut twins, &place(&empty), "no commit");
        patches(&mut twins, &place(&empty), &request(&place(&empty), DiffKind::Index, "one.txt"));
        twins.finish(40);

        // a sparse index is refused with either format
        run(&fixture.side, &["sparse-checkout", "set", "--cone", "--sparse-index", "src"]);
        let refused = common::native([]).status(&place(&fixture.side)).expect_err("a sparse index");
        assert!(unsupported(&refused).is_some_and(|r| r.requirement.contains("sparse index")), "{refused:#}");
    }
}

#[test]
fn branches_worktrees_stashes_and_logs_are_gits() {
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_lists");
        let mut twins = Twins::new(format!("{kind:?}"));
        let mut picks = 0;
        for checkout in fixture.checkouts() {
            let at = place(checkout);
            let name = checkout.file_name().unwrap().to_string_lossy().into_owned();
            let branches = oracle::branches(checkout);
            assert!(!branches.is_empty(), "Git lists no branch");
            twins.ask(format!("branches, {name}"), |git| git.branches(&at), branches.clone());
            let worktrees = oracle::worktrees(checkout);
            twins.ask(format!("worktrees, {name}"), |git| git.worktrees(&at), worktrees.clone());
            twins.ask(format!("branch tips, {name}"), |git| git.list_branch_tips(&at), oracle::branch_tips(checkout));
            twins.ask(format!("the tip, {name}"), |git| git.resolve_tip(&at), oracle::id(checkout, "HEAD"));
            twins.ask(format!("sync tips, {name}"), |git| git.read_sync_tips(&at), oracle::sync_tips(checkout));
            let pick = oracle::cherry_pick(checkout).map(|pick| {
                let origin = pick.record_origin;
                (pick.pick_head, pick.current, pick.remaining, pick.applied, pick.original_head, origin)
            });
            picks += usize::from(pick.is_some());
            let read = |git: &Git| {
                Ok(git.read_cherry_pick_state(&at)?.map(|pick| {
                    let origin = pick.record_origin;
                    (pick.pick_head, pick.current, pick.remaining, pick.applied, pick.original_head, origin)
                }))
            };
            twins.ask(format!("cherry-pick, {name}"), read, pick);
            let inventory = (branches, worktrees, oracle::remote_names(checkout));
            let read = |git: &Git| {
                let found = git.read_inventory(&at, None)?;
                Ok((found.branches.to_vec(), found.worktrees.to_vec(), found.remotes.to_vec()))
            };
            twins.ask(format!("inventory, {name}"), read, inventory);
        }
        assert_eq!(picks, 1, "one checkout has a cherry-pick that stopped");
        let at = place(&fixture.repo);
        let listed = oracle::stashes(&fixture.repo);
        assert_eq!(listed.len(), 2);
        let listed: Vec<_> = listed
            .into_iter()
            .map(|(id, subject, created)| {
                let parents = oracle::log(&fixture.repo, &["--no-walk", &id]).expect("log").remove(0).parents;
                (id, subject, created, parents)
            })
            .collect();
        let read = |git: &Git| {
            let found = git.stashes(&at)?;
            Ok(found.into_iter().map(|one| (one.id, one.subject, one.created, one.parents)).collect::<Vec<_>>())
        };
        twins.ask("the stashes", read, listed);
        for stash in &twins.ours.stashes(&at).unwrap() {
            let base = &stash.parents[0];
            let mut files: Vec<StashFile> = oracle::commit_files(&fixture.repo, &stash.id, Some(base))
                .expect("Git's files")
                .into_iter()
                .map(|file| StashFile {
                    path: file.path,
                    old_path: file.old_path,
                    code: file.code,
                    is_untracked: false,
                    is_submodule: false,
                    hidden_by_git: false,
                })
                .collect();
            if let Some(untracked) = stash.parents.get(2) {
                let added = oracle::commit_files(&fixture.repo, untracked, None).expect("Git's files");
                files.extend(added.into_iter().map(|file| StashFile {
                    path: file.path,
                    old_path: None,
                    code: 'A',
                    is_untracked: true,
                    is_submodule: false,
                    hidden_by_git: false,
                }));
            }
            assert!(!files.is_empty());
            twins.ask(
                format!("the files of stash {}", stash.index),
                |git| git.stash_changes(&at, stash),
                files.clone(),
            );
            for file in files {
                patches(&mut twins, &at, &Git::stash_diff_request(&at, stash, &file));
            }
        }
        // (the details are read in-process by either engine: Git's own words are the twin)
        run(&fixture.repo, &["branch", "--quiet", "--set-upstream-to=origin/main", "feature/größe"]);
        run(&fixture.repo, &["branch", "--quiet", "--set-upstream-to=main", "side"]);
        let details = twins.ours.read_branch_details(&at, &Cancel::new()).unwrap();
        let mut different = std::collections::BTreeSet::new();
        for (branch, upstream) in [("main", "origin/main"), ("feature/größe", "origin/main"), ("side", "main")] {
            let ours = details.tracking.get(branch).unwrap_or_else(|| panic!("{kind:?}: no details of {branch}"));
            let range = format!("refs/heads/{branch}...{branch}@{{upstream}}");
            let counts = run(&fixture.repo, &["rev-list", "--left-right", "--count", &range]);
            let counts: Vec<Option<i64>> = counts.split_whitespace().map(|count| count.parse().ok()).collect();
            different.insert(counts.clone());
            twins.equal(
                format!("the details of {branch}"),
                format!("{:?}", (ours.upstream.as_str(), vec![ours.ahead, ours.behind])),
                format!("{:?}", (upstream, counts)),
            );
        }
        assert_eq!(different.len(), 3, "the branches are the same distance away");
        twins.finish(35);
    }
}

/// The submodule `library` in `repo`, its checkout two commits ahead and one behind what is recorded.
fn with_submodule(fixture: &Fixture, inner: Kind) -> SubmoduleEntry {
    let (repo, sandbox) = (&fixture.repo, &fixture.sandbox);
    let library = sandbox.path(&["library"]);
    formats::init(inner, &library, &[]);
    sandbox.write(&library, "library.txt", "one\n");
    sandbox.commit(&library, "one");
    let checkout = repo.join("library");
    run(repo, &["-c", "protocol.file.allow=always", "clone", "--quiet", library.to_str().unwrap(), "library"]);
    sandbox.write(&checkout, "library.txt", "two\n");
    let recorded = sandbox.commit(&checkout, "two");
    if inner.is_sha256() == fixture.kind.is_sha256() {
        run(repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{recorded},library")]);
        // (with `/`: a `\` in a configuration value starts an escape)
        let from = library.display().to_string().replace('\\', "/");
        let address = format!("[submodule \"library\"]\n\tpath = library\n\turl = {from}\n");
        sandbox.write(repo, ".gitmodules", &address);
    }
    run(&checkout, &["reset", "--quiet", "--hard", "HEAD~1"]);
    for text in ["three\n", "four\n"] {
        sandbox.write(&checkout, "library.txt", text);
        sandbox.commit(&checkout, text.trim());
    }
    sandbox.write(&checkout, "loose.txt", "not tracked\n");
    let head = id(&checkout, "HEAD");
    SubmoduleEntry {
        path: "library".to_string(),
        recorded,
        git_directory: Some(checkout.join(".git")),
        directory: checkout,
        head: Some(head),
        branch: Some("main".to_string()),
        stamp: None,
        linked: false,
    }
}

#[test]
fn submodules_and_repositories_of_another_format_are_read_as_git_does() {
    for (outer, inner) in KINDS.into_iter().flat_map(|outer| KINDS.map(|inner| (outer, inner))) {
        let fixture = formats::make(outer, "reads_submodules");
        let entry = with_submodule(&fixture, inner);
        let at = place(&fixture.repo);
        let mut twins = Twins::new(format!("{inner:?} in {outer:?}"));
        let cancel = Cancel::new();
        status_of(&mut twins, &at, "outside");
        status_of(&mut twins, &place(&entry.directory), "inside");
        let library = &entry.directory;
        let changes = oracle::changes_inside(library);
        assert!(changes > 0, "the untracked file is not listed");
        let checkout = entry.checkout().unwrap();
        twins.ask("changes inside", |git| git.count_changes_inside(&checkout, 10, &cancel), changes);
        let head = entry.head.clone().unwrap();
        let commits = oracle::submodule_commits(library, &entry.recorded, &head, 10);
        if !commits.from_missing {
            assert_eq!((commits.ahead, commits.behind), (2, 1));
        }
        let read = |git: &Git| git.compare_submodule_commits(library, &entry.recorded, &head, 10, &cancel);
        twins.ask("the two commits", read, commits);
        let read = |git: &Git| git.count_submodule_distance(library, &entry.recorded, &head, &cancel);
        twins.ask("the distance", read, oracle::distance(library, &entry.recorded, &head));
        // (the submodule is on a branch: nothing is lost)
        twins.ask("commits nothing keeps", |git| git.count_unreferenced_commits(&entry, &cancel), Some(0));
        // a commit the submodule does not have, with an id of the outer repository
        let other = id(&fixture.repo, "HEAD");
        let read = |git: &Git| git.compare_submodule_commits(library, &other, &head, 10, &cancel);
        twins.ask("a commit that is not there", read, oracle::submodule_commits(library, &other, &head, 10));
        let read = |git: &Git| git.count_submodule_distance(library, &other, &head, &cancel);
        twins.ask("the distance from it", read, oracle::distance(library, &other, &head));
        if inner.is_sha256() == outer.is_sha256() {
            patches(&mut twins, &at, &request(&at, DiffKind::Worktree, "library"));
            let listed = twins.ours.list_submodules(&at).expect("the submodules");
            assert_eq!(listed.len(), 1);
            assert_eq!((&listed[0].recorded, &listed[0].head), (&entry.recorded, &entry.head));
        }
        twins.finish(7);
    }
}

/// An id of the other length, or one that lost a digit, names nothing: no read answers for another object.
#[test]
fn an_id_of_another_length_is_refused() {
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_lengths");
        let at = place(&fixture.repo);
        let main = id(&fixture.repo, "main");
        let git = common::native([]);
        let other: String = main.chars().cycle().take(if kind.is_sha256() { 40 } else { 64 }).collect();
        for wrong in [other.as_str(), &main[1..]] {
            assert!(git.history_page(&at, wrong, 0, 5).is_err(), "{kind:?}: {wrong}");
            assert!(git.count_commits(&at, wrong).is_err(), "{kind:?}: {wrong}");
            assert!(git.commit_files(&at, wrong, None).is_err(), "{kind:?}: {wrong}");
            assert!(git.read_messages(&at, &[wrong.to_string()], &Cancel::new()).is_err(), "{kind:?}: {wrong}");
        }
        assert!(git.count_commits(&at, &main).is_ok(), "{kind:?}");
    }
}

/// Git's answer in one line for each record.
fn git_lines(directory: &Path, args: &[&str]) -> Vec<String> {
    run(directory, args).split(['\0', '\n']).filter(|line| !line.is_empty()).map(String::from).collect()
}

/// The unstaged change of a submodule in each state of its checkout, and what the app counts as lost with it.
#[test]
fn what_changed_in_a_submodule_is_gits() {
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_pointer");
        let sandbox = &fixture.sandbox;
        let entry = with_submodule(&fixture, kind);
        let at = place(&fixture.repo);
        let library = &entry.directory;
        let nested = library.join("nested");
        let mut twins = Twins::new(format!("{kind:?}"));
        run(library, &["reset", "--quiet", "--hard", &entry.recorded]);
        std::fs::remove_file(library.join("loose.txt")).unwrap();
        // untracked files do not count, whatever their names are
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let file = library.join(std::ffi::OsStr::from_bytes(b"not text \xff"));
            std::fs::write(&file, "1\n").unwrap();
            patches(&mut twins, &at, &request(&at, DiffKind::Worktree, "library"));
            std::fs::remove_file(&file).unwrap();
        }
        let states: [(&str, &dyn Fn()); 14] = [
            ("clean", &|| ()),
            ("an ignored file", &|| {
                std::fs::write(library.join(".git").join("info").join("exclude"), "*.log\n").unwrap();
                sandbox.write(library, "a.log", "ignored\n");
            }),
            ("an untracked file", &|| drop(sandbox.write(library, "loose/one.txt", "1\n"))),
            ("a repository in an untracked folder", &|| {
                formats::init(kind, &library.join("loose/deep/other"), &[]);
                sandbox.write(library, "loose/deep/other/two.txt", "2\n");
            }),
            ("a tracked file in an ignored folder", &|| {
                sandbox.write(library, "out/kept/a.log", "kept\n");
                sandbox.write(library, "out/b.log", "ignored\n");
                run(library, &["add", "--force", "out/kept/a.log"]);
                run(library, &["commit", "--quiet", "-m", "kept"]);
            }),
            ("it changed", &|| drop(sandbox.write(library, "out/kept/a.log", "changed\n"))),
            ("a changed file", &|| {
                run(library, &["checkout", "--quiet", "--", "out"]);
                sandbox.write(library, "library.txt", "changed\n");
            }),
            ("a staged file", &|| drop(run(library, &["add", "library.txt"]))),
            ("another commit", &|| drop(run(library, &["commit", "--quiet", "-m", "another"]))),
            ("another commit and a deleted file", &|| std::fs::remove_file(library.join("library.txt")).unwrap()),
            ("a submodule in it", &|| {
                run(library, &["checkout", "--quiet", "--", "library.txt"]);
                formats::init(kind, &nested, &[]);
                sandbox.write(&nested, "n.txt", "n\n");
                let commit = sandbox.commit(&nested, "n");
                run(library, &["update-index", "--add", "--cacheinfo", &format!("160000,{commit},nested")]);
                sandbox.write(library, ".gitmodules", "[submodule \"nested\"]\n\tpath = nested\n\turl = ./nested\n");
                run(library, &["add", ".gitmodules"]);
                run(library, &["commit", "--quiet", "-m", "nested"]);
            }),
            ("an untracked file two levels down", &|| drop(sandbox.write(&nested, "loose.txt", "1\n"))),
            ("a changed file two levels down", &|| drop(sandbox.write(&nested, "n.txt", "changed\n"))),
            ("no folder", &|| std::fs::rename(library, sandbox.path(&["away"])).unwrap()),
        ];
        for (state, change) in states {
            change();
            let pointer = request(&at, DiffKind::Worktree, "library");
            patches(&mut twins, &at, &pointer);
            if !library.exists() {
                continue;
            }
            let checkout = entry.checkout().unwrap();
            let changes = oracle::changes_inside(library);
            let any = |git: &Git| git.has_changes_inside(&checkout, &Cancel::new());
            twins.ask(format!("{state}: any change"), any, changes > 0);
            let count = |git: &Git| git.count_changes_inside(&checkout, 50, &Cancel::new());
            twins.ask(format!("{state}: changes"), count, changes.min(50));
            let listed = |folder: &Path| {
                let mut lines =
                    git_lines(folder, &["status", "--porcelain", "-z", "--untracked-files=all", "--no-renames"]);
                lines.retain(|line| folder != library || !line.ends_with(" nested"));
                lines.len()
            };
            let lost = listed(library) + if nested.exists() { listed(&nested) } else { 0 };
            twins.equal(
                format!("{state}: lost with the submodule"),
                format!("{:?}", twins.ours.count_lost_with_submodule(&at, "library").map_err(|e| e.to_string())),
                format!("{:?}", Ok::<usize, String>(lost)),
            );
        }
        // an empty folder in its place is no change
        std::fs::create_dir(library).unwrap();
        patches(&mut twins, &at, &request(&at, DiffKind::Worktree, "library"));
        // a file there is another kind of change, refused by name
        std::fs::remove_dir(library).unwrap();
        std::fs::write(library, "a file\n").unwrap();
        let refused = twins.ours.patch(&at, &request(&at, DiffKind::Worktree, "library")).expect_err("a file");
        assert!(unsupported(&refused).is_some_and(|r| r.requirement.contains("submodule")), "{refused:#}");
        twins.finish(70);
    }
}

/// The lists of submodules come from files: Git's index, configuration and `rev-parse` are the twins.
/// What is done to the submodule, and whether Git calls it dirty then.
type State<'a> = (&'a str, bool, Box<dyn Fn() + 'a>);

/// Whether a tracked file changed is told from the entries of the index: each way a file can differ from its entry, and
/// each that is no change to Git.
#[test]
fn a_submodule_is_dirty_when_git_calls_it_so() {
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_dirty");
        let sandbox = &fixture.sandbox;
        let library = with_submodule(&fixture, kind).directory;
        let at = place(&fixture.repo);
        let many: Vec<String> = (0..1200).map(|n| format!("many/{}/{n}.txt", n % 7)).collect();
        for path in &many {
            sandbox.write(&library, path, "one\n");
        }
        sandbox.write(&library, "folder/in/it.txt", "one\n");
        run(&library, &["add", "many", "folder"]);
        run(&library, &["commit", "--quiet", "-m", "many"]);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(5000);
        let age = |path: &str| {
            std::fs::OpenOptions::new().write(true).open(library.join(path)).unwrap().set_modified(old).unwrap()
        };
        let unlink = |path: &str| std::fs::remove_file(library.join(path)).unwrap();
        #[cfg(unix)]
        let mode = |bits| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(library.join("many/3/3.txt"), std::fs::Permissions::from_mode(bits)).unwrap()
        };
        #[cfg_attr(not(unix), allow(unused_mut))] // (more states follow on Unix)
        let mut states: Vec<State<'_>> = vec![
            ("nothing, all written in the second of the index", false, Box::new(|| ())),
            ("another size", true, Box::new(|| drop(sandbox.write(&library, "many/3/3.txt", "longer\n")))),
            ("the same size", true, Box::new(|| drop(sandbox.write(&library, "many/3/3.txt", "two\n")))),
            (
                "the same size, an old time",
                true,
                Box::new(|| {
                    sandbox.write(&library, "many/3/3.txt", "two\n");
                    age("many/3/3.txt");
                }),
            ),
            ("only the time", false, Box::new(|| age("many/3/3.txt"))),
            ("a file is gone", true, Box::new(|| unlink("many/3/3.txt"))),
            ("a folder is gone", true, Box::new(|| std::fs::remove_dir_all(library.join("many/3")).unwrap())),
            (
                "a folder in the place of a file",
                true,
                Box::new(|| {
                    unlink("folder/in/it.txt");
                    sandbox.write(&library, "folder/in/it.txt/a.txt", "one\n");
                }),
            ),
            (
                "a file in the place of a folder",
                true,
                Box::new(|| {
                    std::fs::remove_dir_all(library.join("folder")).unwrap();
                    sandbox.write(&library, "folder", "one\n");
                }),
            ),
            (
                "changed, but assumed unchanged",
                false,
                Box::new(|| {
                    run(&library, &["update-index", "--assume-unchanged", "many/3/3.txt"]);
                    sandbox.write(&library, "many/3/3.txt", "longer\n");
                }),
            ),
            (
                "gone, but not wanted in the checkout",
                false,
                Box::new(|| {
                    run(&library, &["update-index", "--skip-worktree", "many/3/3.txt"]);
                    unlink("many/3/3.txt");
                }),
            ),
            (
                "a file is to be added",
                true,
                Box::new(|| {
                    sandbox.write(&library, "later.txt", "later\n");
                    run(&library, &["add", "--intent-to-add", "later.txt"]);
                }),
            ),
            (
                "a staged deletion, the file is there",
                true,
                Box::new(|| {
                    run(&library, &["rm", "--quiet", "--cached", "many/3/3.txt"]);
                }),
            ),
            (
                "a staged change that was taken back in the file",
                true,
                Box::new(|| {
                    sandbox.write(&library, "many/3/3.txt", "longer\n");
                    run(&library, &["add", "many"]);
                    sandbox.write(&library, "many/3/3.txt", "one\n");
                }),
            ),
            (
                "another mode in the index",
                true,
                Box::new(|| {
                    run(&library, &["update-index", "--chmod=+x", "many/3/3.txt"]);
                }),
            ),
            (
                "more staged than is asked about one by one",
                true,
                Box::new(|| {
                    run(&library, &["rm", "--quiet", "--cached", "-r", "many"]);
                }),
            ),
        ];
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            states.push(("another mode", true, Box::new(|| mode(0o755))));
            states.push((
                "another mode, which does not count",
                false,
                Box::new(|| {
                    run(&library, &["config", "core.fileMode", "false"]);
                    mode(0o755);
                }),
            ));
            states.push((
                "a link in the place of a file",
                true,
                Box::new(|| {
                    unlink("many/3/3.txt");
                    symlink("10.txt", library.join("many/3/3.txt")).unwrap();
                }),
            ));
            states.push((
                "a link in the place of a folder",
                true,
                Box::new(|| {
                    std::fs::rename(library.join("folder"), library.join("moved")).unwrap();
                    symlink("moved", library.join("folder")).unwrap();
                }),
            ));
            states.push((
                "a tracked link",
                false,
                Box::new(|| {
                    symlink("many", library.join("link")).unwrap();
                    run(&library, &["add", "link"]);
                    run(&library, &["commit", "--quiet", "-m", "link"]);
                }),
            ));
        }
        let mut twins = Twins::new(format!("{kind:?}"));
        for (state, dirty, change) in &states {
            change();
            let pointer = request(&at, DiffKind::Worktree, "library");
            let gits = oracle::patch(&pointer).expect("Git's patch");
            twins.ask(*state, |git| git.patch(&at, &pointer), gits);
            let said = format!("{:?}", twins.ours.patch(&at, &pointer).unwrap());
            assert_eq!(said.contains("-dirty"), *dirty, "{kind:?}, {state}: {said}");
            run(&library, &["config", "core.fileMode", if cfg!(unix) { "true" } else { "false" }]);
            // (without the flags of its entries)
            std::fs::remove_file(library.join(".git").join("index")).unwrap();
            run(&library, &["read-tree", "HEAD"]);
            run(&library, &["clean", "--quiet", "--force", "-d"]);
            run(&library, &["reset", "--quiet", "--hard"]);
        }
        twins.finish(if cfg!(unix) { 21 } else { 16 });
    }
}

#[test]
fn the_lists_of_submodules_are_gits() {
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_modules");
        let entry = with_submodule(&fixture, kind);
        let (repo, sandbox) = (&fixture.repo, &fixture.sandbox);
        let at = place(repo);
        // one that is not checked out, with a branch, and a name that is not its path
        run(repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{},libs/größe", entry.recorded)]);
        let more = "[submodule \"other\"]\n\tpath = libs/größe\n\turl = ../other.git\n\tbranch = main\n";
        let text = std::fs::read_to_string(repo.join(".gitmodules")).unwrap();
        sandbox.write(repo, ".gitmodules", &format!("{text}{more}"));
        let mut twins = Twins::new(format!("{kind:?}"));
        let links = || -> Vec<(String, String)> {
            let mut links: Vec<_> = git_lines(repo, &["ls-files", "--stage", "-z"])
                .iter()
                .filter_map(|line| line.strip_prefix("160000 "))
                .map(|line| {
                    (line[line.find('\t').unwrap() + 1..].to_string(), line[..line.find(' ').unwrap()].to_string())
                })
                .collect();
            links.sort();
            links
        };
        for state in ["on a branch", "detached"] {
            if state == "detached" {
                run(&entry.directory, &["checkout", "--quiet", "--detach", "HEAD~1"]);
            }
            let theirs: Vec<_> = links()
                .into_iter()
                .map(|(path, recorded)| {
                    let inside = repo.join(&path);
                    let there = inside.join(".git").exists();
                    let head = there.then(|| id(&inside, "HEAD"));
                    let branch = there.then(|| run(&inside, &["branch", "--show-current"]).trim().to_string());
                    (path, recorded, head, branch.filter(|branch| !branch.is_empty()))
                })
                .collect();
            assert_eq!(theirs.len(), 2);
            for (what, listed) in [
                ("of the checkout", twins.ours.list_submodules(&at)),
                ("of the folder", twins.ours.list_submodules_of(repo)),
            ] {
                let ours: Vec<_> =
                    listed.unwrap().into_iter().map(|one| (one.path, one.recorded, one.head, one.branch)).collect();
                twins.equal(format!("{state}: submodules {what}"), format!("{ours:#?}"), format!("{theirs:#?}"));
            }
            let ours: Vec<_> = twins.ours.list_submodule_checkouts(&at).unwrap().into_iter().collect();
            let ours: Vec<_> = ours.into_iter().map(|one| (one.path, one.git_directory)).collect();
            let theirs: Vec<_> = theirs
                .iter()
                .filter(|one| one.2.is_some())
                .map(|one| (one.0.clone(), place(&repo.join(&one.0)).git_directory))
                .collect();
            twins.equal(format!("{state}: checked out"), format!("{ours:#?}"), format!("{theirs:#?}"));
        }
        let mut declared = Vec::new();
        for one in twins.ours.read_submodule_declarations(&at, &Cancel::new()).unwrap() {
            for (key, value) in [("path", Some(one.path)), ("url", one.url), ("branch", one.branch)] {
                declared.extend(value.map(|value| format!("submodule.{}.{key}={value}", one.name)));
            }
        }
        let theirs = git_lines(repo, &["config", "--file", ".gitmodules", "--list"]);
        twins.equal("declarations", format!("{:#?}", sorted(declared)), format!("{:#?}", sorted(theirs)));
        for folder in [&entry.directory, repo, &fixture.side] {
            // (Git names a superproject for any repository its index has a gitlink of)
            let theirs = run(folder, &["rev-parse", "--show-superproject-working-tree"]).trim().to_string();
            let ours = twins.ours.find_superproject(folder).map(|link| (link.worktree, link.path));
            // the same folder: on Windows Git writes it with `/`, and the app shows it with `\\`
            let theirs = PathBuf::from(theirs).components().collect::<PathBuf>();
            let theirs = (!theirs.as_os_str().is_empty()).then(|| (theirs, "library".to_string()));
            twins.equal(
                format!("the superproject of {}", folder.display()),
                format!("{ours:?}"),
                format!("{theirs:?}"),
            );
        }
        twins.finish(10);
    }
}

/// A wrong "yes" would hide what changed in a submodule. Git lists the rules that decide.
#[test]
fn the_content_of_submodules_is_left_out_only_without_a_rule() {
    for kind in KINDS {
        for (place_of_rule, rule) in [
            ("none", ""),
            ("config", "[diff]\n\tignoreSubmodules = dirty\n"),
            ("config", "[submodule \"library\"]\n\tignore = all\n"),
            ("config.worktree", "[submodule \"library\"]\n\tignore = none\n"),
            (".gitmodules", "\tignore = untracked\n"),
            ("an include", "[Diff]\n\tIGNORESUBMODULES = all\n"),
        ] {
            let fixture = formats::make(kind, "reads_rules");
            with_submodule(&fixture, kind);
            let repo = &fixture.repo;
            let at = place(repo);
            let append = |file: PathBuf, more: &str| {
                let text = std::fs::read_to_string(&file).unwrap_or_default();
                std::fs::write(&file, format!("{text}{more}")).unwrap();
            };
            match place_of_rule {
                "none" => {}
                "config" => append(at.common_directory.join("config"), rule),
                "config.worktree" => {
                    run(repo, &["config", "extensions.worktreeConfig", "true"]);
                    append(at.git_directory.join("config.worktree"), rule);
                }
                ".gitmodules" => append(repo.join(".gitmodules"), rule),
                _ => {
                    append(at.common_directory.join("more.cfg"), rule);
                    append(at.common_directory.join("config"), "[include]\n\tpath = more.cfg\n");
                }
            }
            let has_rule = |line: &String| {
                let line = line.to_lowercase();
                line.starts_with("diff.ignoresubmodules=")
                    || line.starts_with("submodule.") && line.contains(".ignore=")
            };
            let rules = git_lines(repo, &["config", "--includes", "--list"]).iter().any(has_rule)
                || git_lines(repo, &["config", "--file", ".gitmodules", "--list"]).iter().any(has_rule);
            assert_eq!(rules, !rule.is_empty(), "{place_of_rule}: Git does not see the rule");
            let ours = common::native([]).can_leave_submodule_content(&at);
            assert_eq!(ours, !rules, "{kind:?}, {place_of_rule}: {rule}");
        }
    }
}

#[test]
fn ignored_paths_filters_remotes_and_the_identity_are_gits() {
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_settings");
        let (repo, sandbox) = (&fixture.repo, &fixture.sandbox);
        let at = place(repo);
        let mut twins = Twins::new(format!("{kind:?}"));
        sandbox.write(repo, ".gitignore", "*.log\n!keep.log\nout/\n/src/*.tmp\n");
        std::fs::write(at.common_directory.join("info").join("exclude"), "größe*\n").unwrap();
        sandbox.write(repo, "src/tracked.log", "tracked\n");
        run(repo, &["add", "--force", "src/tracked.log"]);
        let paths = [
            "a.log",
            "src/a.log",
            "keep.log",
            "src/tracked.log",
            "src/code.txt",
            "out/",
            "out/deep/keep.log",
            "src/x.tmp",
            "x.tmp",
            "größe.bin",
            "docs/größe.txt",
            "new file ü.txt",
        ];
        let ignored = run_input(repo, &paths.join("\0"), &["check-ignore", "-z", "--stdin"]);
        let ignored: Vec<&str> = ignored.split('\0').collect();
        let theirs: Vec<_> = paths
            .iter()
            .map(|path| if ignored.contains(path) { IgnoreAnswer::Ignored } else { IgnoreAnswer::NotIgnored })
            .collect();
        assert!(theirs.contains(&IgnoreAnswer::Ignored) && theirs.contains(&IgnoreAnswer::NotIgnored));
        for (path, (ours, theirs)) in paths.iter().zip(twins.ours.paths_ignored(&at, &paths).iter().zip(&theirs)) {
            twins.equal(format!("ignored: {path}"), format!("{ours:?}"), format!("{theirs:?}"));
        }

        let rules = "*.big filter=big\n*.doc diff=doc\n*.plain diff=plain\nsrc/*.txt -diff\n";
        sandbox.write(repo, ".gitattributes", rules);
        run(repo, &["config", "filter.big.clean", "cat"]);
        run(repo, &["config", "diff.doc.textconv", "cat"]);
        for path in ["a.big", "a.doc", "a.plain", "src/code.txt", "notes.txt"] {
            sandbox.write(repo, path, "text\n");
            let gits = oracle::line_blocker(repo, path).is_some();
            assert_eq!(gits, ["a.big", "a.doc"].contains(&path), "Git's own rules of {path}");
            let read = |git: &Git| Ok(git.line_staging_blocker(&at, path)?.is_some());
            twins.ask(format!("lines of {path}"), read, gits);
        }
        for step in 0..3 {
            if step == 1 {
                run(repo, &["remote", "set-url", "origin", "https://example.invalid/team/orchard.git"]);
                run(repo, &["remote", "add", "größe", "ssh://git@example.invalid/other.git"]);
            } else if step == 2 {
                run(repo, &["config", "branch.side.remote", "größe"]);
                run(repo, &["config", "branch.side.merge", "refs/heads/side"]);
                run(repo, &["config", "user.name", "Größe"]);
                run(repo, &["config", "user.email", "g@example.invalid"]);
            }
            let names = oracle::remote_names(repo);
            assert!(!names.is_empty(), "no remote");
            twins.ask(format!("remotes {step}"), |git| git.list_remotes(&at), names);
            let identity = oracle::identity(repo);
            assert!(step < 2 || identity.as_ref().is_some_and(|who| who.name == "Größe"), "{identity:?}");
            twins.ask(format!("identity {step}"), |git| git.identity(&at), identity);
            // The app's rule (Git has no such command): an HTTPS address of the branch's remote, else of `origin`,
            // without the user and `.git`; none for a folder, which is what `origin` is at first.
            let origin = (step > 0).then(|| "https://example.invalid/team/orchard".to_string());
            for branch in [None, Some("main"), Some("side"), Some("no-such-branch")] {
                let page = match branch {
                    Some("side") if step == 2 => Some("https://example.invalid/other".to_string()),
                    _ => origin.clone(),
                };
                twins.ask(format!("page of {branch:?} {step}"), |git| git.get_remote_page(&at, branch), page);
            }
        }
        twins.finish(35);
    }
}

/// A checkout whose status is refused still opens with what Git says about HEAD, the branch and its upstream.
#[test]
fn a_refused_status_and_the_other_ways_to_ask_are_gits() {
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_refused");
        let repo = &fixture.repo;
        let at = place(repo);
        let mut twins = Twins::new(format!("{kind:?}"));
        let stamp = twins.ours.read_repository_stamp(&at);
        let found = twins.ours.try_read_inventory(&at, &stamp).expect("the inventory");
        let branches = oracle::branches(repo);
        assert!(!branches.is_empty(), "Git lists no branch");
        twins.equal(
            "the inventory in-process",
            format!("{:#?}", (found.branches.to_vec(), found.worktrees.to_vec(), found.remotes.to_vec())),
            format!("{:#?}", (branches, oracle::worktrees(repo), oracle::remote_names(repo))),
        );
        // two reads that only a Git program answers: refused, with either format
        assert!(twins.ours.status_recursive(&at).is_err());
        let mut text = Vec::new();
        assert!(twins.ours.export_diff(&request(&at, DiffKind::Index, "notes.txt"), &mut text, None).is_err());
        assert!(text.is_empty());

        run(repo, &["branch", "--quiet", "--set-upstream-to=origin/main", "side"]);
        for checkout in [&fixture.side, &fixture.stopped] {
            run(checkout, &["sparse-checkout", "set", "--cone", "--sparse-index", "src"]);
            let at = place(checkout);
            if twins.ours.status(&at).is_ok() {
                continue; // (an index with conflicts stays whole)
            }
            let theirs = oracle::workspace_status(checkout).unwrap();
            let theirs = (theirs.head, theirs.branch, theirs.upstream, theirs.ahead, theirs.behind, theirs.operation);
            let journal = WatchJournal { since: 0, now: 1, paths: Some(vec!["side.txt".to_string()]) };
            for ours in [twins.ours.status_or_refusal(&at), twins.ours.status_since_or_refusal(&at, &journal)] {
                let ours = ours.unwrap();
                assert!(ours.refused.is_some_and(|why| why.contains("sparse index")) && ours.changes.is_empty());
                let ours = (ours.head, ours.branch, ours.upstream, ours.ahead, ours.behind, ours.operation);
                twins.equal(checkout.display().to_string(), format!("{ours:?}"), format!("{theirs:?}"));
            }
        }

        let origin = fixture.sandbox.path(&["origin.git"]);
        formats::init(kind, &origin, &["--bare"]);
        run(repo, &["remote", "set-url", "origin", origin.to_str().unwrap()]);
        run(repo, &["push", "--quiet", "origin", "+main~1:refs/heads/main"]);
        // one is allowed, the other is too far from its upstream
        for (branch, allowed) in [("main", true), ("side", false)] {
            let commit = id(repo, branch);
            let gits = oracle::rewrite(repo, branch, &commit);
            assert_eq!(gits.is_some(), allowed, "{branch}");
            let read = |git: &Git| Ok(git.prepare_remote_rewrite(&at, branch, &commit, &Cancel::new()).ok());
            twins.ask(format!("a rewrite of {branch}"), read, gits);
        }
        twins.finish(5);
    }
}

/// Every Git command that changes something moves the stamp, and one that only reads does not.
#[test]
fn the_stamps_follow_gits_changes() {
    const COMMANDS: &[(&[&str], bool, bool)] = &[
        (&["status"], false, false),
        (&["log", "--oneline", "-3"], false, false),
        (&["add", "src/code.txt"], true, false),
        (&["status"], false, false),
        (&["commit", "--quiet", "-m", "one"], true, false),
        (&["commit", "--quiet", "--amend", "-m", "two"], true, false),
        (&["branch", "new"], true, false),
        (&["branch", "-m", "new", "newer"], true, false),
        (&["tag", "a-tag"], true, false),
        (&["pack-refs", "--all"], true, true), // (the packed file may hold the stash)
        (&["branch", "-D", "newer"], true, true),
        (&["stash", "push", "--quiet", "-m", "third"], true, true),
        (&["stash", "list"], false, false),
        (&["stash", "drop", "--quiet", "stash@{1}"], true, true),
        (&["stash", "pop", "--quiet"], true, true),
        (&["reset", "--quiet", "--hard"], true, false),
        (&["switch", "--quiet", "--detach"], true, false),
        (&["switch", "--quiet", "main"], true, false),
        (&["reset", "--quiet", "--soft", "HEAD~1"], true, false),
        (&["remote", "add", "more", "../more.git"], true, false),
        (&["config", "user.name", "Another"], true, false),
        (&["worktree", "add", "--quiet", "--detach", "../fifth"], true, false),
        (&["worktree", "remove", "../fifth"], true, false),
        (&["diff", "--stat"], false, false),
    ];
    for kind in KINDS {
        let fixture = formats::make(kind, "reads_stamps");
        let at = place(&fixture.repo);
        let git = common::native([]);
        // (the first status writes what it learned into the index)
        run(&fixture.repo, &["status"]);
        let mut wrong = Vec::new();
        for (args, moves, moves_stashes) in COMMANDS {
            let before = (git.read_repository_stamp(&at), git.read_stash_stamp(&at));
            std::thread::sleep(std::time::Duration::from_millis(12)); // the clock of the file system
            run(&fixture.repo, args);
            let after = (git.read_repository_stamp(&at), git.read_stash_stamp(&at));
            if (before.0 != after.0) != *moves {
                wrong.push(format!("{args:?}: the repository's stamp, {:?}", after.0.compare_to(Some(&before.0))));
            }
            // (one list for all references of a reftable: another change moves the stamp of the stashes too)
            let another = kind.is_reftable() && before.1 != after.1 && before.0 != after.0;
            if (before.1 != after.1) != *moves_stashes && !another {
                wrong.push(format!("{args:?}: the stamp of the stashes"));
            }
        }
        assert!(wrong.is_empty(), "{kind:?}:\n{}", wrong.join("\n"));
    }
}
