//! Moving and removing a branch's `[branch "<name>"]` sections in the repository's own configuration file, as text, the
//! way `git config --rename-section` and `--remove-section` do it (`git branch --move` and `--delete` call those).
//!
//! libgit2 can only set or delete variables one at a time with a value, so it would drop a variable without a value
//! (`[branch "x"] rebase`, which Git reads as true) and leave an empty section behind. Text editing keeps every other
//! line byte for byte, comments included. The file is replaced through `config.lock`, Git's protocol: a lock somebody
//! else holds is reported, never removed.
//!
//! Git does not ask a configuration file to be UTF-8 (a name may be in Latin-1), and neither does this. The functions
//! here work on the file's text as [`decode`] gives it: valid UTF-8 stays itself, so names and values compare as they
//! are, and every other byte is a character of its own that [`encode`] turns back into that byte.
//!
//! What Git does, and this does with it (the oracle tests compare the resulting file byte for byte):
//! - only sections spelled `[branch "<name>"]` with the section name in lower case and the subsection exactly the old
//!   name are touched;
//! - a renamed section gets the header `[branch "<new>"]`; text that followed the `]` on the same line goes to a line of
//!   its own, indented with a tab;
//! - a removed section is its header line and every line up to the next header, comments inside it included.

use anyhow::Result;
use std::path::Path;
use std::time::Duration;

/// Where the characters that stand for bytes outside UTF-8 begin (byte `b` is `BYTE + b`): the end of the last private
/// use plane, which no text uses. A file that has one of them all the same keeps its bytes too.
const BYTE: u32 = 0x10_FF00;

fn stands_for_a_byte(c: char) -> bool {
    (BYTE + 0x80..=BYTE + 0xFF).contains(&u32::from(c))
}

fn byte_character(byte: u8) -> char {
    char::from_u32(BYTE + u32::from(byte)).unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// The text of a configuration file of any bytes (see the module's head). Never shown to anybody as it is.
fn decode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if stands_for_a_byte(c) {
                text.extend(c.encode_utf8(&mut [0; 4]).bytes().map(byte_character));
            } else {
                text.push(c);
            }
        }
        text.extend(chunk.invalid().iter().map(|&byte| byte_character(byte)));
    }
    text
}

/// The bytes of a text that [`decode`] gave, edited or not.
fn encode(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        if stands_for_a_byte(c) {
            bytes.push((u32::from(c) - BYTE) as u8);
        } else {
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    bytes
}

/// The configuration file at `file` as the functions here take it; None when there is no file. For what a caller keeps
/// to compare with [`ConfigEdit::text`] later, or to put back.
pub fn read_text(file: &Path) -> Result<Option<String>> {
    match std::fs::read(file) {
        Ok(bytes) => Ok(Some(decode(&bytes))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(crate::process::git_error(format!("fatal: cannot read config: {e}; nothing was changed"), 128)),
    }
}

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
    matches_section(line, "branch", name)
}

fn matches_section(line: &str, wanted: &str, name: &str) -> Option<String> {
    let (section, subsection, rest) = parse_header(line)?;
    // `[branch "x"]`, and the old spelling `[branch.x]`: Git compares the header with `branch.x` as written
    let quoted_form = section == wanted && subsection.as_deref() == Some(name);
    let dotted_form = subsection.is_none() && section == format!("{wanted}.{name}");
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
                // as Git writes it (`store_write_section`): the header ends with LF whatever the file's lines end with,
                // and what followed the old header goes to a line of its own as it was
                out.push_str(&format!("[branch \"{}\"]\n", quoted(new)));
                if !rest.trim().is_empty() {
                    let eol = &line[line.trim_end_matches(['\r', '\n']).len()..];
                    out.push_str(&format!("\t{}{eol}", rest.trim_start()));
                }
            }
            None => out.push_str(line),
        }
    }
    changed.then_some(out)
}

/// `text` without the `[branch "<name>"]` sections; None when there is none.
pub fn remove_branch_sections(text: &str, name: &str) -> Option<String> {
    remove_sections(text, "branch", name)
}

/// `text` without the `[<section> "<name>"]` sections, as `git config --remove-section` leaves it (`git submodule deinit`
/// and `git rm` do that with `submodule`); None when there is none.
pub fn remove_sections(text: &str, section: &str, name: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut skipping = false;
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        if is_header(line) {
            skipping = matches_section(line, section, name).is_some();
            changed |= skipping;
        }
        if !skipping {
            out.push_str(line);
        }
    }
    changed.then_some(out)
}

