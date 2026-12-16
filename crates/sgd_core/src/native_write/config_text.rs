//! Moving and removing a branch's `[branch "<name>"]` sections in the repository's own configuration file, as text, the
//! way `git config --rename-section` and `--remove-section` do it (`git branch --move` and `--delete` call those).
//!
//! libgit2 can only set or delete variables one at a time with a value, so it would drop a variable without a value
//! (`[branch "x"] rebase`, which Git reads as true) and leave an empty section behind. Text editing keeps every other
//! line byte for byte, comments included. The file is replaced through `config.lock`, Git's protocol: a lock somebody
//! else holds is reported, never removed.
//!
//! What Git does, and this does with it (the oracle tests compare the resulting file byte for byte):
//! - only sections spelled `[branch "<name>"]` with the section name in lower case and the subsection exactly the old
//!   name are touched;
//! - a renamed section gets the header `[branch "<new>"]`; text that followed the `]` on the same line goes to a line of
//!   its own, indented with a tab;
//! - a removed section is its header line and every line up to the next header, comments inside it included.

use crate::process::unsupported_error;
use anyhow::Result;
use std::path::Path;
use std::time::Duration;

/// `[section "subsection"] rest`: the section, the subsection when there is one, and the text after the `]`.
fn parse_header(line: &str) -> Option<(String, Option<String>, String)> {
    let text = line.trim_start().strip_prefix('[')?;
    let end_of_name = text.find(|c: char| c.is_whitespace() || c == ']')?;
    let section = text[..end_of_name].to_string();
    let rest = text[end_of_name..].trim_start();
    if let Some(after) = rest.strip_prefix(']') {
        return Some((section, None, after.trim_end_matches(['\r', '\n']).to_string()));
    }
    let mut chars = rest.strip_prefix('"')?.chars();
    let mut subsection = String::new();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => subsection.push(chars.next()?),
            c => subsection.push(c),
        }
    }
    let after = chars.as_str().trim_start().strip_prefix(']')?;
    Some((section, Some(subsection), after.trim_end_matches(['\r', '\n']).to_string()))
}

fn is_header(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

fn matches_branch(line: &str, name: &str) -> Option<String> {
    let (section, subsection, rest) = parse_header(line)?;
    // `[branch "x"]`, and the old spelling `[branch.x]`: Git compares the header with `branch.x` as written
    let quoted_form = section == "branch" && subsection.as_deref() == Some(name);
    let dotted_form = subsection.is_none() && section == format!("branch.{name}");
    (quoted_form || dotted_form).then_some(rest)
}

fn quoted(name: &str) -> String {
    name.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `text` with every `[branch "<old>"]` section renamed; None when there is none.
pub fn rename_branch_sections(text: &str, old: &str, new: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 16);
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        match matches_branch(line, old) {
            Some(rest) => {
                changed = true;
                let eol = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
                out.push_str(&format!("[branch \"{}\"]{eol}", quoted(new)));
                if !rest.trim().is_empty() {
                    out.push_str(&format!("\t{}{eol}", rest.trim()));
                }
            }
            None => out.push_str(line),
        }
    }
    changed.then_some(out)
}

/// `text` without the `[branch "<name>"]` sections; None when there is none.
pub fn remove_branch_sections(text: &str, name: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut skipping = false;
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        if is_header(line) {
            skipping = matches_branch(line, name).is_some();
            changed |= skipping;
        }
        if !skipping {
            out.push_str(line);
        }
    }
    changed.then_some(out)
}

/// What a call that set a branch's settings puts back when it fails: the whole file as it was before (`before`) when only
/// this branch's sections differ from it, so that settings the branch had before (a description, say) come back exactly;
/// else, because somebody else changed the file meanwhile, only this branch's sections go. None: nothing to change.
pub fn restore_branch_sections(
    text: &str,
    before: &Option<String>,
    name: &str,
    ours: &[(&str, &str)],
) -> Option<String> {
    let Some(before) = before else { return remove_branch_settings(text, name, ours) };
    let ours_only = remove_branch_sections(text, name).unwrap_or_else(|| text.to_string())
        == remove_branch_sections(before, name).unwrap_or_else(|| before.clone());
    if ours_only { (text != before).then(|| before.clone()) } else { remove_branch_settings(text, name, ours) }
}

