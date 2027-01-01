//! File system fingerprints of a repository: port of `GitRepositoryStamp.cs` (`StampReader`) and `FileStamps` from
//! `NativeRepositoryPool.cs`. Sizes and times, and the content only of what was written just now; no Git process (about one
//! directory listing of `refs` plus a dozen file stats).

use crate::Git;
use crate::model::{RepositoryLocation, RepositoryStamp};
use crate::native::same_path;
use crate::native_lfs::RACY_MARGIN;
use crate::paths::full_path;
use crate::ref_store::files as ref_files;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs::Metadata;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 100-nanosecond ticks since the Unix epoch (C# uses ticks since 0001; only equality matters).
fn ticks(time: std::io::Result<std::time::SystemTime>) -> i64 {
    match time.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
        Some(duration) => (duration.as_nanos() / 100) as i64,
        None => 0,
    }
}

/// C#: `FileStamps.Of`: "length:ticks" for a file, "d:ticks" for a folder, "-" when missing, "?" when unreadable. Here also the
/// file's change time and number on Unix, and the content where [`YOUNG`] says so. (For a list of reference tables its content:
/// `ref_store::files::content_stamp`.)
pub(crate) fn file_stamp_of(path: &Path) -> String {
    if let Some(content) = ref_files::content_stamp(path) {
        return content;
    }
    let begun = SystemTime::now();
    match std::fs::metadata(path) {
        Ok(metadata) => Look::at(path, &metadata, begun, &mut 1).text(),
        Err(e) if crate::not_there::is_absent(&e) => "-".into(),
        Err(_) => "?".into(),
    }
}

/// The same for the index of a checkout, whose checksum spares the reading of it.
pub(crate) fn index_stamp_of(path: &Path) -> String {
    match crate::index::index_stamp(path).filter(|stamp| stamp.has_checksum()) {
        Some(stamp) => format!("{stamp:?}"),
        None => file_stamp_of(path),
    }
}

/// What a file or folder looked like.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Look {
    is_folder: bool,
    length: i64,
    modified: i64,
    /// On Unix the change time and the file's number. (Elsewhere the file would have to be opened for them: there a write that
    /// sets the time back is not seen.)
    changed: (i64, i64),
    number: i64,
    /// See [`YOUNG`].
    content: Option<u64>,
}

impl Look {
    /// `metadata` was read at `begun` or later. `reads`: how many files may still be read.
    fn at(path: &Path, metadata: &Metadata, begun: SystemTime, reads: &mut usize) -> Look {
        #[cfg(unix)]
        let (changed, number) = {
            use std::os::unix::fs::MetadataExt;
            ((metadata.ctime(), metadata.ctime_nsec()), metadata.ino() as i64)
        };
        #[cfg(not(unix))]
        let (changed, number) = ((0, 0), 0);
        let look = Look {
            is_folder: metadata.is_dir(),
            length: if metadata.is_dir() { 0 } else { metadata.len() as i64 },
            modified: ticks(metadata.modified()),
            changed,
            number,
            content: None,
        };
        Look { content: content_when_young(path, metadata, look, begun, reads), ..look }
    }

    fn text(&self) -> String {
        let length = if self.is_folder { "d".to_string() } else { self.length.to_string() };
        let mut text = format!("{length}:{}:{}:{}:{}", self.modified, self.changed.0, self.changed.1, self.number);
        if let Some(content) = self.content {
            text += &format!(":{content:x}");
        }
        text
    }
}

/// Files that were looked at right after their last write. They can be written again without another length or time (two writes
/// within one tick of the file system's clock; a reference always has the same length), so their content is in the stamp. It
/// stays there when the file has grown old, or the stamp would change once more without a change of the file.
static YOUNG: Mutex<Option<HashMap<PathBuf, Read>>> = Mutex::new(None);

#[derive(Clone, Copy)]
struct Read {
    look: Look,
    /// None: it was not read, and is not later either (the stamp would change).
    content: Option<u64>,
    /// The file was old enough when the content was read.
    is_old: bool,
}

