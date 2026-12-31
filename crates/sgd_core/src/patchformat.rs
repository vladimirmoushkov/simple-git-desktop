//! Git's patch text around hunks computed by libgit2 (ports of `GitPatchFormat.cs` and `GitAbbreviation.cs`).
//!
//! libgit2's xdiff produces the same hunks as Git's. Git and libgit2 differ in two places that this module
//! reproduces: the "index" line abbreviations and the name in a hunk header (`hunk_name`; Git
//! cuts the line to 80 bytes and then takes the blanks off its end, libgit2 does it the other way round).
//! Paths that Git writes in quotes are quoted here the same way (`quote_c_style`).

use crate::errors::Decline;
use crate::names_above::NamesAbove;
use crate::native::object_folders;
use crate::object_id::{Format, MAX_RAW_LEN};
use crate::paths::full_path;
use crate::stamp::file_stamp_of;
use git2::Oid;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// C#: `GitPatchFormat.NeedsQuoting`.
pub(crate) fn needs_quoting(path: &str) -> bool {
    path.chars().any(|c| (c as u32) < 0x20 || c == '"' || c == '\\' || c == '\u{7f}')
}

/// `quote_c_style` of Git with `core.quotepath=false` (which the app's Git always runs with): a name with a control character, a
/// quote mark, a backslash or DEL is written in double quotes with C escapes (`\t`, `\n`, `\"`, `\\`, three-digit octal for the
/// other control characters); letters outside ASCII are written as they are. Any other name is returned unchanged.
pub(crate) fn quote_c_style(name: &str) -> String {
    if !needs_quoting(name) {
        return name.to_string();
    }
    let mut text = String::with_capacity(name.len() + 2);
    text.push('"');
    for c in name.chars() {
        match c {
            '\u{7}' => text.push_str("\\a"),
            '\u{8}' => text.push_str("\\b"),
            '\t' => text.push_str("\\t"),
            '\n' => text.push_str("\\n"),
            '\u{b}' => text.push_str("\\v"),
            '\u{c}' => text.push_str("\\f"),
            '\r' => text.push_str("\\r"),
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => text.push_str(&format!("\\{:03o}", c as u32)),
            c => text.push(c),
        }
    }
    text.push('"');
    text
}

/// What follows the extended header lines of a file pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Body {
    /// `--- a/..` and `+++ b/..` lines; the hunks follow (added by `rebuild`).
    Hunks,
    /// `Binary files a/.. and b/.. differ`.
    Binary,
    /// Nothing: an empty file added or deleted, or a mode-only change.
    Nothing,
}

/// Where the new file of a pair comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Origin<'a> {
    /// The old path.
    pub path: &'a str,
    /// The similarity in percent.
    pub percent: u64,
    /// The old file is still there: `copy from` and `copy to`, not `rename from` and `rename to`.
    pub copied: bool,
}

/// The extended header of one file pair with any regular-file or symbolic-link modes (git-diff(1), "Generating patch
/// text with -p"): `new file mode` / `deleted file mode` / `old mode` + `new mode`, an `index` line when the objects
/// differ (with the mode only when it did not change), then the file lines. `old_mode` or `new_mode` None: that side
/// does not exist. The abbreviations are those of `abbreviate` (the absent side's is the zero id's).
pub(crate) struct PairHeader<'a> {
    /// The new path (the only path unless this is a rename or a copy).
    pub path: &'a str,
    pub origin: Option<Origin<'a>>,
    pub old_mode: Option<u32>,
    pub new_mode: Option<u32>,
    pub old_abbreviation: &'a str,
    pub new_abbreviation: &'a str,
    pub same_object: bool,
    pub body: Body,
}

