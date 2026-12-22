//! File system fingerprints of a repository: port of `GitRepositoryStamp.cs` (`StampReader`) and `FileStamps` from
//! `NativeRepositoryPool.cs`. Sizes and write times only, no content and no Git process (about one directory listing
//! of `refs` plus a dozen file stats).

use crate::Git;
use crate::model::{RepositoryLocation, RepositoryStamp};
use crate::native::same_path;
use crate::process::full_path;
use crate::ref_store::files as ref_files;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// 100-nanosecond ticks since the Unix epoch (C# uses ticks since 0001; only equality matters).
fn ticks(time: std::io::Result<std::time::SystemTime>) -> i64 {
    match time.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
        Some(duration) => (duration.as_nanos() / 100) as i64,
        None => 0,
    }
}

/// C#: `FileStamps.Of`: "length:ticks" for a file, "d:ticks" for a folder, "-" when missing, "?" when unreadable.
/// (For a list of reference tables its content: `ref_store::files::content_stamp`.)
pub(crate) fn file_stamp_of(path: &Path) -> String {
    if let Some(content) = ref_files::content_stamp(path) {
        return content;
    }
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => format!("{}:{}", m.len(), ticks(m.modified())),
        Ok(m) => format!("d:{}", ticks(m.modified())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.kind() == std::io::ErrorKind::NotADirectory => {
            "-".into()
        }
        Err(_) => "?".into(),
    }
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

    fn add_number(&mut self, number: i64) -> &mut Fnv {
        for shift in (0..64).step_by(16) {
            self.mix((number >> shift) as u16);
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
            let gitdir = entry.join("gitdir");
            if gitdir.is_file() {
                let folder = std::fs::read(&gitdir).ok().and_then(|bytes| crate::paths::from_bytes(bytes.trim_ascii()));
                worktrees.add(match folder {
                    Some(path) if path.is_file() => "present",
                    Some(_) => "missing",
                    None => "?",
                });
            }
        }
    }

    let mut fetch = Fnv::new();
    fetch.add(&file_stamp_of(&git.join("FETCH_HEAD"))).add(&file_stamp_of(&common.join("FETCH_HEAD")));
    let mut head = Fnv::new();
    add_head(&mut head, git);
    let mut index = Fnv::new();
    index.add(&file_stamp_of(&git.join("index")));
    RepositoryStamp {
        head: head.value(),
        index: index.value(),
        references: references.value(),
        configuration: configuration.value(),
        worktrees: worktrees.value(),
        fetch_head: fetch.value(),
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
    let mut entries: Vec<(String, i64, i64)> = Vec::new();
    collect_files(root, root, &mut entries);
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    for (name, length, time) in entries {
        hash.add(&name).add_number(length).add_number(time);
    }
}

fn collect_files(root: &Path, directory: &Path, entries: &mut Vec<(String, i64, i64)>) {
    let Ok(read) = std::fs::read_dir(directory) else { return };
    for entry in read.flatten() {
        let path = entry.path();
        let Ok(metadata) = std::fs::metadata(&path) else { continue };
        if metadata.is_dir() {
            collect_files(root, &path, entries);
        } else {
            let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
            entries.push((relative, metadata.len() as i64, ticks(metadata.modified())));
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
    let Ok(bytes) = std::fs::read(file) else { return found };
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_includes_need_a_closing_quote_and_preserve_escaped_characters() {
        assert_eq!(include_value(r#""a \"file\".cfg" # note"#).as_deref(), Some("a \"file\".cfg"));
        assert_eq!(include_value(r#""dir\\a.cfg""#).as_deref(), Some(r"dir\a.cfg"));
        assert_eq!(include_value(r#""unfinished"#), None);
        assert_eq!(include_value(r#""escaped end\""#), None);
    }
}