/// What a call that set a branch's settings puts back when it fails. `before` is the file as it was before our settings
/// and `after` the file right after them. When the file is still `after`, nobody else touched it: `before` comes back
/// exactly. Otherwise somebody else changed it meanwhile (in any section, this branch's included), and only what we
/// added goes: our settings are taken out, a value of the same key that the branch had before comes back in its place,
/// and everything else stays. None: nothing to change.
pub fn restore_branch_sections(
    text: &str,
    before: &Option<String>,
    after: &Option<String>,
    name: &str,
    ours: &[(&str, &str)],
) -> Option<String> {
    restore_sections(text, before, after, ("branch", name), ours)
}

/// `restore_branch_sections` for the sections `[<section> "<name>"]`. The values of `ours` are as the file has them
/// ([`section_value`]).
pub fn restore_sections(
    text: &str,
    before: &Option<String>,
    after: &Option<String>,
    of: (&str, &str),
    ours: &[(&str, &str)],
) -> Option<String> {
    if let (Some(before), Some(after)) = (before, after)
        && text == after
    {
        return (text != before).then(|| before.clone());
    }
    let previous: Vec<Option<String>> =
        ours.iter().map(|(key, _)| before.as_deref().and_then(|before| section_value(before, of, key))).collect();
    remove_settings_with(text, of, ours, &previous)
}

/// The settings of ours that are still in `text` with another value (somebody else changed them): named by the caller.
/// The value is with it only when it cannot be an address, which can hold a password (`branch.<name>.remote` takes one).
pub fn changed_by_others(text: &str, name: &str, ours: &[(&str, &str)]) -> Vec<String> {
    changed_in_sections(text, ("branch", name), ours)
}

/// `changed_by_others` for the sections `[<section> "<name>"]`.
pub fn changed_in_sections(text: &str, of: (&str, &str), ours: &[(&str, &str)]) -> Vec<String> {
    let mut found = Vec::new();
    for (key, value) in ours {
        if let Some(now) = section_value(text, of, key)
            && now != *value
        {
            let setting = format!("{}.{}.{key}", of.0, of.1);
            let address = key.eq_ignore_ascii_case("url") || now.contains([':', '@']);
            found.push(match address {
                true => setting,
                false => format!("{setting} = {}", now.replace(stands_for_a_byte, "\u{FFFD}")),
            });
        }
    }
    found
}

/// The last value of `key` in the `[<section> "<name>"]` sections of `text`, as it is written (with its quotes).
pub fn section_value(text: &str, (section, name): (&str, &str), key: &str) -> Option<String> {
    let mut inside = false;
    let mut found = None;
    for line in text.split_inclusive('\n') {
        if is_header(line) {
            inside = matches_section(line, section, name).is_some();
            continue;
        }
        if inside
            && let Some((k, v)) = line.trim().split_once('=')
            && k.trim().eq_ignore_ascii_case(key)
        {
            found = Some(v.trim().to_string());
        }
    }
    found
}

/// `text` without the settings `ours` (`key`, `value`) of the `[branch "<name>"]` sections, and without a section that
/// has nothing else left in it: what somebody else wrote there since (a description, a value of another key, another
/// value of the same key) stays. None when nothing matched.
pub fn remove_branch_settings(text: &str, name: &str, ours: &[(&str, &str)]) -> Option<String> {
    remove_settings_with(text, ("branch", name), ours, &[])
}

