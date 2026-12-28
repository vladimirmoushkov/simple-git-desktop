//! The files that show an operation as in progress, taken away when it is over. One that another program holds open (an
//! antivirus scan or an editor on Windows) stays, and the operation goes on showing although it is done: that is said, with
//! the file and what follows, and never fails what is done already.

use crate::links::is_link_at;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

/// What stays, and why.
struct Stays {
    name: String,
    error: Error,
    /// A folder has the name of the file: nothing shows by it, and the next operation cannot write its own there.
    is_folder: bool,
}

type Left = Vec<Stays>;

/// The files of a cherry-pick of one commit, or of the commit where several stopped.
const OF_A_PICK: [&str; 6] = ["CHERRY_PICK_HEAD", NOTES, "MERGE_MSG", "MERGE_MODE", "MERGE_HEAD", LABELS];

/// What is over, as the sentences say it.
pub(super) const PICK: &str = "cherry-pick";
pub(super) const ABORT: &str = "abort of the cherry-pick";
pub(super) const SKIP: &str = "skip of the commit";

/// The names that the two sides and the base of a stop have, which Git 2.98.0 writes with every stop, for the markers when
/// it makes the conflict again (`git checkout -m`). Git 2.56.1 and the engine write none. The file goes with the others
/// (test `a_stop_that_is_over_leaves_the_files_that_git_leaves`).
const LABELS: &str = "MERGE_LABELS";

/// Git's notes of the conflicts of a stop, where `rerere` is on. Its next commit takes what the files hold then for the
/// resolutions and uses them without a question the next time: after an abort, HEAD's text in place of what is picked. Git
/// takes the file away with the others, whoever holds its lock (test `a_stop_with_notes_of_conflicts_leaves_none`).
const NOTES: &str = "MERGE_RR";

/// `MERGE_HEAD` first: the others show nothing without it.
const OF_A_MERGE: [&str; 5] = ["MERGE_HEAD", NOTES, "MERGE_MSG", "MERGE_MODE", LABELS];

/// `todo` first: without it nothing shows as in progress. Then `abort-safety`: without it an Abort takes HEAD for moved and
/// takes back none of the commits that were made; it needs `head`, which therefore goes only after `todo` (test `what_stays_of_a_finished_pick_is_named_and_abort_keeps_the_commits`).
const OF_A_SEQUENCE: [&str; 4] = ["todo", "abort-safety", "head", "opts"];

fn retried(path: &Path, remove: impl Fn(&Path) -> Result<()>) -> Result<()> {
    if path.symlink_metadata().is_err_and(|error| error.kind() == ErrorKind::NotFound) {
        return Ok(());
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    super::failpoint(&format!("state-file:{name}"))?;
    let started = std::time::Instant::now();
    loop {
        match remove(path) {
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Ok(()),
            Err(error)
                if super::index_txn::sharing_violation(&error)
                    && started.elapsed() < std::time::Duration::from_millis(300) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            other => return other,
        }
    }
}

/// A folder of its own: no link to one, and no junction (which the standard library calls a link too).
fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_dir())
}

/// Takes away the file or the link `path`, and never what a link leads to.
fn remove_entry(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        // (a link to a folder, or a junction, goes as a folder does, without what is behind it)
        if path.symlink_metadata().is_ok_and(|meta| meta.file_type().is_symlink_dir()) {
            return std::fs::remove_dir(path);
        }
    }
    std::fs::remove_file(path)
}

/// `folder_too`: how a folder goes that has the name of one of the files.
fn clear(folder: &Path, names: &[&str], folder_too: fn(&Path) -> Result<()>) -> Left {
    let stays = |name: &&str| {
        let path = folder.join(name);
        let error = retried(&path, |path| if is_folder(path) { folder_too(path) } else { remove_entry(path) }).err()?;
        Some(Stays { name: name.to_string(), error, is_folder: is_folder(&path) })
    };
    names.iter().filter_map(stays).collect()
}

/// Takes away the names of an earlier stop. Called before a merge, a cherry-pick or a stash that stops writes its first own
/// file, so that nothing that ends the application leaves them beside the new stop (test
/// `an_older_labels_file_is_gone_before_a_stop_is_written_down`). Whoever fails after this and puts everything back leaves
/// them out: they named the sides of something that is over. For the same reason a file that another program holds open
/// stops nothing.
pub(crate) fn forget_labels(git_dir: &Path) {
    if let Err(error) = retried(&git_dir.join(LABELS), remove_entry) {
        log::warn!("{LABELS} of an earlier stop stays: {error}");
    }
}

/// The merge is over, by a commit or because there was nothing to join.
pub(super) fn end_merge(git_dir: &Path) -> Option<String> {
    notice("merge", git_dir, clear(git_dir, &OF_A_MERGE, |path| std::fs::remove_file(path)))
}

/// The message prepared for a commit that is made by now. `operation`: `merge`, `cherry-pick`, or `commit`.
pub(super) fn end_message(git_dir: &Path, name: &str, operation: &str) -> Option<String> {
    notice(operation, git_dir, clear(git_dir, &[name], |path| std::fs::remove_file(path)))
}

