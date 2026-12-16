//! What the first checkout of a clone did to files whose attributes say they need more than libgit2 does.
//!
//! libgit2 writes the files of a clone. It reads `.gitattributes` itself and misreads quoted patterns and `!` lines, and
//! it knows no `filter` (Git LFS, a person's own) and no `working-tree-encoding`. After the checkout this reads the
//! attributes with the engine's own reader (`ReadOrder::IndexThenFile`, as Git does while it checks out) and
//!
//! - rewrites a file that has a `text`, `eol`, `crlf` or `ident` attribute and whose bytes are not what Git writes (the
//!   shared converter, `native_convert`), so those files hold Git's bytes;
//! - leaves a file with a `filter` or a `working-tree-encoding` as it is stored (for Git LFS that is the pointer, as
//!   with `GIT_LFS_SKIP_SMUDGE`) and names it in the notice that goes with the success: how many, the first few, and for
//!   Git LFS that the content was not downloaded.
//!
//! Nothing here fails the clone. What cannot be read or written becomes a line of the notice.

use crate::Git;
use crate::native_patch::attributes::{Attributes, Git2Index, IndexFallback, ReadOrder, Sources};
use crate::native_patch::convert::Converter;
use git2::{IndexEntry, IndexTime, Repository};
use std::path::Path;

/// How many names a notice lists before it says "and N more".
const NAMED: usize = 3;

/// A file left as it is stored, and why.
struct Left {
    path: String,
    attribute: &'static str,
    value: String,
}

/// The notice lines for the checkout of `repo` (empty when nothing needs saying). Files that need Git's own conversions
/// are rewritten first.
pub(crate) fn after_checkout(git: &Git, repo: &Repository) -> Vec<String> {
    match examine(git, repo) {
        Ok(lines) => lines,
        Err(reason) => vec![format!(
            "The attributes of the files could not be checked ({reason}), so files that need a conversion may hold \
             what libgit2 wrote."
        )],
    }
}

fn examine(git: &Git, repo: &Repository) -> Result<Vec<String>, String> {
    let mut config = repo.config().map_err(|error| error.message().to_string())?;
    let snapshot = config.snapshot().map_err(|error| error.message().to_string())?;
    let converter = Converter::from_config(&snapshot).ok();
    let locations = git.standard_attribute_locations().map_err(|decline| decline.to_string())?;
    let worktree = repo.workdir().ok_or("the repository has no working folder")?.to_path_buf();
    let info = Some(repo.commondir().join("info").join("attributes"));
    let sources = Sources::new(&snapshot, locations.system, locations.xdg, info, worktree.clone(), IndexFallback::Use)
        .map_err(|decline| decline.to_string())?
        .with_order(ReadOrder::IndexThenFile);
    let attributes = Attributes::new(sources);
    let index_blobs = Git2Index(repo);
    let mut index = repo.index().map_err(|error| error.message().to_string())?;
    let entries: Vec<(String, git2::Oid, u32)> = index
        .iter()
        .filter(|entry| (entry.flags >> 12) & 3 == 0 && entry.mode & 0o170000 == 0o100000)
        .filter_map(|entry| Some((String::from_utf8(entry.path.clone()).ok()?, entry.id, entry.mode)))
        .collect();
    let mut left: Vec<Left> = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    let mut rewritten = false;
    for (path, id, _mode) in entries {
        let resolved = match attributes.resolve(&path, &index_blobs) {
            Ok(resolved) => resolved,
            Err(decline) => {
                unread.push(format!("{path}: {decline}"));
                continue;
            }
        };
        let relevant = ["text", "eol", "crlf", "ident", "filter", "working-tree-encoding"];
        if !relevant.iter().any(|name| resolved.mentions(name)) {
            continue;
        }
        let Some(converter) = &converter else { continue };
        let plan = match converter.plan(&resolved) {
            Ok(plan) => plan,
            Err(unconverted) => {
                left.push(Left { path, attribute: unconverted.attribute, value: unconverted.value });
                continue;
            }
        };
        let Ok(blob) = repo.find_blob(id) else { continue };
        let expected = converter.to_worktree(plan, blob.content(), id);
        let file = worktree.join(&path);
        let Ok(metadata) = std::fs::symlink_metadata(&file) else { continue };
        if !metadata.is_file() {
            continue;
        }
        if std::fs::read(&file).ok().as_deref() == Some(&expected[..]) {
            continue;
        }
        if std::fs::write(&file, &expected[..]).is_err() {
            unread.push(format!("{path}: could not be rewritten"));
            continue;
        }
        if refresh_stat(&mut index, &path, &file) {
            rewritten = true;
        }
    }
    if rewritten {
        index.write().map_err(|error| error.message().to_string())?;
    }
    let mut lines = Vec::new();
    lines.extend(left_notice(&left));
    if !unread.is_empty() {
        lines.push(format!(
            "The attributes of {} could not be read{}: those files hold what libgit2 wrote.",
            count_of_files(unread.len()),
            names(unread.iter().map(|text| text.as_str()))
        ));
    }
    Ok(lines)
}