/// `remove_branch_settings`, where a setting of ours that replaced a value the branch had before (`previous`, one
/// entry for each of `ours`) puts that value back in its place.
fn remove_settings_with(
    text: &str,
    (section, name): (&str, &str),
    ours: &[(&str, &str)],
    previous: &[Option<String>],
) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    // the section being read: its header, the lines that stay, and whether a line of ours went from it
    let mut header: Option<String> = None;
    let mut kept: Vec<std::borrow::Cow<'_, str>> = Vec::new();
    let mut took = false;
    let flush =
        |out: &mut String, header: &mut Option<String>, kept: &mut Vec<std::borrow::Cow<'_, str>>, took: &mut bool| {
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
            if matches_section(line, section, name).is_some() {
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
        let matched =
            setting.as_ref().and_then(|(key, value)| ours.iter().position(|(k, v)| key.as_str() == *k && *value == *v));
        if let Some(at) = matched {
            took = true;
            changed = true;
            if let Some(Some(value)) = previous.get(at) {
                let eol = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
                let key = line.trim().split_once('=').map(|(key, _)| key.trim()).unwrap_or(ours[at].0);
                kept.push(std::borrow::Cow::Owned(format!("\t{key} = {value}{eol}")));
            }
        } else {
            kept.push(std::borrow::Cow::Borrowed(line));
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
    /// Takes `config.lock` and reads the config.
    pub fn begin(common_directory: &Path, operation: &str) -> Result<ConfigEdit> {
        ConfigEdit::begin_file(&common_directory.join("config"), operation)
    }

    /// `begin` for the configuration file at `file`. Through a link it is the file named that is locked and replaced,
    /// as Git's lock does it, and the link stays.
    pub fn begin_file(file: &Path, operation: &str) -> Result<ConfigEdit> {
        let path = match std::fs::symlink_metadata(file) {
            Ok(meta) if meta.file_type().is_symlink() => std::fs::canonicalize(file)
                .map_err(|e| crate::process::git_error(format!("fatal: cannot read config: {e}"), 128))?,
            _ => file.to_path_buf(),
        };
        let mut lock = path.clone().into_os_string();
        lock.push(".lock");
        let lock = std::path::PathBuf::from(lock);
        let name = lock.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match super::lock_file::create_exclusive(&lock) {
            Ok(file) => drop(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(super::lock_error(operation, name));
            }
            Err(e) => {
                return Err(crate::process::git_error(format!("fatal: unable to create {name}: {e}"), 128));
            }
        }
        let mut edit = ConfigEdit { path, lock, text: None, done: false };
        super::failpoint("config:read").map_err(|e| {
            crate::process::git_error(format!("fatal: cannot read config: {e}; nothing was changed"), 128)
        })?;
        match std::fs::read(&edit.path) {
            Ok(bytes) => edit.text = Some(decode(&bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(crate::process::git_error(
                    format!("fatal: cannot read config: {e}; nothing was changed"),
                    128,
                ));
            }
        }
        // a file Git would not read is not edited: Git's own commands stop there too
        if events(edit.text(), "a.b").is_none() {
            return Err(crate::process::unsupported_error(
                operation.to_string(),
                format!("bad config file {}, which Git would not read; nothing was changed", edit.path.display()),
            ));
        }
        Ok(edit)
    }

    /// The text of the config as it is now (empty when there is no file).
    pub fn text(&self) -> &str {
        self.text.as_deref().unwrap_or("")
    }

    /// The text with `settings` (whole names, values) set, as libgit2 writes them. Nothing is replaced yet. It is worked
    /// out in a copy that only this user can read: libgit2 gives a file it writes the usual mode, a private one too.
    pub fn with(&self, settings: &[(&str, &str)]) -> Result<String> {
        let io = |e: std::io::Error| crate::process::git_error(format!("fatal: cannot copy the config: {e}"), 128);
        let folder = PrivateFolder::new().map_err(io)?;
        let copy = folder.0.join("config");
        // (what libgit2 says about the file names the copy)
        let fatal = |error: git2::Error| {
            let (at, own) = (copy.display().to_string(), self.path.display().to_string());
            let message = error.message().replace(&at, &own).replace(&at.replace('\\', "/"), &own);
            crate::process::git_error(format!("fatal: {message}"), 128)
        };
        // Git writes the key into this file whatever a file it includes says; libgit2 refuses, so it does not see them
        let hidden = hide_includes(self.text());
        std::fs::write(&copy, encode(&hidden)).map_err(io)?;
        let mut config = git2::Config::open(&copy).map_err(fatal)?;
        for (key, value) in settings {
            config.set_str(key, value).map_err(fatal)?;
        }
        drop(config);
        std::fs::read(&copy).map(|bytes| decode(&bytes).replace(HIDDEN, "[")).map_err(io)
    }

    /// Whether the file is there.
    pub fn exists(&self) -> bool {
        self.text.is_some()
    }

    /// Deletes the file. The lock is released either way.
    pub fn remove(self) -> Result<()> {
        std::fs::remove_file(&self.path)
            .map_err(|e| crate::process::git_error(format!("fatal: cannot remove {}: {e}", self.path.display()), 128))
    }

    /// Replaces the config with `text`. The lock is released either way.
    /// `commit`, for an operation that can still fail and then takes it back.
    pub fn commit_kept(self, text: &str) -> Result<Written> {
        let before = self.exists().then(|| self.text().to_string());
        let file = self.path.clone();
        self.commit(text)?;
        Ok(Written { file, before, after: text.to_string() })
    }

    pub fn commit(mut self, text: &str) -> Result<()> {
        let io = |e: std::io::Error| crate::process::git_error(format!("fatal: cannot write config.lock: {e}"), 128);
        let mut file = std::fs::OpenOptions::new().write(true).truncate(true).open(&self.lock).map_err(io)?;
        // the new file keeps the mode of the old one (a config made private stays private), from before it has any text
        if let Ok(meta) = std::fs::metadata(&self.path)
            && std::fs::metadata(&self.lock).map_err(io)?.permissions() != meta.permissions()
        {
            std::fs::set_permissions(&self.lock, meta.permissions()).map_err(io)?;
        }
        std::io::Write::write_all(&mut file, &encode(text)).and_then(|()| file.sync_all()).map_err(io)?;
        drop(file);
        super::failpoint("config:written").map_err(io)?;
        super::index_txn::rename_with_retry(&self.lock, &self.path, Duration::from_millis(300))
            .map_err(|e| super::fatal(&e))?;
        self.done = true;
        Ok(())
    }
}

/// A configuration file that one edit, under one lock, changed: what it found and what it left. For an operation that can
/// still fail later and then takes its settings back beside whatever other programs have written since.
pub struct Written {
    file: std::path::PathBuf,
    /// None: there was no file.
    before: Option<String>,
    after: String,
}

impl Written {
    /// Sets what `settings` answers (whole names, values); it is asked with the lock held.
    pub fn write<'a>(
        file: &Path,
        operation: &str,
        settings: impl FnOnce(&str) -> Result<Vec<(&'a str, &'a str)>>,
    ) -> Result<Written> {
        let held = ConfigEdit::begin_file(file, operation)?;
        let before = held.exists().then(|| held.text().to_string());
        let after = held.with(&settings(held.text())?)?;
        held.commit(&after)?;
        Ok(Written { file: file.to_path_buf(), before, after })
    }

    /// The remote and the branch that `branch.<name>` follows, set in `<common>/config`.
    pub fn upstream(common: &Path, operation: &str, name: &str, remote: &str, merge: &str) -> Result<Written> {
        let [remote_key, merge_key] = ["remote", "merge"].map(|key| format!("branch.{name}.{key}"));
        Written::write(&common.join("config"), operation, |_| Ok(vec![(&remote_key, remote), (&merge_key, merge)]))
    }

    /// The file as it was, when it still is what this edit left. Otherwise somebody else has written it: it stays, with
    /// `what` in it, and is named.
    pub fn take_back_whole(&self, operation: &str, what: &str) -> Option<String> {
        let shown = self.file.file_name().unwrap_or_default().display().to_string();
        let held = match ConfigEdit::begin_file(&self.file, operation) {
            Ok(held) => held,
            Err(error) => return Some(format!("{shown} still has {what}: {error:#}")),
        };
        if held.text() != self.after {
            return held.exists().then(|| {
                format!("{shown} was changed by another program meanwhile and was left as it is, with {what}")
            });
        }
        let done = match &self.before {
            Some(before) => held.commit(before),
            None => held.remove(),
        };
        done.err().map(|error| format!("{shown} could not be put back as it was: {error:#}"))
    }

    /// The file as it was, when it still is what this edit left. Otherwise only the settings `keys` of the section `of`
    /// that this edit changed and that still have its values go, or become again what they were. What stays is named.
    pub fn take_back_settings(&self, operation: &str, of: (&str, &str), keys: &[&str]) -> Vec<String> {
        let mut ours = Vec::new();
        for key in keys {
            let value = section_value(&self.after, of, key);
            if value != self.before.as_deref().and_then(|before| section_value(before, of, key)) {
                ours.extend(value.map(|value| (*key, value)));
            }
        }
        let ours: Vec<(&str, &str)> = ours.iter().map(|(key, value)| (*key, value.as_str())).collect();
        let mut left = Vec::new();
        let edited = ConfigEdit::begin_file(&self.file, operation).and_then(|held| {
            left.extend(changed_in_sections(held.text(), of, &ours).into_iter().map(|now| {
                format!("{now} in the repository's configuration was set by another program meanwhile and stays")
            }));
            match restore_sections(held.text(), &self.before, &Some(self.after.clone()), of, &ours) {
                Some(text) => held.commit(&text),
                None => Ok(()),
            }
        });
        if let Err(error) = edited {
            for (key, _) in &ours {
                left.push(format!("{}.{}.{key} is still in the repository's configuration: {error:#}", of.0, of.1));
            }
        }
        left
    }
}

/// `error` with what an undo had to leave, when that is anything (a Git-worded error keeps its exit code).
pub(crate) fn with_left(error: anyhow::Error, left: &[String]) -> anyhow::Error {
    if left.is_empty() {
        return error;
    }
    let note = format!("Left behind: {}.", left.join("; "));
    match error.downcast_ref::<crate::GitError>() {
        Some(git) => crate::process::git_error(format!("{}\n\n{note}", git.message), git.exit_code),
        None => {
            let note = format!("{error}\n\n{note}");
            error.context(note)
        }
    }
}

/// What stands for the `[` of a hidden header: the start of a section name that nobody else uses.
const HIDDEN: &str = "[simplegit-hidden-";

/// `text` with every `[include]` and `[includeIf "..."]` header renamed (`HIDDEN`), so that a reader opens no other file.
fn hide_includes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let name = line.trim_start().strip_prefix('[').unwrap_or("");
        let name = name.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.')).next().unwrap_or("");
        match name.eq_ignore_ascii_case("include") || name.eq_ignore_ascii_case("includeif") {
            true => out.push_str(&line.replacen('[', HIDDEN, 1)),
            false => out.push_str(line),
        }
    }
    out
}

