//! `git remote add` and `git remote set-url` without a Git program: the repository's own `config` file is edited as
//! text, byte for byte the way Git edits it.
//!
//! What Git does, and this does with it (the oracle tests in `tests/native_remote_save.rs` compare the file's bytes):
//! - `remote add <name> <url>` refuses a name that is not a valid reference component ("not a valid remote name",
//!   exit 128) and a remote that is already configured in the repository's own configuration files, the repository
//!   config, the worktree config and what they include (exit 3); it writes `url`, then `fetch =
//!   +refs/heads/*:refs/remotes/<name>/*`;
//! - `remote set-url <name> <url>` refuses a remote that is not configured there (exit 2) and one with several `url`
//!   values in the repository's `config` itself (exit 128); it replaces the one value, or adds the key when the
//!   remote is configured only in another file (an include, `config.worktree`);
//! - a new key goes on a line of its own right after the last entry of the last `[remote "<name>"]` section (after
//!   its header when it has no entry), a new section goes at the end of the file, after a newline that is added when
//!   the file lacks one; a replaced entry loses its whole line, indentation and comment included, and is written as
//!   `\turl = <value>` with a plain `\n`; everything else keeps its bytes, CRLF line ends included;
//! - a value is quoted when it starts or ends with a space or holds `;` or `#`, with `\n`, `\t`, `\b`, `"` and `\`
//!   escaped, the section's name with `"` and `\` escaped.
//!
//! A configuration file this code cannot read the way Git does (a value continued over lines, a legacy `[a.b]`
//! header, a byte order mark, a bad line) is an `Unsupported` error that names it, raised
//! before anything is written. The file is replaced through `config.lock`; a lock somebody else holds is reported and
//! never removed. The address is never part of an error text: it can hold a password.

use crate::Git;
use crate::model::RepositoryLocation;
use crate::native_write::config_text::edit_config;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{ConfigLevel, Repository};
use std::collections::BTreeSet;

const OPERATION: &str = "save the remote";

/// `git remote add` (`add`) or `git remote set-url` of remote `name` to `url`.
pub(crate) fn save_remote(git: &Git, location: &RepositoryLocation, name: &str, url: &str, add: bool) -> Result<()> {
    if let Err(reason) = git.config_context().activate() {
        return Err(unsupported_error(OPERATION, reason.reason().to_string()));
    }
    // (an address can have been typed for the name)
    let shown = crate::config_value::shown_address(name);
    if add && !valid_remote_name(name) {
        return Err(git_error(format!("fatal: '{shown}' is not a valid remote name"), 128));
    }
    if url.chars().any(|c| c.is_control() && c != '\t' && c != '\n') {
        return Err(unsupported_error(OPERATION, "the address holds a control character"));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(unsupported_error(OPERATION, "the remote's name holds a control character"));
    }
    let common = &location.common_directory;
    // the legacy places of a remote (`remotes/<name>`, `branches/<name>`) are read by Git, not by this code
    for legacy in ["remotes", "branches"] {
        if common.join(legacy).join(name).exists() {
            return Err(unsupported_error(
                OPERATION,
                format!("a remote named {shown} is also defined in the legacy `{legacy}` folder"),
            ));
        }
    }
    let configured = configured_in_repository(git, location, name)?;
    if add && configured {
        return Err(git_error(format!("error: remote {shown} already exists."), 3));
    }
    if add {
        refuse_the_folder_of_another(git, location, name)?;
    }
    if !add && !configured {
        return Err(git_error(format!("error: No such remote '{shown}'"), 2));
    }
    let mut failure = None;
    let written = edit_config(common, OPERATION, |text| match edit(text, name, url, add) {
        Ok(edited) => Some(edited),
        Err(error) => {
            failure = Some(error);
            None
        }
    });
    if let Some(error) = failure {
        return Err(error);
    }
    match written? {
        true => Ok(()),
        false => Err(git_error("fatal: unable to read the repository's config file", 128)),
    }
}