/// A larger file is told by the rest alone. Nobody writes so much twice in a tick, and the app looks at `packed-refs`, which can
/// have many megabytes, right after each fetch.
const READ_LIMIT: u64 = 1024 * 1024;

/// So many files of one folder tree are read. A fetch can write thousands of references, and the app looks right after it; the
/// others are told by the rest alone (a reference is written as a new file, so on Unix its number changes too).
const READS_IN_A_TREE: usize = 100;

fn content_when_young(
    path: &Path,
    metadata: &Metadata,
    look: Look,
    begun: SystemTime,
    reads: &mut usize,
) -> Option<u64> {
    let young = || YOUNG.lock().unwrap_or_else(PoisonError::into_inner);
    let is_old = is_settled(metadata, begun);
    let known = young().as_ref().and_then(|seen| seen.get(path).copied()).filter(|read| read.look == look);
    match known {
        None if is_old => return None,
        Some(Read { content, is_old: was_old, .. }) if was_old || content.is_none() => return content,
        _ => {}
    }
    // (what was read once is read again, whatever `reads` says: at most as many as before)
    let content = if known.is_some() || *reads > 0 { content_digest(path, metadata) } else { None };
    *reads = reads.saturating_sub(1);
    let mut young = young();
    let seen = young.get_or_insert_default();
    if seen.len() >= 16 * 1024 {
        seen.clear();
    }
    seen.insert(path.to_path_buf(), Read { look, content, is_old });
    content
}

/// Whether a write after `begun` gives the file another time than it has. A time with a fraction of a second is from a clock that
/// ticks every few milliseconds (every 16 on Windows); one of whole seconds can be from a disk that keeps no more.
fn is_settled(metadata: &Metadata, begun: SystemTime) -> bool {
    const FINE_TICK: Duration = Duration::from_millis(100);
    let settled = |time: SystemTime| {
        let is_whole = time.duration_since(UNIX_EPOCH).is_ok_and(|since| since.subsec_nanos() == 0);
        time.checked_add(if is_whole { RACY_MARGIN } else { FINE_TICK }).is_some_and(|settled| settled <= begun)
    };
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        let time = Duration::new(metadata.ctime().max(0) as u64, metadata.ctime_nsec() as u32);
        UNIX_EPOCH.checked_add(time)
    };
    #[cfg(not(unix))]
    let changed: Option<SystemTime> = None;
    metadata.modified().is_ok_and(settled) && changed.is_none_or(settled)
}

/// Of a file its bytes, of a folder the names in it.
fn content_digest(path: &Path, metadata: &Metadata) -> Option<u64> {
    let mut digest = DefaultHasher::new();
    if metadata.is_dir() {
        let mut names: Vec<_> = std::fs::read_dir(path).ok()?.flatten().map(|entry| entry.file_name()).collect();
        names.sort();
        names.hash(&mut digest);
    } else if metadata.is_file() && metadata.len() <= READ_LIMIT {
        crate::plain_file::read(path).ok()?.hash(&mut digest);
    } else {
        return None;
    }
    Some(digest.finish())
}

/// For the caches outside this crate: a text that is another one when the file at `path` in `checkout` was written. None when
/// there is none. A link is told by its own words and time, whatever it leads to; behind a link to a full path there is nothing. A
/// path that is not below the checkout is not looked at.
#[doc(hidden)]
pub fn file_state(checkout: &Path, path: &Path) -> Option<String> {
    let is_plain = |part| matches!(part, std::path::Component::Normal(_));
    if !path.strip_prefix(checkout).ok()?.components().all(is_plain) {
        return None;
    }
    let found = crate::inside::look_inside(checkout, path);
    if found.is_link {
        let (goal, own) = (std::fs::read_link(path).ok()?, std::fs::symlink_metadata(path).ok()?);
        return Some(format!("link {}:{goal:?}", ticks(own.modified())));
    }
    (found.stands == crate::inside::Stands::File).then(|| file_stamp_of(path))
}

/// The same for the index of a checkout.
#[doc(hidden)]
pub fn index_state(path: &Path) -> Option<String> {
    path.is_file().then(|| index_stamp_of(path))
}

