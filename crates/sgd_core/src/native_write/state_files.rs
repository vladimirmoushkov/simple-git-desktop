//! The files that show an operation as in progress, taken away when it is over. One that another program holds open (an
//! antivirus scan or an editor on Windows) stays, and the operation goes on showing although it is done: that is said, with
//! the file and what follows, and never fails what is done already.

use std::io::{Error, ErrorKind, Result};
use std::path::Path;

/// What stays, and why.
type Left = Vec<(String, Error)>;

/// `MERGE_HEAD` first: the others show nothing without it.
const OF_A_MERGE: [&str; 5] = ["MERGE_HEAD", "MERGE_MSG", "MERGE_MODE", "MERGE_RR", "MERGE_LABELS"];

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

fn clear(folder: &Path, names: &[&str]) -> Left {
    let gone =
        |name: &&str| Some((name.to_string(), retried(&folder.join(name), |path| std::fs::remove_file(path)).err()?));
    names.iter().filter_map(gone).collect()
}

/// The merge is over, by a commit or because there was nothing to join.
pub(super) fn end_merge(git_dir: &Path) -> Option<String> {
    notice("merge", clear(git_dir, &OF_A_MERGE))
}

/// The message prepared for a commit that is made by now. `operation`: `merge`, `cherry-pick`, or `commit`.
pub(super) fn end_message(git_dir: &Path, name: &str, operation: &str) -> Option<String> {
    notice(operation, clear(git_dir, &[name]))
}

/// A cherry-pick of several commits is over, and what it made stays.
pub(super) fn end_sequence(git_dir: &Path) -> Option<String> {
    let folder = git_dir.join("sequencer");
    let (shows, rest) = OF_A_SEQUENCE.split_at(2);
    let mut left = clear(&folder, shows);
    if !left.iter().any(|(name, _)| name == "todo") {
        left.extend(clear(&folder, rest));
    }
    // (one that is a link, or no folder, is not gone into)
    if left.is_empty()
        && let Err(error) = retried(&folder, |path| std::fs::remove_dir_all(path))
    {
        left.push(("sequencer".to_string(), error));
    }
    for (name, _) in &mut left {
        if name != "sequencer" {
            *name = format!("sequencer/{name}");
        }
    }
    notice("cherry-pick", left)
}

/// One sentence for all of them: the file, and what follows from it.
fn notice(operation: &str, left: Left) -> Option<String> {
    let (first, error) = left.first()?;
    let names = left.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
    let abort_goes_back = left.iter().any(|(name, _)| name == "sequencer/abort-safety");
    let follows = match first.as_str() {
        "sequencer/todo" if abort_goes_back => "so the cherry-pick still shows as in progress. Close the program that has it \
                                                open and remove the folder sequencer there yourself: Abort would take the \
                                                commits back"
            .to_string(),
        "MERGE_HEAD" | "sequencer/todo" => format!(
            "so the {operation} still shows as in progress. Close the program that has it open, then choose Abort: that only \
             ends the display, and the commits stay"
        ),
        "MERGE_MSG" | "SQUASH_MSG" => "so its text is offered for the next commit".to_string(),
        name if name.starts_with("sequencer") => {
            "so Git in a terminal starts no cherry-pick of several commits until that folder is gone".to_string()
        }
        _ => "where it does no harm".to_string(),
    };
    Some(format!(
        "The {operation} is done, but {names} could not be removed from the Git folder ({}), {follows}.",
        super::path_removal::reason(error)
    ))
}