/// Whether Git takes a remote as configured in this repository: some `remote.<name>.*` variable comes from the
/// repository's configuration (its `config` or `config.worktree`, or what they include), not from the user's or the
/// system's files.
fn configured_in_repository(git: &Git, location: &RepositoryLocation, name: &str) -> Result<bool> {
    Ok(remotes_configured(git, location)?.contains(&(name.to_string(), true)))
}

/// Every name with a `remote.<name>.*` variable, sorted, and whether that is in the repository's configuration.
fn remotes_configured(git: &Git, location: &RepositoryLocation) -> Result<BTreeSet<(String, bool)>> {
    git.standard_attribute_files_reason().map_err(|decline| unsupported_error(OPERATION, decline.to_string()))?;
    let repo = Repository::open(location.command_directory())
        .map_err(|e| git_error(format!("fatal: {}", crate::config_value::said(&e)), 128))?;
    let config =
        repo.config().map_err(|e| unsupported_error(OPERATION, format!("the configuration cannot be read ({e})")))?;
    if let Some(decline) = crate::native::unreadable_include(&config) {
        return Err(unsupported_error(OPERATION, decline.reason().to_string()));
    }
    let entries = config
        .entries(Some("^remote\\."))
        .map_err(|e| unsupported_error(OPERATION, format!("the configuration cannot be read ({e})")))?;
    let mut found = BTreeSet::new();
    entries
        .for_each(|entry| {
            let Ok(key) = entry.name() else { return };
            let Some((sub, _)) = key.strip_prefix("remote.").and_then(|rest| rest.rsplit_once('.')) else { return };
            found.insert((sub.to_string(), matches!(entry.level(), ConfigLevel::Local | ConfigLevel::Worktree)));
        })
        .map_err(|e| unsupported_error(OPERATION, format!("the configuration cannot be read ({e})")))?;
    Ok(found)
}

/// Refuses a new remote whose folder in `refs/remotes` would be another one's (`Origin` beside `origin`): a fetch of one would write
/// over the branches of the other, and prune them. Git 2.56.1 lets that happen. A pair that is there already stays as it is.
fn refuse_the_folder_of_another(git: &Git, location: &RepositoryLocation, name: &str) -> Result<()> {
    let common = &location.common_directory;
    if crate::ref_store::has_tables(common) {
        return Ok(());
    }
    for (other, _) in remotes_configured(git, location)? {
        let [one, new] = [&other, name].map(|remote| format!("refs/remotes/{remote}/HEAD"));
        if other != name
            && valid_remote_name(&other)
            && crate::same_names::can_be_one_file(&other, name)
            && (crate::same_names::is_one_file(&other, name)
                || crate::ref_store::refs::have_one_file(common, &one, &new)?)
        {
            let [other, name] = [&other, name].map(crate::config_value::shown_address);
            return Err(git_error(
                format!(
                    "error: a remote named '{other}' already exists, and on this disk '{name}' cannot have a folder of its own beside \
                     it for what is fetched; choose another name; nothing was changed"
                ),
                3,
            ));
        }
    }
    Ok(())
}

