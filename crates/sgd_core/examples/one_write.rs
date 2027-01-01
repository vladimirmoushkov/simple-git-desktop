//! One write to one repository by the engine: a test tool for the scripts in `tools/nogit/random`, which compare it with
//! Git's over random repositories (`by_git.py` there has Git's commands) and stop it at each of its steps. Not product code.
//!
//! Reads lines from standard input, `<operation> <folder>`, and prints one line for each: `DONE`, `REFUSED` (the engine
//! declines by name) or `STOP`, with the text. The branch is `main`, the other one `side`.

use sgd_core::native_write::{self, CommitRequest};
use sgd_core::{Cancel, Change, CherryPickOptions, ConflictSide, Git, Remote, RepositoryLocation, Worktree};
use std::io::BufRead;
use std::path::Path;
use std::time::Instant;

fn id(folder: &str, name: &str) -> anyhow::Result<String> {
    Ok(git2::Repository::open(folder)?.revparse_single(name)?.peel_to_commit()?.id().to_string())
}

fn changes(git: &Git, at: &RepositoryLocation, wanted: impl Fn(&Change) -> bool) -> anyhow::Result<Vec<Change>> {
    Ok(git.status(at)?.changes.into_iter().filter(wanted).collect())
}

fn linked(git: &Git, at: &RepositoryLocation) -> anyhow::Result<Worktree> {
    git.worktrees(at)?.into_iter().nth(1).ok_or_else(|| anyhow::anyhow!("no linked worktree"))
}

/// What the person is told beside the success.
fn noticed(notices: Vec<String>) -> String {
    if notices.is_empty() { String::new() } else { format!("NOTICE {}", notices.join("\n")) }
}

fn picked(done: sgd_core::CherryPickResult) -> String {
    if done.completed() { noticed(done.notices) } else { format!("stopped {}", done.message) }
}