/// A new folder for temporary files that only this user can open; it goes with its content.
struct PrivateFolder(std::path::PathBuf);

impl PrivateFolder {
    fn new() -> std::io::Result<PrivateFolder> {
        let path = std::env::temp_dir().join(format!("simplegit-config-{}", crate::revisions::unique_name()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&path)?;
        Ok(PrivateFolder(path))
    }
}

impl Drop for PrivateFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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

/// One event of Git's config parser (`config.c`: `do_event`, `store_aux_event`): what it is and its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A header; `keys` when it is the section of the key being unset.
    Section {
        keys: bool,
    },
    /// A variable with its value, its line's end and any continuation lines; `matched` when it is the key.
    Entry {
        matched: bool,
    },
    Whitespace,
    Comment,
}

#[derive(Debug, Clone, Copy)]
struct Event {
    kind: Kind,
    begin: usize,
    end: usize,
}

/// Git's `get_next_char` over bytes: a CR before an LF is read as the LF; past the end, `\n` with `eof` set.
struct Source<'a> {
    bytes: &'a [u8],
    at: usize,
    eof: bool,
}

impl Source<'_> {
    fn next(&mut self) -> u8 {
        let Some(&c) = self.bytes.get(self.at) else {
            self.eof = true;
            return b'\n';
        };
        self.at += 1;
        if c == b'\r' && self.bytes.get(self.at) == Some(&b'\n') {
            self.at += 1;
            return b'\n';
        }
        c
    }
}