/// A pick is over: committed, skipped or taken back. `what`: [`PICK`], [`SKIP`] or [`ABORT`].
pub(super) fn end_pick(git_dir: &Path, what: &str) -> Option<String> {
    // (a damaged one may be an empty folder: Git replaces that too)
    notice(what, git_dir, clear(git_dir, &OF_A_PICK, |path| std::fs::remove_dir(path)))
}

/// A cherry-pick of several commits is over: what it made stays ([`PICK`]), or was taken back ([`ABORT`]).
pub(super) fn end_sequence(git_dir: &Path, what: &str) -> Option<String> {
    notice(what, git_dir, clear_sequence(git_dir))
}

/// The folder of a cherry-pick of several commits, as a person finds it: in a linked worktree it is not below `.git`.
pub(super) fn sequencer_folder(git_dir: &Path) -> String {
    let folder: std::path::PathBuf = git_dir.join("sequencer").components().collect();
    folder.display().to_string()
}

/// Whether a link has the name of the folder of a cherry-pick of several commits: its files would be written behind it.
pub(super) fn sequence_is_a_link(git_dir: &Path) -> bool {
    is_link_at(&git_dir.join("sequencer"))
}

/// Takes away the folder of a cherry-pick that could not be written whole. What is left of it: nothing, something that shows
/// nothing, or the list, by which a cherry-pick shows as in progress.
pub(super) fn withdraw_sequence(git_dir: &Path) -> Withdrawn {
    let left = clear_sequence(git_dir);
    match left.first() {
        None => Withdrawn::Whole,
        Some(first) if first.name == "sequencer/todo" => Withdrawn::Shows,
        Some(_) => Withdrawn::Folder,
    }
}

pub(super) enum Withdrawn {
    Whole,
    Folder,
    Shows,
}

fn clear_sequence(git_dir: &Path) -> Left {
    let folder = git_dir.join("sequencer");
    // What is behind a link is not the app's: only the link goes, and nothing shows by it any more. Git 2.56.1 empties the folder
    // there of everything, says "could not remove '.git/sequencer'", fails, and leaves the link (test
    // `nothing_goes_behind_a_link_in_the_place_of_the_sequencer_folder`).
    if !is_folder(&folder) {
        let gone = if is_link_at(&folder) { retried(&folder, remove_entry) } else { Ok(()) };
        return gone
            .err()
            .map(|error| Stays { name: "sequencer".to_string(), error, is_folder: false })
            .into_iter()
            .collect();
    }
    let (shows, rest) = OF_A_SEQUENCE.split_at(2);
    // (Abort is the way out of what is damaged: a folder in the place of a file goes, with what is in it)
    let whole = |path: &Path| std::fs::remove_dir_all(path);
    let mut left = clear(&folder, shows, whole);
    if !left.iter().any(|stays| stays.name == "todo") {
        left.extend(clear(&folder, rest, whole));
    }
    if left.is_empty()
        && let Err(error) = retried(&folder, |path| std::fs::remove_dir_all(path))
    {
        left.push(Stays { name: "sequencer".to_string(), error, is_folder: false });
    }
    for stays in left.iter_mut().filter(|stays| stays.name != "sequencer") {
        stays.name = format!("sequencer/{}", stays.name);
    }
    left
}

/// One sentence for all of them: what is over, the file, and what follows from it.
fn notice(what: &str, git_dir: &Path, left: Left) -> Option<String> {
    let first = left.first()?;
    let names = left.iter().map(|stays| stays.name.as_str()).collect::<Vec<_>>().join(", ");
    // (after an abort there is nothing more to take back)
    let abort_goes_back = what != ABORT && left.iter().any(|stays| stays.name == "sequencer/abort-safety");
    let shown = if first.name == "MERGE_HEAD" { "merge" } else { PICK };
    let follows = match first.name.as_str() {
        _ if first.is_folder => {
            "so the next cherry-pick or merge stops until the folder of that name is removed".to_string()
        }
        "sequencer/todo" if abort_goes_back => format!(
            "so the cherry-pick still shows as in progress. Do not choose Abort: it would take the commits back. Close \
             the program that has the file open and delete the folder {}",
            sequencer_folder(git_dir)
        ),
        "MERGE_HEAD" | "CHERRY_PICK_HEAD" | "sequencer/todo" => format!(
            "so the {shown} still shows as in progress. Close the program that has it open, then choose Abort: that only \
             clears the display; the commits stay"
        ),
        "MERGE_MSG" | "SQUASH_MSG" => "so its text is offered for the next commit".to_string(),
        NOTES => {
            "so Git could take what the files in conflict hold later for their resolution, and use that again without \
                  a question. Close the program that has it open and run `git rerere clear` in a terminal"
                .to_string()
        }
        name if name.starts_with("sequencer") => format!(
            "so Git in a terminal cannot cherry-pick several commits until you delete the folder {}",
            sequencer_folder(git_dir)
        ),
        _ => "where it does no harm".to_string(),
    };
    Some(format!(
        "The {what} is done, but the leftover {names} could not be removed from the Git folder ({}), {follows}.",
        super::path_removal::reason(&first.error)
    ))
}