pub(crate) fn pair_header(pair: &PairHeader<'_>) -> String {
    let path = pair.path;
    let from_path = pair.origin.map_or(path, |origin| origin.path);
    let tab = if path.contains(' ') { "\t" } else { "" };
    let from_tab = if from_path.contains(' ') { "\t" } else { "" };
    let mut text =
        format!("diff --git {} {}\n", quote_c_style(&format!("a/{from_path}")), quote_c_style(&format!("b/{path}")));
    match (pair.old_mode, pair.new_mode) {
        (None, Some(mode)) => text.push_str(&format!("new file mode {mode:06o}\n")),
        (Some(mode), None) => text.push_str(&format!("deleted file mode {mode:06o}\n")),
        (Some(old), Some(new)) if old != new => text.push_str(&format!("old mode {old:06o}\nnew mode {new:06o}\n")),
        _ => {}
    }
    if let Some(Origin { path: from, percent, copied }) = pair.origin {
        let how = if copied { "copy" } else { "rename" };
        text.push_str(&format!(
            "similarity index {percent}%\n{how} from {}\n{how} to {}\n",
            quote_c_style(from),
            quote_c_style(path)
        ));
    }
    if !pair.same_object {
        let mode = match (pair.old_mode, pair.new_mode) {
            (Some(old), Some(new)) if old == new => format!(" {old:06o}"),
            _ => String::new(),
        };
        text.push_str(&format!("index {}..{}{mode}\n", pair.old_abbreviation, pair.new_abbreviation));
    }
    let from = if pair.old_mode.is_some() { quote_c_style(&format!("a/{from_path}")) } else { "/dev/null".to_string() };
    let to = if pair.new_mode.is_some() { quote_c_style(&format!("b/{path}")) } else { "/dev/null".to_string() };
    match pair.body {
        Body::Hunks => {
            let from_tab = if pair.old_mode.is_some() { from_tab } else { "" };
            let to_tab = if pair.new_mode.is_some() { tab } else { "" };
            text.push_str(&format!("--- {from}{from_tab}\n+++ {to}{to_tab}\n"));
        }
        Body::Binary => text.push_str(&format!("Binary files {from} and {to} differ\n")),
        Body::Nothing => {}
    }
    text
}

struct Hunk<'a> {
    range: &'a [u8],
    old_start: i64,
    old_count: i64,
}

/// `@@ -a[,b] +c[,d] @@[ context]` (the context may be any bytes; only the ranges are read).
fn parse_hunk(line: &[u8]) -> Option<Hunk<'_>> {
    let close = line.get(3..)?.windows(3).position(|window| window == b" @@")?;
    let range = &line[..3 + close + 3];
    let ranges_text = std::str::from_utf8(&line[3..3 + close]).ok()?;
    let ranges: Vec<&str> = ranges_text.split(' ').collect();
    if ranges.len() != 2 || !ranges[0].starts_with('-') || !ranges[1].starts_with('+') {
        return None;
    }
    let old: Vec<&str> = ranges[0][1..].split(',').collect();
    let old_start: i64 = old[0].parse().ok()?;
    if old.len() > 2 {
        return None;
    }
    let old_count: i64 = if old.len() == 2 { old[1].parse().ok()? } else { 1 };
    Some(Hunk { range, old_start, old_count })
}

/// Replaces libgit2's header with `header` and every hunk header's function context with Git's, computed from the old
/// side. The content is bytes: whatever the two sides hold is carried through as it is. None when the text does not
/// have the expected shape (C#: `GitPatchFormat.Rebuild`).
pub(crate) fn rebuild(libgit2_patch: &[u8], header: &str, old_content: &[u8]) -> Option<Vec<u8>> {
    let first = if libgit2_patch.starts_with(b"@@ ") {
        0
    } else {
        libgit2_patch.windows(4).position(|window| window == b"\n@@ ")? + 1
    };
    let mut names = NamesAbove::new(old_content);
    let mut result = Vec::with_capacity(libgit2_patch.len() + 64);
    result.extend_from_slice(header.as_bytes());
    let mut position = first;
    // `position` stands at a hunk's header. The lines of a hunk are taken over in one piece, up to the next header: no
    // other line starts with "@@ ".
    let next_header = memchr::memmem::Finder::new(b"\n@@ ");
    while position < libgit2_patch.len() {
        let rest = &libgit2_patch[position..];
        let line_end = memchr::memchr(b'\n', rest).unwrap_or(rest.len());
        let hunk = parse_hunk(&rest[..line_end])?;
        // (without a line of the old file the hunk stands behind the line it names)
        let name = names.above(hunk.old_start + i64::from(hunk.old_count == 0));
        result.extend_from_slice(hunk.range);
        if !name.is_empty() {
            result.push(b' ');
            result.extend_from_slice(name);
        }
        result.push(b'\n');
        let after = &rest[line_end..];
        let next = next_header.find(after).map_or(after.len(), |at| at + 1);
        result.extend_from_slice(after.get(1..next).unwrap_or_default());
        position += line_end + next;
    }
    Some(result)
}