/// Whether Git takes `name` for a remote: `refs/remotes/<name>/test` has to be a valid name (git-check-ref-format(1)).
pub(crate) fn valid_remote_name(name: &str) -> bool {
    let full = format!("refs/remotes/{name}/test");
    if full.ends_with('.') || full.contains("..") || full.contains("@{") || full == "@" {
        return false;
    }
    for component in full.split('/') {
        if component.is_empty() || component.starts_with('.') || component.ends_with(".lock") {
            return false;
        }
    }
    !full.chars().any(|c| c.is_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\u{7f}'))
}

fn edit(text: &str, name: &str, url: &str, add: bool) -> Result<String> {
    if add {
        let with_url = set_value(text, name, "url", url, true)?;
        return set_value(&with_url, name, "fetch", &format!("+refs/heads/*:refs/remotes/{name}/*"), true);
    }
    set_value(text, name, "url", url, false)
}

/// Sets `remote.<name>.<key>`: replaces its one value, or adds the key (`append`: there is none yet).
fn set_value(text: &str, name: &str, key: &str, value: &str, append: bool) -> Result<String> {
    let parsed = parse(text, name)?;
    let wanted: Vec<&Entry> = parsed.matching.iter().filter(|entry| entry.key == key).collect();
    let line = format!("\t{key} = {}\n", written_value(value));
    let shown = crate::config_value::shown(format!("remote.{name}.{key}").as_bytes());
    if wanted.len() > 1 && !append {
        return Err(git_error(format!("warning: {shown} has multiple values\nfatal: could not set '{shown}'"), 128));
    }
    if let Some(entry) = wanted.first().filter(|_| !append) {
        if !entry.has_value {
            return Err(unsupported_error(OPERATION, format!("{shown} has no value in the config file")));
        }
        let mut out = String::with_capacity(text.len() + line.len() + 1);
        if let Some(header_end) = entry.header_end {
            // `[remote "o"] url = f`: Git cuts the entry from its header, which keeps its line, and writes the new
            // one on a line of its own. A comment or a carriage return on that line is not worked out: refused.
            if text[entry.line_start..entry.line_end].contains(['#', ';', '\r']) {
                return Err(unsupported_error(
                    OPERATION,
                    format!("{shown} is written on its section's header line, with more on that line"),
                ));
            }
            out.push_str(&text[..header_end]);
            out.push('\n');
        } else {
            out.push_str(&text[..entry.line_start]);
        }
        out.push_str(&line);
        out.push_str(&text[entry.line_end..]);
        return Ok(out);
    }
    let mut out = String::with_capacity(text.len() + line.len() + 32);
    match parsed.insert_at {
        Some(at) => {
            out.push_str(&text[..at]);
            if !text[..at].ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&line);
            out.push_str(&text[at..]);
        }
        None => {
            out.push_str(text);
            if !text.is_empty() && !text.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&format!("[remote \"{}\"]\n", escape_subsection(name)));
            out.push_str(&line);
        }
    }
    Ok(out)
}

