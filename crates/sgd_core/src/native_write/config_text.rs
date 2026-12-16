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
    (section == "branch" && subsection.as_deref() == Some(name)).then_some(rest)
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

/// Replaces `<common>/config` with what `edit` makes of its text, under `config.lock`. True when the file changed.
pub fn edit_config(
    common_directory: &Path,
    operation: &str,
    edit: impl FnOnce(&str) -> Option<String>,
) -> Result<bool> {
    let path = common_directory.join("config");
    let lock = common_directory.join("config.lock");
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
        Ok(file) => drop(file),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(super::lock_error(operation, "config.lock"));
        }
        Err(e) => return Err(crate::process::git_error(format!("fatal: unable to create config.lock: {e}"), 128)),
    }
    let result = (|| -> Result<bool> {
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(crate::process::git_error(format!("fatal: cannot read config: {e}"), 128)),
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Err(unsupported_error(
                operation.to_string(),
                "the repository's config file is not UTF-8, so its branch settings cannot be moved safely".to_string(),
            ));
        };
        let Some(edited) = edit(&text) else { return Ok(false) };
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&lock)
            .map_err(|e| crate::process::git_error(format!("fatal: cannot write config.lock: {e}"), 128))?;
        std::io::Write::write_all(&mut file, edited.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| crate::process::git_error(format!("fatal: cannot write config.lock: {e}"), 128))?;
        drop(file);
        super::index_txn::rename_with_retry(&lock, &path, Duration::from_millis(300)).map_err(|e| super::fatal(&e))?;
        Ok(true)
    })();
    // after the rename the lock file is gone (and a later writer's lock of the same name is not ours to remove); on any
    // other way out it is ours
    if !matches!(result, Ok(true)) {
        let _ = std::fs::remove_file(&lock);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# top\n[branch \"x\"] rebase\n[branch \"x\"]\n\tremote = origin ; c\n  # inner\n\tmerge = refs/heads/x\n[Branch \"x\"]\n\textra=1\n[core]\n\tbare = false\n";

    #[test]
    fn rename_keeps_everything_else_and_moves_text_after_the_header() {
        let renamed = rename_branch_sections(TEXT, "x", "z").unwrap();
        assert_eq!(
            renamed,
            "# top\n[branch \"z\"]\n\trebase\n[branch \"z\"]\n\tremote = origin ; c\n  # inner\n\tmerge = refs/heads/x\n[Branch \"x\"]\n\textra=1\n[core]\n\tbare = false\n"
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
}