// ---------------------------------------------------------------------------------------------------------------
// GitAbbreviation.cs

const FALLBACK_LENGTH: usize = 7;

/// What `Cached` returns: the minimum abbreviation length and the pack index files (or why there is none).
pub(crate) type AbbreviationInfo = Result<(usize, Arc<Vec<PathBuf>>), Decline>;

#[derive(Default)]
pub(crate) struct AbbreviationCache {
    entries: Mutex<HashMap<String, (String, AbbreviationInfo, bool)>>,
}

/// Git's automatic minimum length: max(7, ceil((msb(count) + 1) / 2)).
fn minimum_length(approximate_count: i64) -> usize {
    let msb = if approximate_count <= 0 { 0 } else { 63 - approximate_count.leading_zeros() as i64 };
    FALLBACK_LENGTH.max(((msb + 1 + 1) / 2) as usize)
}

impl AbbreviationCache {
    /// `inspect`, reused while the pack folders and the alternates files are unchanged.
    #[allow(dead_code)] // for a caller that does not need the doubling flag
    pub fn cached(&self, common_directory: &Path, ids: Format) -> AbbreviationInfo {
        self.cached_with_doubling(common_directory, ids).0
    }

    /// `cached`, and whether the length depends on how Git counts a multi-pack index: Git adds the objects of a pack it
    /// has opened to the index's own count, so the count (and with it the length, by a digit) lies between ours and
    /// ours plus the packs the index covers. A caller that must print Git's text byte for byte cannot tell.
    pub fn cached_with_doubling(&self, common_directory: &Path, ids: Format) -> (AbbreviationInfo, bool) {
        let folders = object_folders(common_directory);
        let current: String = folders
            .iter()
            .flat_map(|objects| [objects.join("pack"), objects.join("info").join("alternates")])
            .map(|path| format!("{}|", file_stamp_of(&path)))
            .collect();
        let key = common_directory.to_string_lossy().to_string();
        let mut entries = self.entries.lock().unwrap();
        if let Some((cached_stamp, value, doubling)) = entries.get(&key)
            && *cached_stamp == current
        {
            return (value.clone(), *doubling);
        }
        let (value, doubling) = inspect(&folders, ids);
        // A read that failed in passing is tried again next time.
        if value.as_ref().is_err_and(Decline::is_transient) {
            return (value, doubling);
        }
        entries.insert(key, (current, value.clone(), doubling));
        (value, doubling)
    }
}

/// Supported for object folders without an incremental multi-pack index: pack indexes of version 1 or 2, and at most one
/// multi-pack index each (whose object count is read). `folders`: the repository's own, and those it borrows from; Git
/// counts what is in them, too.
fn inspect(folders: &[PathBuf], ids: Format) -> (AbbreviationInfo, bool) {
    let mut packs = Vec::new();
    let (mut count, mut covered) = (0, 0);
    for objects in folders {
        match inspect_counts(objects, ids, &mut packs) {
            Ok((in_it, twice)) => {
                count += in_it;
                covered += twice;
            }
            Err(decline) => return (Err(decline), false),
        }
    }
    let doubling = covered > 0 && minimum_length(count + covered) != minimum_length(count);
    (Ok((minimum_length(count), Arc::new(packs))), doubling)
}

/// The count of one object folder, and the most objects Git could count a second time (those of the packs a multi-pack
/// index covers). The pack indexes are added to `packs`.
fn inspect_counts(objects: &Path, ids: Format, packs: &mut Vec<PathBuf>) -> Result<(i64, i64), Decline> {
    let pack = objects.join("pack");
    if pack.join("multi-pack-index.d").exists() {
        return Err(Decline::new("the repository has an incremental multi-pack index, which is not read"));
    }
    let mut count: i64 = 0;
    let mut in_multi_pack_index: Vec<String> = Vec::new();
    let mut midx_objects: i64 = 0;
    let mut covered: i64 = 0;
    let midx = pack.join("multi-pack-index");
    if midx.exists() {
        let (objects_in_index, names) = read_multi_pack_index(&midx, ids)
            .ok_or_else(|| Decline::new("the multi-pack index is in a form that is not read"))?;
        count += objects_in_index;
        midx_objects = objects_in_index;
        in_multi_pack_index = names;
    }
    if pack.is_dir() {
        let mut indexes: Vec<PathBuf> = std::fs::read_dir(&pack)
            .map_err(|error| Decline::transient(format!("the pack folder could not be read ({error})")))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                name.starts_with("pack-") && name.ends_with(".idx")
            })
            .collect();
        indexes.sort();
        for index in indexes {
            if !index.with_extension("pack").exists() {
                continue;
            }
            // A pack the multi-pack index lists is counted by it, as in Git.
            let name = index.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if in_multi_pack_index.contains(&name) {
                covered += read_count(&index).map_or(0, i64::from);
            } else {
                count += read_count(&index)
                    .ok_or_else(|| Decline::new(format!("the pack index {name} is in a form that is not read")))?
                    as i64;
            }
            packs.push(index);
        }
    }
    let covered = if in_multi_pack_index.is_empty() { 0 } else { covered.max(midx_objects) };
    Ok((count, covered))
}

