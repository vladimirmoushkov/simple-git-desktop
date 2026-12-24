//! Shared by the worktree and stash comparison tests: the Git folder of a repository as comparable text (times,
//! device and inode numbers masked, paths below the test's root written `<ROOT>`).
#![allow(dead_code)]

use super::support::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------------------------------- dumping

pub fn mask_times(line: &str) -> String {
    // "<old> <new> Name <email> 1700000000 +0200\tmessage" -> without the time and zone
    match line.find("> ") {
        Some(at) => {
            let head = &line[..at + 1];
            let rest = &line[at + 2..];
            let after = rest.split_once('\t').map(|(_, message)| format!("\t{message}")).unwrap_or_default();
            format!("{head}{after}")
        }
        None => line.to_string(),
    }
}

/// How long an id of this program's repositories is (see `common::again_with_sha256_names`).
fn id_bytes() -> usize {
    if std::env::var_os("GIT_DEFAULT_HASH").is_some_and(|name| name == "sha256") { 32 } else { 20 }
}

pub fn parse_index(bytes: &[u8]) -> String {
    let id = id_bytes();
    if bytes.len() < 32 || &bytes[..4] != b"DIRC" {
        return format!("not an index ({} bytes)", bytes.len());
    }
    let be = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    let (version, count) = (be(4), be(8));
    let mut out = format!("version {version} entries {count}\n");
    let mut at = 12;
    for _ in 0..count {
        let start = at;
        let (mode, size) = (be(at + 24), be(at + 36));
        let sha: String = bytes[at + 40..at + 40 + id].iter().map(|b| format!("{b:02x}")).collect();
        let mut path_at = at + 42 + id;
        let flags = u16::from_be_bytes(bytes[path_at - 2..path_at].try_into().unwrap());
        let mut extended = 0;
        if version >= 3 && flags & 0x4000 != 0 {
            extended = u16::from_be_bytes(bytes[path_at..path_at + 2].try_into().unwrap());
            path_at += 2;
        }
        let end = bytes[path_at..].iter().position(|b| *b == 0).unwrap() + path_at;
        let path = String::from_utf8_lossy(&bytes[path_at..end]).into_owned();
        out.push_str(&format!("{mode:o} {size} {sha} {flags:04x} {extended:04x} {path}\n"));
        let length = if version >= 4 { end + 1 - start } else { (end + 1 - start).div_ceil(8) * 8 };
        at = start + length;
    }
    let end = bytes.len() - id;
    while at + 8 <= end {
        let sig = String::from_utf8_lossy(&bytes[at..at + 4]).into_owned();
        let size = be(at + 4) as usize;
        let data = &bytes[at + 8..at + 8 + size];
        let shown: String =
            data.iter().map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' }).collect();
        let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
        out.push_str(&format!("ext {sig} {size} {shown} {hex}\n"));
        at += 8 + size;
    }
    out
}

pub fn normalise(text: &str, root: &Path) -> String {
    let mut out = text.to_string();
    // The folder as the test names it (on Windows often with 8.3 short names), as the system spells it (long
    // names, which is what Git and the engine write into `gitdir` files) and as Git's shell shows it (`/tmp/...`).
    let mut forms: Vec<String> = Vec::new();
    fn add(forms: &mut Vec<String>, path: String) {
        forms.push(path.replace('\\', "/"));
        forms.push(path);
    }
    add(&mut forms, root.display().to_string());
    if let Ok(long) = root.canonicalize() {
        let long = long.display().to_string();
        let long = long.strip_prefix(r"\\?\").unwrap_or(&long).to_string();
        if let Ok(temp) = std::env::temp_dir().canonicalize() {
            let temp = temp.display().to_string();
            let temp = temp.strip_prefix(r"\\?\").unwrap_or(&temp).to_string();
            if let Some(rest) = long.strip_prefix(&temp) {
                forms.push(format!("/tmp{}", rest.replace('\\', "/")));
            }
        }
        // Git's shell writes the drive as `/c/...`
        if let Some((drive, rest)) = long.split_once(":\\") {
            forms.push(format!("/{}/{}", drive.to_ascii_lowercase(), rest.replace('\\', "/")));
        }
        add(&mut forms, long);
    }
    // the longest spelling first, so that a shorter one never leaves a tail behind
    forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
    forms.dedup();
    for form in forms {
        out = out.replace(&form, "<ROOT>");
    }
    out
}

pub fn tree_dump(base: &Path, root: &Path, skip: &[&str]) -> BTreeMap<String, String> {
    fn walk(base: &Path, at: &Path, root: &Path, skip: &[&str], out: &mut BTreeMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if skip.iter().any(|s| name == *s || name.starts_with(&format!("{s}/"))) {
                continue;
            }
            if path.is_dir() {
                out.insert(format!("{name}/"), String::new());
                walk(base, &path, root, skip, out);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                let leaf = name.rsplit('/').next().unwrap_or("");
                let text = if leaf == "index" {
                    parse_index(&bytes)
                } else if name.starts_with("logs/") || name.contains("/logs/") {
                    normalise(&String::from_utf8_lossy(&bytes), root)
                        .lines()
                        .map(mask_times)
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    normalise(&String::from_utf8_lossy(&bytes), root)
                };
                out.insert(name, text);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(base, base, root, skip, &mut out);
    out
}

/// Everything compared after a call: the Git folder and every worktree's `.git` file and files.
pub fn dump(repo: &Path, root: &Path) -> String {
    let mut out = String::new();
    let gitdir = repo.join(".git");
    for (name, text) in tree_dump(&gitdir, root, &["objects", "hooks"]) {
        // the main index and the status files are not what a worktree call changes, but they must not change either
        out.push_str(&format!("== .git/{name}\n{text}\n"));
    }
    let mut folders: Vec<PathBuf> = vec![repo.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p != repo && p.is_dir() {
                folders.push(p);
            }
        }
    }
    for folder in folders {
        let name = folder.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        out.push_str(&format!("== folder {name}\n"));
        if folder != repo {
            out.push_str(&worktree_tree(&folder, root));
        } else {
            out.push_str(&worktree_files(&folder));
        }
    }
    out
}

pub fn worktree_tree(folder: &Path, root: &Path) -> String {
    let mut text = String::new();
    fn walk(base: &Path, at: &Path, root: &Path, text: &mut String) {
        let mut entries: Vec<_> = std::fs::read_dir(at).map(|e| e.flatten().collect()).unwrap_or_default();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                text.push_str(&format!("{name}/\n"));
                walk(base, &path, root, text);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                let shown = if name == ".git" || name.ends_with("/.git") {
                    normalise(&String::from_utf8_lossy(&bytes), root)
                } else {
                    let hash = bytes
                        .iter()
                        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
                    format!("{} bytes {hash:016x}", bytes.len())
                };
                text.push_str(&format!("{name}: {shown}\n"));
            }
        }
    }
    walk(folder, folder, root, &mut text);
    text
}
