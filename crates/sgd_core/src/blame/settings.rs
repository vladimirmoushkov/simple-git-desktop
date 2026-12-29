//! The settings that decide a blame, checked as Git checks them, and the commits `blame.ignoreRevsFile` lists.

use super::OPERATION;
use crate::config_value;
use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Config, ObjectType, Oid, Repository};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A list of commits above this size is not read.
const LIST_LIMIT: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Algorithm {
    Myers,
    Minimal,
    Patience,
    Histogram,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Settings {
    pub show_root: bool,
    pub algorithm: Algorithm,
    pub indent_heuristic: bool,
    pub commit_graph: bool,
}

/// The value of a boolean setting; Git stops at one that is neither yes nor no.
fn flag(config: &Config, name: &str) -> Result<Option<bool>> {
    config_value::flag(config, name).map_err(|_| {
        let value = config_value::text(config, name).ok().flatten().unwrap_or_default();
        git_error(format!("fatal: bad boolean config value '{value}' for '{}'", name.to_ascii_lowercase()), 128)
    })
}

pub(super) fn read(config: &Config) -> Result<Settings> {
    for name in ["blame.blankBoundary", "blame.markIgnoredLines", "blame.markUnblamableLines"] {
        flag(config, name)?;
    }
    let algorithm = match config_value::text(config, "diff.algorithm")
        .map_err(|odd| odd.unsupported(OPERATION))?
        .map(|word| word.to_ascii_lowercase())
        .as_deref()
    {
        None | Some("myers" | "default") => Algorithm::Myers,
        Some("minimal") => Algorithm::Minimal,
        Some("patience") => Algorithm::Patience,
        Some("histogram") => Algorithm::Histogram,
        Some(other) => {
            return Err(git_error(
                format!(
                    "error: unknown value for config 'diff.algorithm': {other}\nfatal: bad config variable 'diff.algorithm'"
                ),
                128,
            ));
        }
    };
    Ok(Settings {
        show_root: flag(config, "blame.showRoot")?.unwrap_or(false),
        algorithm,
        indent_heuristic: flag(config, "diff.indentHeuristic")?.unwrap_or(true),
        commit_graph: flag(config, "core.commitGraph")?.unwrap_or(true),
    })
}

/// A path setting: `~/` is the home folder, and what is not absolute starts at `top`. `None` for one that is not there
/// and that `:(optional)` before it lets be missing.
pub(super) fn path_of(git: &Git, value: &str, top: &Path) -> Option<PathBuf> {
    let (value, optional) = match value.strip_prefix(":(optional)") {
        Some(rest) => (rest, true),
        None => (value, false),
    };
    let path = match value.strip_prefix("~/").map(|below| (below, crate::network_conn::home_directory(git))) {
        Some((below, Some(home))) => home.join(below),
        _ => top.join(value),
    };
    (!optional || path.exists()).then_some(path)
}

/// The commits that the files of `blame.ignoreRevsFile` list, each with the first file that names it. An error where
/// Git has one: a file that is not there, a line that is no full id.
pub(super) fn ignored(
    git: &Git,
    repo: &Repository,
    config: &Config,
    top: &Path,
    format: Format,
    cancel: &Cancel,
) -> Result<HashMap<Oid, String>> {
    let mut listed = HashMap::new();
    let all = config_value::all(config, "blame.ignorerevsfile").map_err(|odd| odd.unsupported(OPERATION))?;
    for setting in all {
        let Some(value) = setting.value else {
            return Err(git_error("fatal: missing value for 'blame.ignorerevsfile'", 128));
        };
        let name = String::from_utf8(value)
            .map_err(|_| unsupported_error(OPERATION, "blame.ignoreRevsFile names a file that is not text"))?;
        // (an empty value names no file; only the command line's resets the list)
        if name.is_empty() {
            continue;
        }
        let Some(path) = path_of(git, &name, top) else { continue };
        let name = name.strip_prefix(":(optional)").map(str::to_string).unwrap_or(name);
        let cannot = || {
            let full = if name.starts_with("~/") { path.to_string_lossy().into_owned() } else { name.clone() };
            git_error(format!("fatal: could not open object name list: {full}"), 128)
        };
        let file = crate::plain_file::open(&path).map_err(|_| cannot())?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(file, LIST_LIMIT + 1), &mut bytes).map_err(|_| cannot())?;
        if bytes.len() as u64 > LIST_LIMIT {
            return Err(unsupported_error(OPERATION, format!("{name}, the list of ignored commits, is very large")));
        }
        let odb = repo.odb()?;
        for line in bytes.split(|byte| *byte == b'\n') {
            cancel.check()?;
            let line = line.split(|byte| matches!(byte, b'#' | 0)).next().unwrap_or_default().trim_ascii();
            if line.is_empty() {
                continue;
            }
            let id = std::str::from_utf8(line)
                .ok()
                .filter(|text| text.len() == format.hex_len() && text.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .and_then(|text| format.parse(&text.to_ascii_lowercase()).ok())
                .ok_or_else(|| {
                    git_error(format!("fatal: invalid object name: {}", String::from_utf8_lossy(line)), 128)
                })?;
            // an annotated tag stands for its commit; an id that is nowhere is passed over
            let id = match odb.read_header(id) {
                Ok((_, ObjectType::Tag)) => {
                    match repo.find_object(id, None).and_then(|object| object.peel_to_commit()) {
                        Ok(commit) => commit.id(),
                        Err(_) => continue,
                    }
                }
                _ => id,
            };
            listed.entry(id).or_insert_with(|| name.clone());
        }
    }
    Ok(listed)
}