/// The index entry of `path` with the size and times of the file as it is now, so the status does not see a change.
fn refresh_stat(index: &mut git2::Index, path: &str, file: &Path) -> bool {
    let Some(entry) = index.get_path(Path::new(path), 0) else { return false };
    let Ok(metadata) = std::fs::metadata(file) else { return false };
    let time = |value: std::io::Result<std::time::SystemTime>| {
        value
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(IndexTime::new(0, 0), |since| IndexTime::new(since.as_secs() as i32, since.subsec_nanos()))
    };
    let updated = IndexEntry {
        ctime: time(metadata.created()),
        mtime: time(metadata.modified()),
        file_size: metadata.len() as u32,
        ..entry
    };
    index.add(&updated).is_ok()
}

fn count_of_files(count: usize) -> String {
    if count == 1 { "1 file".to_string() } else { format!("{count} files") }
}

/// ` (a, b, c and 2 more)` for the first names of a list.
fn names<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = items.collect();
    let shown: Vec<&str> = all.iter().take(NAMED).copied().collect();
    let more = all.len().saturating_sub(NAMED);
    let list = shown.join(", ");
    if more > 0 { format!(" ({list} and {more} more)") } else { format!(" ({list})") }
}

/// The lines about files left as stored: Git LFS first, then other filters, then encodings.
fn left_notice(left: &[Left]) -> Vec<String> {
    let mut lines = Vec::new();
    let lfs: Vec<&Left> = left.iter().filter(|file| file.attribute == "filter" && file.value == "lfs").collect();
    let filters: Vec<&Left> = left.iter().filter(|file| file.attribute == "filter" && file.value != "lfs").collect();
    let encoded: Vec<&Left> = left.iter().filter(|file| file.attribute == "working-tree-encoding").collect();
    if !lfs.is_empty() {
        lines.push(format!(
            "{} {} Git LFS{}: their content was not downloaded, so they hold the small pointer files Git LFS stores in \
             the repository.",
            count_of_files(lfs.len()),
            if lfs.len() == 1 { "uses" } else { "use" },
            names(lfs.iter().map(|file| file.path.as_str()))
        ));
    }
    if !filters.is_empty() {
        lines.push(format!(
            "{} {} set to be changed by a filter{}: written as stored, without the filter.",
            count_of_files(filters.len()),
            if filters.len() == 1 { "is" } else { "are" },
            names(filters.iter().map(|file| file.path.as_str()))
        ));
    }
    if !encoded.is_empty() {
        lines.push(format!(
            "{} {} a working-tree-encoding{}: written as stored, not converted to it.",
            count_of_files(encoded.len()),
            if encoded.len() == 1 { "has" } else { "have" },
            names(encoded.iter().map(|file| file.path.as_str()))
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_list_the_first_three_and_count_the_rest() {
        assert_eq!(names(["a", "b"].into_iter()), " (a, b)");
        assert_eq!(names(["a", "b", "c", "d", "e"].into_iter()), " (a, b, c and 2 more)");
    }

    #[test]
    fn the_notice_says_for_git_lfs_that_the_content_was_not_downloaded() {
        let left = vec![
            Left { path: "big.bin".into(), attribute: "filter", value: "lfs".into() },
            Left { path: "x.txt".into(), attribute: "working-tree-encoding", value: "utf-16".into() },
            Left { path: "y.txt".into(), attribute: "filter", value: "mine".into() },
        ];
        let lines = left_notice(&left);
        assert_eq!(lines.len(), 3);
        assert!(
            lines[0].starts_with("1 file uses Git LFS (big.bin): their content was not downloaded"),
            "{}",
            lines[0]
        );
        assert!(lines[1].contains("filter (y.txt)"), "{}", lines[1]);
        assert!(lines[2].contains("working-tree-encoding (x.txt)"), "{}", lines[2]);
    }
}