/// Git's `isspace` (`sane_ctype`): space, tab, LF and CR.
fn git_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

fn key_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-'
}

/// The section name of a header whose `[` was read (`get_base_var`, `get_extended_base_var`): lower case, with `.`
/// and the subsection after it for `[section "subsection"]`. None where Git reports a bad config line.
fn section_name(source: &mut Source<'_>) -> Option<String> {
    let mut name = String::new();
    loop {
        let c = source.next();
        if source.eof {
            return None;
        }
        if c == b']' {
            return (!name.is_empty()).then_some(name);
        }
        if git_space(c) {
            let mut c = c;
            loop {
                if c == b'\n' {
                    return None;
                }
                c = source.next();
                if !git_space(c) {
                    break;
                }
            }
            if c != b'"' {
                return None;
            }
            let mut subsection = Vec::new();
            loop {
                let mut c = source.next();
                if c == b'\n' {
                    return None;
                }
                if c == b'"' {
                    break;
                }
                if c == b'\\' {
                    c = source.next();
                    if c == b'\n' {
                        return None;
                    }
                }
                subsection.push(c);
            }
            if source.next() != b']' {
                return None;
            }
            return Some(format!("{name}.{}", String::from_utf8_lossy(&subsection)));
        }
        if !key_char(c) && c != b'.' {
            return None;
        }
        name.push(c.to_ascii_lowercase() as char);
    }
}

/// Reads a variable whose first letter `first` was read (`get_value`, `parse_value`), up to and with the end of its
/// line; its name in lower case. None where Git reports a bad config line.
fn entry_name(source: &mut Source<'_>, first: u8) -> Option<String> {
    let mut name = String::from(first.to_ascii_lowercase() as char);
    let mut c;
    loop {
        c = source.next();
        if source.eof || !key_char(c) {
            break;
        }
        name.push(c.to_ascii_lowercase() as char);
    }
    while c == b' ' || c == b'\t' {
        c = source.next();
    }
    if c == b'\n' {
        return Some(name);
    }
    if c != b'=' {
        return None;
    }
    let (mut quote, mut comment) = (false, false);
    loop {
        let c = source.next();
        if c == b'\n' {
            return (!quote).then_some(name);
        }
        if comment || (git_space(c) && !quote) {
            continue;
        }
        if !quote && (c == b';' || c == b'#') {
            comment = true;
            continue;
        }
        if c == b'\\' {
            match source.next() {
                b'\n' | b't' | b'b' | b'n' | b'\\' | b'"' => continue,
                _ => return None,
            }
        }
        if c == b'"' {
            quote = !quote;
        }
    }
}