/// 64-bit FNV-1a over UTF-16 code units and numbers (C#: `StampReader.Fnv`).
struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(14695981039346656037)
    }

    fn mix(&mut self, value: u16) {
        self.0 = (self.0 ^ value as u64).wrapping_mul(1099511628211);
    }

    fn add(&mut self, text: &str) -> &mut Fnv {
        for unit in text.encode_utf16() {
            self.mix(unit);
        }
        self.mix(1);
        self
    }

    fn add_look(&mut self, look: &Look) -> &mut Fnv {
        let content = look.content.map_or(0, |content| content as i64);
        for number in [look.length, look.modified, look.changed.0, look.changed.1, look.number, content] {
            for shift in (0..64).step_by(16) {
                self.mix((number >> shift) as u16);
            }
        }
        self
    }

    fn value(&self) -> i64 {
        self.0 as i64
    }
}

/// C#: `StampReader.Read`.
pub(crate) fn read_stamp(location: &RepositoryLocation, shared_config_files: &[PathBuf]) -> RepositoryStamp {
    let common = &location.common_directory;
    let git = &location.git_directory;
    let linked = !same_path(common, git);

    let mut references = Fnv::new();
    let inputs = ref_files::stamp_inputs(common, git, linked);
    for file in &inputs.files {
        references.add(&file_stamp_of(file));
    }
    for tree in &inputs.trees {
        add_tree(&mut references, tree);
    }

    let mut configuration = Fnv::new();
    let mut configs: Vec<PathBuf> = vec![common.join("config"), git.join("config.worktree")];
    configs.extend(shared_config_files.iter().filter(|f| !f.as_os_str().is_empty()).cloned());
    let mut seen: Vec<&PathBuf> = Vec::new();
    for file in &configs {
        if seen.contains(&file) {
            continue;
        }
        seen.push(file);
        configuration.add(&file.to_string_lossy()).add(&file_stamp_of(file));
        for include in includes(file) {
            configuration.add(&include.to_string_lossy()).add(&file_stamp_of(&include));
        }
    }
    configuration.add(&file_stamp_of(&common.join("remotes"))).add(&file_stamp_of(&common.join("branches")));

    let mut worktrees = Fnv::new();
    add_head(&mut worktrees, common);
    let metadata = common.join("worktrees");
    worktrees.add(&file_stamp_of(&metadata));
    if let Ok(entries) = std::fs::read_dir(&metadata) {
        let mut folders: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        folders.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        for entry in folders {
            worktrees.add(&entry.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            add_head(&mut worktrees, &entry);
            for name in ["gitdir", "locked", "commondir"] {
                worktrees.add(&file_stamp_of(&entry.join(name)));
            }
            // A worktree whose folder disappeared becomes "prunable".
            if entry.join("gitdir").is_file() {
                worktrees.add(match crate::worktree_place::of(&entry) {
                    Some(place) if place.dot_git.is_file() => "present",
                    Some(_) => "missing",
                    None => "?",
                });
            }
        }
    }

    let mut fetch = Fnv::new();
    fetch.add(&file_stamp_of(&git.join("FETCH_HEAD"))).add(&file_stamp_of(&common.join("FETCH_HEAD")));
    let mut shallow = Fnv::new();
    shallow.add(&file_stamp_of(&common.join("shallow")));
    let mut head = Fnv::new();
    add_head(&mut head, git);
    let mut index = Fnv::new();
    index.add(&index_stamp_of(&git.join("index")));
    RepositoryStamp {
        head: head.value(),
        index: index.value(),
        references: references.value(),
        configuration: configuration.value(),
        worktrees: worktrees.value(),
        fetch_head: fetch.value(),
        shallow: shallow.value(),
    }
}

fn add_head(hash: &mut Fnv, git_directory: &Path) {
    for file in ref_files::head_stamp_files(git_directory) {
        hash.add(&file_stamp_of(&file));
    }
}

fn add_tree(hash: &mut Fnv, root: &Path) {
    if !root.is_dir() {
        hash.add("-");
        return;
    }
    let mut entries: Vec<(String, Look)> = Vec::new();
    let mut reads = READS_IN_A_TREE;
    collect_files(root, SystemTime::now(), &mut reads, &mut entries);
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, look) in entries {
        hash.add(&name).add_look(&look);
    }
}