/// `text` without the settings `ours` (`key`, `value`) of the `[branch "<name>"]` sections, and without a section that
/// has nothing else left in it: what somebody else wrote there since (a description, a value of another key, another
/// value of the same key) stays. None when nothing matched.
pub fn remove_branch_settings(text: &str, name: &str, ours: &[(&str, &str)]) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    // the section being read: its header, the lines that stay, and whether a line of ours went from it
    let mut header: Option<String> = None;
    let mut kept: Vec<&str> = Vec::new();
    let mut took = false;
    let flush = |out: &mut String, header: &mut Option<String>, kept: &mut Vec<&str>, took: &mut bool| {
        if let Some(header) = header.take() {
            let empty = kept.iter().all(|line| line.trim().is_empty());
            if !(*took && empty) {
                out.push_str(&header);
                kept.iter().for_each(|line| out.push_str(line));
            }
        } else {
            kept.iter().for_each(|line| out.push_str(line));
        }
        kept.clear();
        *took = false;
    };
    for line in text.split_inclusive('\n') {
        if is_header(line) {
            flush(&mut out, &mut header, &mut kept, &mut took);
            if matches_branch(line, name).is_some() {
                header = Some(line.to_string());
            } else {
                out.push_str(line);
            }
            continue;
        }
        if header.is_none() {
            out.push_str(line);
            continue;
        }
        let setting = line.trim().split_once('=').map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim()));
        let is_ours =
            setting.as_ref().is_some_and(|(key, value)| ours.iter().any(|(k, v)| key.as_str() == *k && *value == *v));
        if is_ours {
            took = true;
            changed = true;
        } else {
            kept.push(line);
        }
    }
    flush(&mut out, &mut header, &mut kept, &mut took);
    changed.then_some(out)
}

/// `<common>/config` under its `config.lock`: the text is read while the lock is ours, and what replaces it is
/// written into the lock and renamed over the file, keeping the file's mode. Dropped without [`ConfigEdit::commit`]
/// the lock is removed and the file is as it was. A lock somebody else holds is reported, never removed.
pub struct ConfigEdit {
    path: std::path::PathBuf,
    lock: std::path::PathBuf,
    text: Option<String>,
    done: bool,
}

impl Drop for ConfigEdit {
    fn drop(&mut self) {
        // after the rename the lock file is gone (and a later writer's lock of the same name is not ours to remove);
        // on any other way out it is ours
        if !self.done {
            let _ = std::fs::remove_file(&self.lock);
        }
    }
}

impl ConfigEdit {
    /// Takes `config.lock` and reads the config. A file that is not UTF-8 is refused (nothing changed).
    pub fn begin(common_directory: &Path, operation: &str) -> Result<ConfigEdit> {
        let path = common_directory.join("config");
        let lock = common_directory.join("config.lock");
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(file) => drop(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(super::lock_error(operation, "config.lock"));
            }
            Err(e) => {
                return Err(crate::process::git_error(format!("fatal: unable to create config.lock: {e}"), 128));
            }
        }
        let mut edit = ConfigEdit { path, lock, text: None, done: false };
        match std::fs::read(&edit.path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => edit.text = Some(text),
                Err(_) => {
                    return Err(unsupported_error(
                        operation.to_string(),
                        "the repository's config file is not UTF-8, so its branch settings cannot be moved safely; \
                         nothing was changed"
                            .to_string(),
                    ));
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(crate::process::git_error(
                    format!("fatal: cannot read config: {e}; nothing was changed"),
                    128,
                ));
            }
        }
        Ok(edit)
    }

    /// The text of the config as it is now (empty when there is no file).
    pub fn text(&self) -> &str {
        self.text.as_deref().unwrap_or("")
    }

    /// Replaces the config with `text`. The lock is released either way.
    pub fn commit(mut self, text: &str) -> Result<()> {
        let io = |e: std::io::Error| crate::process::git_error(format!("fatal: cannot write config.lock: {e}"), 128);
        let mut file = std::fs::OpenOptions::new().write(true).truncate(true).open(&self.lock).map_err(io)?;
        std::io::Write::write_all(&mut file, text.as_bytes()).and_then(|()| file.sync_all()).map_err(io)?;
        drop(file);
        // the new file keeps the mode of the old one (a config made private stays private)
        if let Ok(meta) = std::fs::metadata(&self.path) {
            let _ = std::fs::set_permissions(&self.lock, meta.permissions());
        }
        super::index_txn::rename_with_retry(&self.lock, &self.path, Duration::from_millis(300))
            .map_err(|e| super::fatal(&e))?;
        self.done = true;
        Ok(())
    }
}