fn escape_subsection(name: &str) -> String {
    name.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A value as `git config set` spells it in the file.
fn written_value(value: &str) -> String {
    let quote = value.starts_with(' ') || value.ends_with(' ') || value.contains([';', '#']);
    let mut out = String::with_capacity(value.len() + 2);
    if quote {
        out.push('"');
    }
    for c in value.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    if quote {
        out.push('"');
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// reading the file

struct Entry {
    key: String,
    has_value: bool,
    /// Where the section header ends (after its `]`) when this entry is written on the header's line.
    header_end: Option<usize>,
    line_start: usize,
    line_end: usize,
}

struct Parsed {
    /// The entries of the `[remote "<name>"]` sections.
    matching: Vec<Entry>,
    /// Where a new key goes: the end of the line of the last entry of the last such section (its header when it has
    /// no entry); None without such a section.
    insert_at: Option<usize>,
}

fn refuse(what: &str) -> anyhow::Error {
    unsupported_error(OPERATION, format!("the repository's config file has {what}, which cannot be edited safely"))
}

fn parse(text: &str, name: &str) -> Result<Parsed> {
    if text.starts_with('\u{feff}') {
        return Err(refuse("a byte order mark"));
    }
    let mut parsed = Parsed { matching: Vec::new(), insert_at: None };
    let mut in_section = false;
    let mut in_target = false;
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line_start = offset;
        offset += raw.len();
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.contains(['\r', '\0']) {
            return Err(refuse("a stray carriage return or NUL"));
        }
        // a backslash before the end of the line continues it; two are an escaped backslash, which Git reads as one
        // (`url = C:\dir\repo\\` is the value `C:\dir\repo\`), and so on in pairs
        if (line.len() - line.trim_end_matches('\\').len()) % 2 == 1 {
            return Err(refuse("a line that continues on the next one"));
        }
        let rest = line.trim_start_matches([' ', '\t']);
        if rest.is_empty() || rest.starts_with(['#', ';']) {
            continue;
        }
        let mut entry_text = rest;
        let mut header_end = None;
        if let Some(after_bracket) = rest.strip_prefix('[') {
            let (section, subsection, tail) = parse_header(after_bracket)?;
            in_section = true;
            in_target = section.eq_ignore_ascii_case("remote") && subsection.as_deref() == Some(name);
            if in_target {
                parsed.insert_at = Some(offset);
            }
            let after_header = line_start + (tail.as_ptr() as usize - raw.as_ptr() as usize);
            let tail = tail.trim_start_matches([' ', '\t']);
            if tail.is_empty() || tail.starts_with(['#', ';']) {
                continue;
            }
            entry_text = tail;
            header_end = Some(after_header);
        }
        if !in_section {
            return Err(refuse("a variable before its first section"));
        }
        let (key, has_value) = parse_entry(entry_text)?;
        if in_target {
            parsed.matching.push(Entry {
                key: key.to_ascii_lowercase(),
                has_value,
                header_end,
                line_start,
                line_end: offset,
            });
            parsed.insert_at = Some(offset);
        }
    }
    Ok(parsed)
}

/// `name]`, `name "sub"]` after the opening bracket: the section, the subsection and the text after the `]`.
fn parse_header(text: &str) -> Result<(String, Option<String>, &str)> {
    let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(text.len());
    let section = &text[..end];
    if section.is_empty() {
        return Err(refuse("a section header it cannot read"));
    }
    let after = &text[end..];
    if let Some(tail) = after.strip_prefix(']') {
        return Ok((section.to_string(), None, tail));
    }
    if after.starts_with('.') {
        return Err(refuse("a legacy [section.subsection] header"));
    }
    let after = after.trim_start_matches([' ', '\t']);
    let Some(quoted) = after.strip_prefix('"') else { return Err(refuse("a section header it cannot read")) };
    let mut subsection = String::new();
    let mut chars = quoted.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => {
                let Some(tail) = quoted[at + 1..].strip_prefix(']') else {
                    return Err(refuse("a section header it cannot read"));
                };
                return Ok((section.to_string(), Some(subsection), tail));
            }
            '\\' => match chars.next() {
                Some((_, escaped @ ('\\' | '"'))) => subsection.push(escaped),
                _ => return Err(refuse("an escape in a section header it does not handle")),
            },
            c => subsection.push(c),
        }
    }
    Err(refuse("a section header it cannot read"))
}

/// `key`, `key = value`: the key and whether there is a value. Anything Git's parser would reject is refused.
fn parse_entry(text: &str) -> Result<(String, bool)> {
    let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(text.len());
    let key = &text[..end];
    if key.is_empty() || !key.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return Err(refuse("a line it cannot read"));
    }
    let rest = text[end..].trim_start_matches([' ', '\t']);
    if rest.is_empty() {
        return Ok((key.to_string(), false));
    }
    let Some(value) = rest.strip_prefix('=') else { return Err(refuse("a line it cannot read")) };
    check_value(value.trim_start_matches([' ', '\t']))?;
    Ok((key.to_string(), true))
}

/// Git's value grammar: quotes, the escapes `\n \t \b \\ \"`, a comment outside quotes.
fn check_value(value: &str) -> Result<()> {
    let mut quoted = false;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n' | 't' | 'b' | '\\' | '"') => {}
                _ => return Err(refuse("an escape in a value it does not handle")),
            },
            '"' => quoted = !quoted,
            '#' | ';' if !quoted => return Ok(()),
            _ => {}
        }
    }
    if quoted {
        return Err(refuse("a value with an open quote"));
    }
    Ok(())
}