/// A multi-pack index: the number of objects it lists and the names of the pack indexes it covers (None: not the
/// format this reads).
fn read_multi_pack_index(path: &Path, ids: Format) -> Option<(i64, Vec<String>)> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    // "MIDX", version 1, the hash of the ids, the number of chunks, no base files, the number of packs.
    if &header[..4] != b"MIDX" || header[4] != 1 || header[5] != ids.file_hash_id() || header[7] != 0 {
        return None;
    }
    let chunks = header[6] as usize;
    let mut table = vec![0u8; (chunks + 1) * 12];
    file.read_exact(&mut table).ok()?;
    let mut fanout_at = None;
    let mut names = None;
    for entry in 0..chunks {
        let id = &table[entry * 12..entry * 12 + 4];
        let start = u64::from_be_bytes(table[entry * 12 + 4..entry * 12 + 12].try_into().ok()?);
        let end = u64::from_be_bytes(table[(entry + 1) * 12 + 4..(entry + 1) * 12 + 12].try_into().ok()?);
        match id {
            b"OIDF" => fanout_at = Some(start),
            b"PNAM" => names = Some((start, end.checked_sub(start)?)),
            _ => {}
        }
    }
    file.seek(SeekFrom::Start(fanout_at? + 255 * 4)).ok()?;
    let mut last = [0u8; 4];
    file.read_exact(&mut last).ok()?;
    let (names_at, names_length) = names?;
    if names_length > 1 << 20 {
        return None;
    }
    file.seek(SeekFrom::Start(names_at)).ok()?;
    let mut raw = vec![0u8; names_length as usize];
    file.read_exact(&mut raw).ok()?;
    let names = raw
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    Some((u32::from_be_bytes(last) as i64, names))
}

fn read_count(path: &Path) -> Option<i32> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 8];
    file.read_exact(&mut header).ok()?;
    let version2 = header[..4] == [0xFF, b't', b'O', b'c'];
    if version2 && i32::from_be_bytes(header[4..8].try_into().ok()?) != 2 {
        return None;
    }
    file.seek(SeekFrom::Start((if version2 { 8 } else { 0 }) + 255 * 4)).ok()?;
    let mut last = [0u8; 4];
    file.read_exact(&mut last).ok()?;
    Some(i32::from_be_bytes(last))
}

/// How many digits `id` shares with the entries next to where it sorts in a pack index (the object itself is not one).
fn digits_shared_in_pack(path: &Path, id: &[u8]) -> Option<usize> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 8];
    file.read_exact(&mut header).ok()?;
    let version2 = header[..4] == [0xFF, b't', b'O', b'c'];
    let fanout_at: u64 = if version2 { 8 } else { 0 };
    // version 1 keeps each object's offset in front of its id
    let id_offset: u64 = if version2 { 0 } else { 4 };
    let entry_size = id_offset + id.len() as u64;
    file.seek(SeekFrom::Start(fanout_at + 255 * 4)).ok()?;
    let mut total = [0u8; 4];
    file.read_exact(&mut total).ok()?;
    let count = i32::from_be_bytes(total) as i64;
    let table_at = fanout_at + 256 * 4;
    let mut buffer = [0u8; MAX_RAW_LEN];
    let value = &mut buffer[..id.len()];
    let mut read = |position: i64, value: &mut [u8]| -> Option<()> {
        file.seek(SeekFrom::Start(table_at + position as u64 * entry_size + id_offset)).ok()?;
        file.read_exact(value).ok()
    };
    // Binary search over the whole table (neighbours may lie outside the first byte's range).
    let (mut first, mut last) = (0i64, count);
    while first < last {
        let middle = (first + last) >> 1;
        read(middle, value)?;
        if &*value < id {
            first = middle + 1;
        } else {
            last = middle;
        }
    }
    let mut shared = 0;
    let mut after = first;
    if first < count {
        read(first, value)?;
        if &*value == id {
            after = first + 1;
        }
    }
    if first > 0 {
        read(first - 1, value)?;
        shared = common_hex_prefix(id, value);
    }
    if after < count {
        read(after, value)?;
        shared = shared.max(common_hex_prefix(id, value));
    }
    Some(shared)
}