/// Replaces `<common>/config` with what `edit` makes of its text, under `config.lock`. True when the file changed.
pub fn edit_config(
    common_directory: &Path,
    operation: &str,
    edit: impl FnOnce(&str) -> Option<String>,
) -> Result<bool> {
    let held = ConfigEdit::begin(common_directory, operation)?;
    let Some(edited) = edit(held.text()) else { return Ok(false) };
    held.commit(&edited)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# top\n[branch.x]\n\tdotted = 1\n[branch \"x\"] rebase\n[branch \"x\"]\n\tremote = origin ; c\n  # inner\n\tmerge = refs/heads/x\n[Branch \"x\"]\n\textra=1\n[core]\n\tbare = false\n";

    #[test]
    fn rename_keeps_everything_else_and_moves_text_after_the_header() {
        let renamed = rename_branch_sections(TEXT, "x", "z").unwrap();
        assert_eq!(
            renamed,
            "# top\n[branch \"z\"]\n\tdotted = 1\n[branch \"z\"]\n\trebase\n[branch \"z\"]\n\tremote = origin ; c\n  # inner\n\tmerge = refs/heads/x\n[Branch \"x\"]\n\textra=1\n[core]\n\tbare = false\n"
        );
        assert_eq!(rename_branch_sections(TEXT, "nope", "z"), None);
    }

    #[test]
    fn remove_takes_the_header_and_what_follows_up_to_the_next_header() {
        assert_eq!(
            remove_branch_sections(TEXT, "x").unwrap(),
            "# top\n[Branch \"x\"]\n\textra=1\n[core]\n\tbare = false\n"
        );
    }

    #[test]
    fn headers_with_escapes_and_no_subsection_parse() {
        assert_eq!(parse_header("[branch \"a\\\"b\"]"), Some(("branch".into(), Some("a\"b".into()), String::new())));
        assert_eq!(parse_header("  [core]\n"), Some(("core".into(), None, String::new())));
        assert_eq!(parse_header("name = value"), None);
        assert_eq!(quoted("a\"b\\c"), "a\\\"b\\\\c");
    }

    const OURS: [(&str, &str); 2] = [("remote", "origin"), ("merge", "refs/heads/topic")];

    /// F2's race (review of T5c): somebody else changed the file between our settings and our undo. Only our two
    /// settings go; what the branch had before, and what the other writer added, stays.
    #[test]
    fn an_undo_after_another_writer_changed_the_file_takes_out_only_our_settings() {
        let before = "[core]\n\tbare = false\n[branch \"x\"]\n\tdescription = keep me\n".to_string();
        let now = "[core]\n\tbare = false\n\tfileMode = true\n[branch \"x\"]\n\tdescription = keep me\n\tremote = origin\n\tmerge = refs/heads/topic\n";
        let undone = restore_branch_sections(now, &Some(before), "x", &OURS).unwrap();
        assert_eq!(undone, "[core]\n\tbare = false\n\tfileMode = true\n[branch \"x\"]\n\tdescription = keep me\n");
    }

    #[test]
    fn an_undo_keeps_what_another_writer_put_in_a_section_that_did_not_exist_before() {
        let now = "[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n\tdescription = theirs\n[branch \"y\"]\n\tremote = origin\n";
        let undone = restore_branch_sections(now, &None, "x", &OURS).unwrap();
        assert_eq!(undone, "[branch \"x\"]\n\tdescription = theirs\n[branch \"y\"]\n\tremote = origin\n");
        // with nothing else in the section, the section goes too, and a value of ours that somebody changed stays
        let now = "[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/other\n";
        assert_eq!(
            restore_branch_sections(now, &None, "x", &OURS).unwrap(),
            "[branch \"x\"]\n\tmerge = refs/heads/other\n"
        );
        let now = "[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n";
        assert_eq!(restore_branch_sections(now, &None, "x", &OURS).unwrap(), "");
    }
}