/// Every file below `root`, with its path from there. (The folders are a list, and no function that calls itself: they can
/// be as deep as a path is long, and a stack is small.)
fn collect_files(root: &Path, begun: SystemTime, reads: &mut usize, entries: &mut Vec<(String, Look)>) {
    let mut left = vec![root.to_path_buf()];
    while let Some(directory) = left.pop() {
        let Ok(read) = std::fs::read_dir(directory) else { continue };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::metadata(&path) else { continue };
            if metadata.is_dir() {
                left.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
                entries.push((relative, Look::at(&path, &metadata, begun, reads)));
            }
        }
    }
}

/// Decode a quoted include path only if its closing quote is present.
fn include_value(raw: &str) -> Option<String> {
    let Some(rest) = raw.strip_prefix('"') else { return Some(raw.to_string()) };
    let mut chars = rest.chars();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let tail = chars.as_str().trim_start();
                return (tail.is_empty() || tail.starts_with(['#', ';'])).then_some(text);
            }
            '\\' => text.push(match chars.next()? {
                '"' => '"',
                '\\' => '\\',
                'n' => '\n',
                't' => '\t',
                'b' => '\x08',
                _ => return None,
            }),
            _ => text.push(c),
        }
    }
    None
}

/// Literal `path =` values of `[include]` and `[includeIf]` sections (resolved like Git: relative to the file, "~/" to
/// HOME). C#: `StampReader.Includes`.
pub(crate) fn includes(file: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(metadata) = std::fs::metadata(file) else { return found };
    if !metadata.is_file() || metadata.len() > 1 << 20 {
        return found;
    }
    let Ok(bytes) = crate::held_file::read(file) else { return found };
    let text = String::from_utf8_lossy(&bytes);
    let mut in_include = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_include = line.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("[include"));
            continue;
        }
        if !in_include || !line.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("path")) {
            continue;
        }
        let Some(equals) = line.find('=') else { continue };
        let Some(mut value) = include_value(line[equals + 1..].trim()) else { continue };
        if let Some(rest) = value.strip_prefix("~/") {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_default();
            value = home.join(rest).to_string_lossy().into_owned();
        }
        if value.is_empty() || value.contains('\0') {
            continue;
        }
        found.push(full_path(file.parent().unwrap_or(Path::new("")).join(&value)));
    }
    found
}

impl Git {
    /// File system fingerprint of the repository (no Git process). Compare two stamps with
    /// `RepositoryStamp::compare_to`; `RepositoryChanges::INVENTORY` tells whether branches, worktrees or remotes can
    /// have changed. C#: `ReadRepositoryStamp`.
    pub fn read_repository_stamp(&self, location: &RepositoryLocation) -> RepositoryStamp {
        read_stamp(location, &self.shared_config_files())
    }