/// How many hexadecimal digits two raw ids of one length share at their start.
fn common_hex_prefix(left: &[u8], right: &[u8]) -> usize {
    match left.iter().zip(right).position(|(a, b)| a != b) {
        Some(at) => at * 2 + usize::from(left[at] >> 4 == right[at] >> 4),
        None => left.len() * 2,
    }
}

/// The shortest prefix of `id`, at least `minimum` long, that no other object shares (C#: `GitAbbreviation.Abbreviate`).
pub(crate) fn abbreviate(common_directory: &Path, packs: &[PathBuf], id: Oid, minimum: usize) -> Option<String> {
    let ids = Format::of_id(id);
    let mut needed = minimum;
    for pack in packs {
        needed = needed.max(digits_shared_in_pack(pack, id.as_bytes())? + 1);
    }
    let mut id = id.to_string();
    let (folder, rest) = id.split_at(2);
    for loose in object_folders(common_directory).iter().map(|objects| full_path(objects.join(folder))) {
        if !loose.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(&loose).ok()?.filter_map(|e| e.ok()) {
            let name = file.file_name().to_string_lossy().to_string();
            if name.len() != ids.loose_name_len()
                || name == rest
                || !name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                continue;
            }
            let shared = name.bytes().zip(rest.bytes()).take_while(|(a, b)| a == b).count();
            needed = needed.max(folder.len() + shared + 1);
        }
    }
    id.truncate(needed);
    Some(id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_lines_of_every_hunk_are_taken_over_as_they_are() {
        // hunks that follow each other, a line that holds "@@ " inside, the note about the last line feed, and a last
        // line without one
        let patch = b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1 @@ lost\n-a @@ x\n+b\n@@ -5,0 +6 @@\n+ @@ \n\\ No newline at end of file\n@@ -9 +11 @@\n-c\n+d";
        let built = super::rebuild(patch, "H\n", b"").expect("a patch");
        assert_eq!(
            String::from_utf8(built).unwrap(),
            "H\n@@ -1 +1 @@\n-a @@ x\n+b\n@@ -5,0 +6 @@\n+ @@ \n\\ No newline at end of file\n@@ -9 +11 @@\n-c\n+d"
        );
        // lines that end in CR LF, and the note on the old side only
        let patch =
            b"diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1 +1,2 @@\n-a\r\n\\ No newline at end of file\n+a\r\n+b\r\n";
        let built = super::rebuild(patch, "H\n", b"").expect("a patch");
        assert_eq!(built, b"H\n@@ -1 +1,2 @@\n-a\r\n\\ No newline at end of file\n+a\r\n+b\r\n");
        // (a header alone, without a line feed, gets one)
        assert_eq!(super::rebuild(b"@@ -1 +1 @@", "H\n", b""), Some(b"H\n@@ -1 +1 @@\n".to_vec()));
    }

    use super::*;

    /// As `git diff -U0` shows it: a hunk that only adds lines stands behind the line it names.
    #[test]
    fn a_hunk_without_context_shows_the_line_before_it() {
        let patch = b"diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n\
            @@ -1,0 +2 @@\n+new\n@@ -3,0 +5 @@\n+new\n@@ -5 +8 @@\n-three\n+new\n";
        let rebuilt = rebuild(patch, "h\n", b"one\n .\ntwo\n .\nthree\n").unwrap();
        let text = String::from_utf8(rebuilt).unwrap();
        let hunks: Vec<&str> = text.lines().filter(|line| line.starts_with("@@")).collect();
        assert_eq!(hunks, ["@@ -1,0 +2 @@ one", "@@ -3,0 +5 @@ two", "@@ -5 +8 @@ two"]);
    }
}