/// The events of Git's config parser over `text`, for unsetting `key` (lower case, `section.name`). None where Git
/// would not read the file.
fn events(text: &str, key: &str) -> Option<Vec<Event>> {
    let (section, _) = key.rsplit_once('.')?;
    let mut source = Source { bytes: text.as_bytes(), at: 0, eof: false };
    if source.bytes.starts_with(b"\xef\xbb\xbf") {
        source.at = 3;
    } else if source.bytes.starts_with(b"\xef") {
        return None;
    }
    let mut events = Vec::new();
    // the event being read, and the section the variables belong to
    let mut open: Option<Event> = None;
    let mut current = String::new();
    let mut comment = false;
    // `do_event`: the event before ends where this one begins; white space after white space is one event
    fn begin(events: &mut Vec<Event>, open: &mut Option<Event>, kind: Kind, offset: usize) {
        if kind == Kind::Whitespace && open.is_some_and(|event| event.kind == Kind::Whitespace) {
            return;
        }
        if let Some(mut event) = open.take() {
            event.end = offset;
            events.push(event);
        }
        *open = Some(Event { kind, begin: offset, end: offset });
    }
    loop {
        let c = source.next();
        let offset = source.at.saturating_sub(1);
        if c == b'\n' {
            if source.eof {
                if let Some(mut event) = open.take() {
                    event.end = source.bytes.len();
                    events.push(event);
                }
                return Some(events);
            }
            begin(&mut events, &mut open, Kind::Whitespace, offset);
            comment = false;
            continue;
        }
        if comment {
            continue;
        }
        if git_space(c) {
            begin(&mut events, &mut open, Kind::Whitespace, offset);
        } else if c == b'#' || c == b';' {
            begin(&mut events, &mut open, Kind::Comment, offset);
            comment = true;
        } else if c == b'[' {
            begin(&mut events, &mut open, Kind::Section { keys: false }, offset);
            current = section_name(&mut source)?;
            let keys = current == section;
            open = open.map(|event| Event { kind: Kind::Section { keys }, ..event });
        } else if c.is_ascii_alphabetic() {
            begin(&mut events, &mut open, Kind::Entry { matched: false }, offset);
            let name = entry_name(&mut source, c)?;
            let matched = format!("{current}.{name}") == key;
            open = open.map(|event| Event { kind: Kind::Entry { matched }, ..event });
        } else {
            return None;
        }
    }
}

/// Git's `maybe_remove_section`: when the entry `seen[*at]` and the ones after it in `seen` are all the variables of
/// their section and no comment is in or around it, the whole section goes (`begin`..`end` grow to cover it, `at`
/// moves past the entries it took).
fn maybe_remove_section(events: &[Event], seen: &[usize], begin: &mut usize, end: &mut usize, at: &mut usize) {
    let mut taken = *at;
    let mut section_seen = false;
    let mut i = seen[taken];
    while i > 0 {
        match events[i - 1].kind {
            Kind::Comment => return,
            Kind::Entry { .. } => {
                if !section_seen {
                    return;
                }
                break;
            }
            Kind::Section { keys } => {
                if !keys {
                    break;
                }
                section_seen = true;
            }
            Kind::Whitespace => {}
        }
        i -= 1;
    }
    let from = events[i].begin;
    let mut i = seen[taken] + 1;
    while i < events.len() {
        match events[i].kind {
            Kind::Comment => return,
            Kind::Section { keys: true } | Kind::Whitespace => {}
            Kind::Section { keys: false } => break,
            Kind::Entry { .. } => {
                taken += 1;
                if !(taken < seen.len() && i == seen[taken]) {
                    return;
                }
            }
        }
        i += 1;
    }
    *at = taken;
    *begin = from;
    *end = if i < events.len() { events[i].begin } else { events[events.len() - 1].end };
}