    /// The person asks for a read again (F5): it waits its second for a file that another program holds, also when a read a
    /// moment ago waited for it in vain. Without this, such a file gets one try from each read for a few seconds.
    pub fn wait_for_held_files_again(&self, location: &RepositoryLocation) {
        crate::held_file::ask_anew(location);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link has a state of its own, the same one whether something is behind it or not.
    #[cfg(unix)]
    #[test]
    fn a_link_is_told_by_itself_and_not_by_what_it_leads_to() {
        let top = std::env::temp_dir().join(format!("sgd-link-state-{}", crate::revisions::unique_name()));
        let (checkout, outside) = (top.join("co"), top.join("outside"));
        std::fs::create_dir_all(checkout.join("d")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        for file in [checkout.join("d/f"), outside.join("f")] {
            std::fs::write(file, "one").unwrap();
        }
        let link = |goal: &Path, name: &str| std::os::unix::fs::symlink(goal, checkout.join(name)).unwrap();
        link(Path::new("d/f"), "inside");
        link(Path::new("d"), "folder");
        link(&outside.join("f"), "full");
        link(&outside, "full-folder");
        let state = |path: &str| file_state(&checkout, &checkout.join(path));
        assert_eq!((state("none"), state("d"), state("full-folder/f")), (None, None, None));
        assert_eq!(state("d/f"), state("folder/f"));
        let links = ["inside", "folder", "full", "full-folder"];
        let before = links.map(state);
        assert!(before.iter().all(Option::is_some), "{before:?}");
        let file = state("d/f");
        for file in [checkout.join("d/f"), outside.join("f")] {
            std::fs::write(file, "another one").unwrap();
        }
        assert_ne!(state("d/f"), file, "the control");
        assert_eq!(links.map(state), before);
        std::fs::remove_dir_all(&outside).unwrap();
        assert_eq!(links.map(state), before);
        std::fs::remove_file(checkout.join("full")).unwrap();
        link(Path::new("d/f"), "full");
        assert_ne!(state("full"), before[2]);
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn quoted_includes_need_a_closing_quote_and_preserve_escaped_characters() {
        assert_eq!(include_value(r#""a \"file\".cfg" # note"#).as_deref(), Some("a \"file\".cfg"));
        assert_eq!(include_value(r#""dir\\a.cfg""#).as_deref(), Some(r"dir\a.cfg"));
        assert_eq!(include_value(r#""unfinished"#), None);
        assert_eq!(include_value(r#""escaped end\""#), None);
    }

    /// Two writes of one length within a tick of the clock, as they come and with the time set back.
    #[test]
    fn every_write_gives_another_stamp_and_age_gives_none() {
        let folder = std::env::temp_dir().join(format!("sgd-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("ref");
        let mut before = String::new();
        for round in 0..400 {
            std::fs::write(&file, format!("{round:04}")).unwrap();
            let stamp = file_stamp_of(&file);
            assert_ne!(stamp, before, "round {round}");
            assert_eq!(stamp, file_stamp_of(&file), "round {round}: nothing was written");
            before = stamp;
        }
        let old = SystemTime::now() - std::time::Duration::from_secs(5000);
        let set = |text: &str| {
            std::fs::write(&file, text).unwrap();
            std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
            file_stamp_of(&file)
        };
        #[cfg(unix)]
        assert_ne!(set("one"), set("two"));
        let young = set("two");
        std::thread::sleep(RACY_MARGIN + std::time::Duration::from_millis(100));
        assert_eq!(file_stamp_of(&file), young, "it has only grown old");
        assert_eq!(file_stamp_of(&file), young);
        // a folder: another name in it
        let mut before = file_stamp_of(&folder);
        for round in 0..100 {
            std::fs::rename(
                folder.join(if round == 0 { "ref".into() } else { format!("{}", round - 1) }),
                folder.join(format!("{round}")),
            )
            .unwrap();
            let stamp = file_stamp_of(&folder);
            assert_ne!(stamp, before, "round {round}");
            before = stamp;
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// More young references than are read: each write through a lock file still gives another stamp, and age gives none.
    #[test]
    fn a_tree_with_many_young_references_tells_every_write_too() {
        let folder = std::env::temp_dir().join(format!("sgd-stamp-tree-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let write = |name: usize, text: &str| {
            let lock = folder.join(format!("{name:04}.lock"));
            std::fs::write(&lock, text).unwrap();
            std::fs::rename(&lock, folder.join(format!("{name:04}"))).unwrap();
        };
        let stamp = || {
            let mut hash = Fnv::new();
            add_tree(&mut hash, &folder);
            hash.value()
        };
        let many = READS_IN_A_TREE * 3;
        (0..many).for_each(|name| write(name, "0000"));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut before = stamp();
        #[cfg(unix)]
        for round in 1..=many {
            write(round % many, &format!("{round:04}"));
            let now = stamp();
            assert_ne!(now, before, "round {round}");
            before = now;
        }
        for _ in 0..8 {
            assert_eq!(stamp(), before, "nothing was written");
            std::thread::sleep(Duration::from_millis(30));
        }
        // one of whole seconds stays young longer
        std::thread::sleep(RACY_MARGIN);
        assert_eq!(stamp(), before, "they have only grown old");
        write(7, "last");
        assert_ne!(stamp(), before);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