/// `begun`: when the operation began, for the time it took.
fn run(git: &Git, operation: &str, folder: &str, begun: &mut Instant) -> anyhow::Result<String> {
    let cancel = Cancel::new();
    let at = git.open(Path::new(folder))?;
    let options = CherryPickOptions { record_origin: false, ..Default::default() };
    let beside =
        |name: &str| Path::new(folder).with_file_name(format!("{}-{name}", folder.rsplit('/').next().unwrap()));
    let some = |mut found: Vec<Change>, which: &str| {
        match which {
            "one" => found.truncate(1),
            "last" => drop(found.drain(..found.len().max(1) - 1)),
            _ => {}
        }
        found
    };
    match operation {
        "stage-all" | "stage-one" | "stage-last" => {
            git.stage(&at, &some(changes(git, &at, Change::can_stage)?, &operation[6..]))?;
        }
        "unstage-all" | "unstage-one" | "unstage-last" => {
            git.unstage(&at, &some(changes(git, &at, Change::is_staged)?, &operation[8..]))?;
        }
        "commit" => git.commit(&at, "a message", None, None, &cancel)?,
        "undo" => drop(git.undo_commit(&at, "main", &id(folder, "HEAD")?)?),
        "squash" => {
            let commits = [id(folder, "HEAD~1")?, id(folder, "HEAD")?];
            git.squash_commits(&at, "main", &id(folder, "HEAD")?, &commits, "squashed", None)?;
        }
        "stash-push" => drop(git.stash(&at, None, false, &cancel)?),
        "stash-push-untracked" => drop(git.stash(&at, None, true, &cancel)?),
        "stash-apply" | "stash-pop" => {
            let entry = git.stashes(&at)?.remove(0);
            let done = git.apply_stash(&at, &entry, operation == "stash-pop", &cancel)?;
            anyhow::ensure!(!done.has_conflicts(), "conflicts in {}", done.conflicts.join(", "));
        }
        "stash-drop" => {
            let entry = git.stashes(&at)?.remove(0);
            git.drop_stash(&at, &entry, &cancel)?;
        }
        "branch-create" => git.create_branch(&at, "new")?,
        "branch-delete" => git.delete_branch(&at, "side")?,
        "branch-rename" => native_write::rename_branch(git, &at, "main", "renamed", &cancel)?,
        "switch" => return Ok(noticed(git.switch_noticing(&at, "side", None, &cancel)?)),
        "merge" => {
            let head = id(folder, "main")?;
            return Ok(noticed(git.merge_branch_noticing(&at, "main", &head, "side", None, &cancel)?));
        }
        "commit-merge" => {
            let request = CommitRequest { message: "joined".to_string(), default_identity: None };
            return Ok(noticed(native_write::commit(git, &at, &request, &cancel)?.notices));
        }
        "pull" => return Ok(noticed(git.pull_noticing(&at, None, &cancel, None)?)),
        "fetch" => git.fetch(&at, &cancel, None)?,
        "push" => git.push(&at, "main", Some("origin"), None)?,
        "clone" => {
            let from = format!("file://{}", beside("origin").display());
            git.clone_repository(&from, &beside("cloned"), &cancel, None)?;
        }
        "set-remote" => {
            let remote =
                Remote { name: "origin".into(), url: "https://example.invalid/x".into(), account: String::new() };
            git.save_remote(&at, &remote, false)?;
        }
        "pick" => return Ok(picked(git.cherry_pick(&at, &[id(folder, "side")?], &options, None, &cancel)?)),
        "picks" => {
            let commits = [id(folder, "side~1")?, id(folder, "side")?];
            return Ok(picked(git.cherry_pick(&at, &commits, &options, None, &cancel)?));
        }
        "pick-continue" => return Ok(picked(git.continue_cherry_pick(&at, None, &cancel)?)),
        // (as the app does it: what would be lost is shown to a person, whose answer begins the step)
        "pick-skip" | "pick-abort" => {
            let seen = git.read_cherry_pick_for_show(&at)?;
            *begun = Instant::now();
            sgd_core::native_write::worktree_writer::set_workers(std::env::var("SGD_READERS").ok().and_then(|count| count.parse().ok()));
            sgd_core::native_write::marks::start();
            if let Some(seen) = &seen {
                git.lost_with_pick(&at, seen)?;
            }
            sgd_core::native_write::worktree_writer::set_workers(None);
            eprintln!("question {:.1} | {} |", begun.elapsed().as_secs_f64() * 1000.0, sgd_core::native_write::marks::take());
            sgd_core::native_write::marks::start();
            *begun = Instant::now();
            return Ok(match (operation, &seen) {
                ("pick-skip", Some(seen)) => picked(git.skip_cherry_pick_as_seen(&at, seen, None, &cancel)?),
                ("pick-skip", None) => picked(git.skip_cherry_pick(&at, None, &cancel)?),
                (_, Some(seen)) => noticed(git.abort_cherry_pick_as_seen(&at, seen, None, &cancel)?),
                (_, None) => noticed(git.abort_cherry_pick_noticing(&at, None, &cancel)?),
            });
        }
        "merge-abort" => {
            sgd_core::native_write::worktree_writer::set_workers(std::env::var("SGD_READERS").ok().and_then(|count| count.parse().ok()));
            sgd_core::native_write::marks::start();
            let seen = git.merge_to_abort(&at)?;
            sgd_core::native_write::worktree_writer::set_workers(None);
            eprintln!("question {:.1} | {} |", begun.elapsed().as_secs_f64() * 1000.0, sgd_core::native_write::marks::take());
            sgd_core::native_write::marks::start();
            *begun = Instant::now();
            return Ok(noticed(git.abort_merge_as_seen(&at, &seen, None, &cancel)?));
        }
        "take-ours" | "take-theirs" => {
            let side = if operation == "take-ours" { ConflictSide::Ours } else { ConflictSide::Theirs };
            let path = changes(git, &at, |change| change.is_unmerged)?.remove(0).path;
            git.take_conflict_side(&at, &path, side, &cancel)?;
        }
        "worktree-add" => git.add_worktree(&at, &beside("added"), "side", None, None, &cancel)?,
        "worktree-add-new" => git.add_worktree(&at, &beside("added"), "new", Some("side"), None, &cancel)?,
        "worktree-move" => git.move_worktree(&at, &linked(git, &at)?, &beside("moved"))?,
        "worktree-remove" => git.remove_worktree(&at, &linked(git, &at)?)?,
        "submodule-add" => {
            let address = beside("library");
            return Ok(noticed(git.add_submodule(&at, &address.to_string_lossy(), "library", None, None, &cancel)?));
        }
        "submodule-initialize" => drop(git.initialize_submodules(&at, &["library".to_string()], None, &cancel)?),
        "submodule-recorded" => {
            git.check_out_recorded_submodules(&at, &["library".to_string()], None, &cancel)?;
        }
        "submodule-remove" => drop(git.remove_submodule(&at, "library", &Default::default())?),
        "submodule-sync" => git.sync_submodule_url(&at, "library")?,
        other => anyhow::bail!("no operation {other}"),
    }
    Ok(String::new())
}

fn main() {
    let variables: Vec<(String, String)> =
        std::env::vars().filter(|(name, _)| name.starts_with("GIT_") || name == "HOME" || name == "PATH").collect();
    let git = Git::native(variables);
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("a line");
        let (operation, folder) = line.split_once(' ').expect("an operation and a folder");
        let mut begun = Instant::now();
        let done = run(&git, operation, folder, &mut begun);
        let taken = begun.elapsed().as_micros();
        eprintln!("{}", sgd_core::native_write::marks::take());
        let said = match done {
            Ok(text) => format!("DONE {text}"),
            Err(error) if sgd_core::unsupported(&error).is_some() => format!("REFUSED {error:#}"),
            Err(error) => format!("STOP {error:#}"),
        };
        let said = said.replace('\n', "\\n");
        // `SGD_TIMES`: the microseconds in front, opening the repository included
        if std::env::var_os("SGD_TIMES").is_some() { println!("{taken} {said}") } else { println!("{said}") }
    }
}