/// How many variables named `key` (as for [`unset_all`]) `text` has; None where Git would not read the file.
pub fn count_of(text: &str, key: &str) -> Option<usize> {
    Some(events(text, key)?.iter().filter(|event| event.kind == Kind::Entry { matched: true }).count())
}

/// `text` as `git config --unset-all <key>` leaves it (`git_config_set_multivar_in_file_gently` with no value, Git
/// 2.18 and later): every variable named `key` (lower case, `section.name`) is removed with the white space before
/// it on its line, and a section left with nothing in it goes too unless a comment is in or around it; text left
/// before a cut ends its line. None when no variable has that name; Err when Git would not read the file.
pub fn unset_all(text: &str, key: &str) -> std::result::Result<Option<String>, String> {
    let events = events(text, key).ok_or_else(|| "Git reports a bad line in the configuration file".to_string())?;
    let seen: Vec<usize> = (0..events.len()).filter(|&i| events[i].kind == Kind::Entry { matched: true }).collect();
    if seen.is_empty() {
        return Ok(None);
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let (mut copy_begin, mut at) = (0usize, 0usize);
    while at < seen.len() {
        let event = events[seen[at]];
        let (mut copy_end, mut replace_end) = (event.begin, event.end);
        maybe_remove_section(&events, &seen, &mut copy_end, &mut replace_end, &mut at);
        while copy_end > 0 && git_space(bytes[copy_end - 1]) && bytes[copy_end - 1] != b'\n' {
            copy_end -= 1;
        }
        // what stays before the cut ends its line
        let new_line = copy_end > 0 && bytes[copy_end - 1] != b'\n';
        if copy_end > copy_begin {
            out.extend_from_slice(&bytes[copy_begin..copy_end]);
            if new_line {
                out.push(b'\n');
            }
        }
        copy_begin = replace_end;
        at += 1;
    }
    if copy_begin < bytes.len() {
        out.extend_from_slice(&bytes[copy_begin..]);
    }
    String::from_utf8(out).map(Some).map_err(|_| "the configuration file is not UTF-8".to_string())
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
    fn bytes_outside_utf_8_come_back_as_they_were() {
        // Latin-1, a cut UTF-8 sequence, a surrogate's bytes, real UTF-8, and a character of the range used for bytes
        let mut bytes = b"[a]\n\tname = J\xf6rg \xc9\x80 \xe2\x82 \xed\xa0\x80 \xff\n".to_vec();
        bytes.extend_from_slice("\u{e9}\u{10FFC3}\u{FFFD}\n".as_bytes());
        let text = decode(&bytes);
        assert_eq!(encode(&text), bytes);
        assert!(text.contains("\u{e9}") && text.contains('\u{240}'));
        assert_eq!(decode(b"plain \xc3\xa9"), "plain \u{e9}");
    }

    /// The lock is taken before the file is read: a setting another writer commits while ours is edited is not lost.
    #[test]
    fn a_setting_committed_during_an_edit_is_not_lost() {
        let folder = std::env::temp_dir().join(format!("simplegit-confedit-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(&folder).unwrap();
        let (config, lock) = (folder.join("config"), folder.join("config.lock"));
        std::fs::write(&config, "").unwrap();
        let writer = {
            let (config, lock) = (config.clone(), lock.clone());
            std::thread::spawn(move || {
                for index in 0..200 {
                    // Git's order: take the lock, read, write the lock, rename it over the file
                    while std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).is_err() {
                        std::thread::yield_now();
                    }
                    // (on Windows a rename over a file is not one step for a reader)
                    let mut text = loop {
                        if let Ok(text) = std::fs::read_to_string(&config) {
                            break text;
                        }
                    };
                    text.push_str(&format!("[extra \"{index}\"]\n\tkey = 1\n"));
                    std::fs::write(&lock, text).unwrap();
                    while std::fs::rename(&lock, &config).is_err() {
                        std::thread::yield_now();
                    }
                }
            })
        };
        while !writer.is_finished() {
            // refused while the writer holds the lock
            let _ = edit_config(&folder, "test", |text| Some(format!("{text}#\n")));
        }
        writer.join().unwrap();
        let text = std::fs::read_to_string(&config).unwrap();
        assert_eq!(text.matches("[extra ").count(), 200);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_error_about_the_copy_names_the_file_itself() {
        let folder = PrivateFolder::new().unwrap();
        let path = folder.0.join("own-config");
        let lock = folder.0.join("own-config.lock");
        let held = ConfigEdit { path: path.clone(), lock, text: Some("[a]\n\tb = 1\n[bad\n".into()), done: false };
        let error = format!("{:#}", held.with(&[("a.b", "2")]).unwrap_err());
        assert!(error.contains(&path.display().to_string()), "{error}");
        let shown = error.replace(&folder.0.display().to_string(), "");
        assert!(!shown.contains("simplegit-config-"), "{error}");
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
        let after = "[core]\n\tbare = false\n[branch \"x\"]\n\tdescription = keep me\n\tremote = origin\n\tmerge = refs/heads/topic\n";
        let undone = restore_branch_sections(now, &Some(before.clone()), &Some(after.to_string()), "x", &OURS).unwrap();
        assert_eq!(undone, "[core]\n\tbare = false\n\tfileMode = true\n[branch \"x\"]\n\tdescription = keep me\n");
        // nobody else wrote: the file is exactly what it was
        assert_eq!(
            restore_branch_sections(after, &Some(before.clone()), &Some(after.to_string()), "x", &OURS).unwrap(),
            before
        );
    }

    /// N4 of the recheck: the undo compared the files with every `[branch "x"]` section removed, so a change inside the
    /// branch's own section counted as ours. F2a, F2b, F2d, F2e.
    #[test]
    fn an_undo_takes_out_only_what_we_added_also_inside_the_branchs_own_section() {
        let ours = |text: &str| text.to_string();
        // F2a: another writer adds a key to our new section
        let before = "[core]\n\tbare = false\n".to_string();
        let after =
            "[core]\n\tbare = false\n[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n".to_string();
        let now = ours(
            "[core]\n\tbare = false\n[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n\tdescription = theirs\n",
        );
        assert_eq!(
            restore_branch_sections(&now, &Some(before), &Some(after), "x", &OURS).unwrap(),
            "[core]\n\tbare = false\n[branch \"x\"]\n\tdescription = theirs\n"
        );
        // F2b: another writer changes a key the section had before
        let before = "[branch \"x\"]\n\tdescription = keep me\n".to_string();
        let after =
            "[branch \"x\"]\n\tdescription = keep me\n\tremote = origin\n\tmerge = refs/heads/topic\n".to_string();
        let now = "[branch \"x\"]\n\tdescription = changed by them\n\tremote = origin\n\tmerge = refs/heads/topic\n";
        assert_eq!(
            restore_branch_sections(now, &Some(before), &Some(after), "x", &OURS).unwrap(),
            "[branch \"x\"]\n\tdescription = changed by them\n"
        );
        // F2d: another writer changes one of our values: it stays, and is named
        let before = "[core]\n\tbare = false\n".to_string();
        let after =
            "[core]\n\tbare = false\n[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n".to_string();
        let now = "[core]\n\tbare = false\n[branch \"x\"]\n\tremote = upstream\n\tmerge = refs/heads/topic\n";
        let undone = restore_branch_sections(now, &Some(before), &Some(after), "x", &OURS).unwrap();
        assert_eq!(undone, "[core]\n\tbare = false\n[branch \"x\"]\n\tremote = upstream\n");
        assert_eq!(changed_by_others(&undone, "x", &OURS), vec!["branch.x.remote = upstream".to_string()]);
        // F2e: a section left over from before, plus another writer elsewhere: the old value comes back in its place
        let before = "[core]\n\tbare = false\n[branch \"x\"]\n\tremote = old\n".to_string();
        let after =
            "[core]\n\tbare = false\n[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n".to_string();
        let now = "[core]\n\tbare = false\n\tfileMode = true\n[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n";
        assert_eq!(
            restore_branch_sections(now, &Some(before), &Some(after), "x", &OURS).unwrap(),
            "[core]\n\tbare = false\n\tfileMode = true\n[branch \"x\"]\n\tremote = old\n"
        );
    }

    #[test]
    fn an_undo_keeps_what_another_writer_put_in_a_section_that_did_not_exist_before() {
        let now = "[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n\tdescription = theirs\n[branch \"y\"]\n\tremote = origin\n";
        let undone = restore_branch_sections(now, &None, &None, "x", &OURS).unwrap();
        assert_eq!(undone, "[branch \"x\"]\n\tdescription = theirs\n[branch \"y\"]\n\tremote = origin\n");
        // with nothing else in the section, the section goes too, and a value of ours that somebody changed stays
        let now = "[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/other\n";
        assert_eq!(
            restore_branch_sections(now, &None, &None, "x", &OURS).unwrap(),
            "[branch \"x\"]\n\tmerge = refs/heads/other\n"
        );
        let now = "[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n";
        assert_eq!(restore_branch_sections(now, &None, &None, "x", &OURS).unwrap(), "");
    }
}
