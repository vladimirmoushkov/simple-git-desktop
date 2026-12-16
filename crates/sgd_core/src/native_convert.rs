//! Git's conversion of working-file content on its way into the repository (convert.c `convert_to_git`, the end-of-line
//! part): what `git diff` compares an untracked, a conflicted or an edited file's working side as. Used by the
//! in-process patch routes that read a working file themselves.
//!
//! What is reproduced: `core.autocrlf` (`true`, `input`, `false`), the `text`, `-text`, `text=auto` and `eol=lf|crlf`
//! attributes, the "does the file in the index already have a CR" rule (`has_crlf_in_index`), and Git's binary test for
//! `auto` (`gather_stats`, `convert_is_binary`). What does not matter: `core.safecrlf` (`git diff` warns and prints the patch). What is not:
//! `ident`, `filter` and `working-tree-encoding` attributes (never "simple", declined by the attribute guard first).
//!
//! The functions here answer None where they cannot vouch for Git's result: the caller then declines, and never shows
//! an unconverted side as if it were the converted one.

use crate::index::IndexFile;
use crate::process::Decline;
use git2::{Oid, Repository};
use std::borrow::Cow;

/// `core.autocrlf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AutoCrlf {
    False,
    True,
    Input,
}

/// What Git does to the content of one path on its way in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    /// No conversion (`-text`, or no attribute with `core.autocrlf=false`).
    Verbatim,
    /// `text`, `eol=...`, `text=input`: convert whatever has CRLF.
    Text,
    /// `text=auto`, or `core.autocrlf` without an attribute: convert unless the content looks binary or the index
    /// already holds a CR for the path.
    Auto,
}

/// `core.autocrlf` of `config`. None for a value Git would reject.
pub(super) fn autocrlf(config: &git2::Config) -> Option<AutoCrlf> {
    let Ok(entry) = config.get_entry("core.autocrlf") else { return Some(AutoCrlf::False) };
    // `[core] autocrlf` with no value is true. (Reading such an entry's value panics: ask `has_value` first. `value`
    // returns an Option in git2 0.20 and a Result in 0.21, so the bytes are decoded here.)
    if !entry.has_value() {
        return Some(AutoCrlf::True);
    }
    match std::str::from_utf8(entry.value_bytes()).ok() {
        None => None,
        Some(value) if value.eq_ignore_ascii_case("input") => Some(AutoCrlf::Input),
        Some(_) => match config.get_bool("core.autocrlf") {
            Ok(true) => Some(AutoCrlf::True),
            Ok(false) => Some(AutoCrlf::False),
            Err(_) => None,
        },
    }
}

/// Whether `core.safecrlf` is a value Git accepts (`true`, `false`, `warn`, a bare name). `git diff` converts without
/// dying whatever the value is: it only warns on stderr, so the setting does not change the patch.
pub(super) fn safecrlf_is_valid(config: &git2::Config) -> bool {
    let Ok(entry) = config.get_entry("core.safecrlf") else { return true };
    if !entry.has_value() {
        return true;
    }
    match std::str::from_utf8(entry.value_bytes()).ok() {
        None => false,
        Some(value) if value.eq_ignore_ascii_case("warn") => true,
        Some(_) => config.get_bool("core.safecrlf").is_ok(),
    }
}

/// The conversion Git applies to `path` (convert.c `convert_attrs`, to-repository direction). A `Decline` says why not,
/// for an attribute value or a configuration the in-process routes do not reproduce, and for attributes that could not
/// be read (an attribute file that is a folder, a link in the index or larger than the limit is named by the reader).
pub(super) fn action_for(
    attributes: &super::attributes::Attributes,
    index: &dyn super::attributes::IndexBlobs,
    config: &git2::Config,
    path: &str,
) -> Result<Action, Decline> {
    use super::attributes::Setting;
    let resolved = attributes.resolve(path, index)?;
    // `ident` and `filter` (and `working-tree-encoding`) change the content when they are set to something; unset
    // (`-ident`, which the `binary` macro does not set) is the same as absent.
    for name in ["ident", "filter", "working-tree-encoding"] {
        if !matches!(resolved.get(name), Setting::Unspecified | Setting::Unset) {
            return Err(Decline::new(format!(
                "the `{name}` attribute applies to {path}: Git converts the file with it, which this reading does not"
            )));
        }
    }
    // The historical `crlf` attribute counts only where `text` says nothing (convert.c `convert_attrs`).
    if matches!(resolved.get("text"), Setting::Unspecified) && !matches!(resolved.get("crlf"), Setting::Unspecified) {
        return Err(Decline::new(format!(
            "the `crlf` attribute applies to {path} and this reading does not follow it"
        )));
    }
    let mut action = match resolved.get("text") {
        Setting::Set => Some(Action::Text),
        Setting::Unset => Some(Action::Verbatim),
        Setting::Unspecified => None,
        Setting::Value(value) if value == "auto" => Some(Action::Auto),
        Setting::Value(value) if value == "input" => Some(Action::Text),
        Setting::Value(value) => {
            return Err(Decline::new(format!(
                "the `text` attribute of {path} has a value Git does not read ({value})"
            )));
        }
    };
    if action != Some(Action::Verbatim)
        && let Setting::Value(eol) = resolved.get("eol")
        && (eol == "lf" || eol == "crlf")
    {
        action = Some(if action == Some(Action::Auto) { Action::Auto } else { Action::Text });
    }
    Ok(match action {
        Some(action) => action,
        None => match autocrlf(config).ok_or_else(|| Decline::new("core.autocrlf has a value Git would reject"))? {
            AutoCrlf::False => Action::Verbatim,
            AutoCrlf::True | AutoCrlf::Input => Action::Auto,
        },
    })
}

#[derive(Default)]
struct Stats {
    crlf: usize,
    lonecr: usize,
    lonelf: usize,
    nul: usize,
    printable: usize,
    nonprintable: usize,
}

/// convert.c `gather_stats`.
fn gather_stats(bytes: &[u8]) -> Stats {
    gather(bytes)
}

fn gather(bytes: &[u8]) -> Stats {
    let mut stats = Stats::default();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\r' {
            if bytes.get(i + 1) == Some(&b'\n') {
                stats.crlf += 1;
                i += 1;
            } else {
                stats.lonecr += 1;
            }
        } else if c == b'\n' {
            stats.lonelf += 1;
        } else if c == 127 {
            stats.nonprintable += 1;
        } else if c < 32 {
            match c {
                // BS, HT, ESC and FF.
                8 | 9 | 0x1b | 0x0c => stats.printable += 1,
                0 => {
                    stats.nul += 1;
                    stats.nonprintable += 1;
                }
                _ => stats.nonprintable += 1,
            }
        } else {
            stats.printable += 1;
        }
        i += 1;
    }
    // A file that ends with the DOS end-of-file character does not count it as non-printable.
    if bytes.last() == Some(&0x1a) {
        stats.nonprintable = stats.nonprintable.saturating_sub(1);
    }
    stats
}

/// convert.c `convert_is_binary`.
fn is_binary(stats: &Stats) -> bool {
    stats.lonecr > 0 || stats.nul > 0 || (stats.printable >> 7) < stats.nonprintable
}

/// convert.c `crlf_to_git`: `bytes` as Git stores it. `index_has_cr`: the index's blob for the path holds a CR
/// (`has_crlf_in_index`), which stops an `auto` conversion.
pub(super) fn to_git(action: Action, bytes: &[u8], index_has_cr: bool) -> Cow<'_, [u8]> {
    if action == Action::Verbatim || bytes.is_empty() {
        return Cow::Borrowed(bytes);
    }
    let stats = gather_stats(bytes);
    let mut convert = stats.crlf > 0;
    if action == Action::Auto && (is_binary(&stats) || index_has_cr) {
        convert = false;
    }
    if !convert {
        return Cow::Borrowed(bytes);
    }
    let mut converted = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        converted.push(bytes[i]);
        i += 1;
    }
    Cow::Owned(converted)
}

/// convert.c `has_crlf_in_index`: the index's blob for `path` (stage 0, else the "ours" stage of a conflict) contains
/// a CRLF and does not look binary. Some(false) when the path is not in the index or is not a regular file. None when the blob is too large to
/// read within `limit` or cannot be read.
pub(super) fn index_blob_has_cr(index: &IndexFile, repo: &Repository, path: &str, limit: u64) -> Option<bool> {
    let start = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
    let mut chosen = None;
    for entry in index.entries[start..].iter().take_while(|entry| entry.path == path) {
        if entry.stage == 0 {
            chosen = Some(entry);
            break;
        }
        if entry.stage == 2 {
            chosen = Some(entry);
        }
    }
    let Some(entry) = chosen else { return Some(false) };
    if entry.mode & 0o170000 != 0o100000 {
        return Some(false);
    }
    let blob = super::blob_within(repo, Oid::from_bytes(&entry.id).ok()?, limit)?;
    let content = blob.content();
    if !content.contains(&b'\r') {
        return Some(false);
    }
    // `has_crlf_in_index`: the blob has CRLF and does not look binary (a CR alone does not count).
    let stats = gather_stats(content);
    Some(stats.crlf > 0 && !is_binary(&stats))
}

// ---------------------------------------------------------------------------------------------------------------
// The shared converter, in both directions
//
// `Converter` is convert.c for the callers that write: staging (the working file into the index), and status, the switch
// and the clone (a blob out to the working folder). It is told nothing about libgit2: libgit2's own reading of
// `.gitattributes` is never asked. The caller resolves the attributes with `Attributes` in the direction of its command
// (`ReadOrder::FileThenIndex` to add and compare, `IndexThenFile` to check out) and hands the result to `plan`.

/// convert.c `enum convert_crlf_action` (`CRLF_TEXT_CRLF` is `TextToWindows`, `CRLF_AUTO_CRLF` is `AutoToWindows`),
/// after `convert_attrs` has settled it (`text` has become `TextToWindows` or `TextInput`, an undefined action has
/// become `Binary` or one of the `Auto` kinds by `core.autocrlf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Crlf {
    Binary,
    TextInput,
    TextToWindows,
    Auto,
    AutoInput,
    AutoToWindows,
}

/// What Git does to the content of one path: line ends, and the `ident` keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Plan {
    pub crlf: Crlf,
    pub ident: bool,
}

impl Plan {
    /// Content passes through untouched in both directions.
    pub(crate) fn is_identity(&self) -> bool {
        self.crlf == Crlf::Binary && !self.ident
    }
}

/// A `filter` or a `working-tree-encoding` that applies: something this converter does not do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unconverted {
    pub attribute: &'static str,
    pub value: String,
}

/// `core.safecrlf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SafeCrlf {
    /// `false`.
    Off,
    /// `warn`, Git's default: a warning on stderr, no change to what is stored.
    Warn,
    /// `true`: Git stops when a round trip would change the file.
    Die,
}

/// Why a conversion did not give bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stopped {
    /// `core.safecrlf=true` and the file would not come back as it was: Git's sentence (without `fatal: `).
    Safecrlf(String),
    /// The index's copy could not be read to decide, or a similar reading failed: the reason.
    Cannot(String),
}

/// The settings that decide the conversions of a checkout.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Converter {
    autocrlf: AutoCrlf,
    /// `text_eol_is_crlf()`: what `text` and `text=auto` write on checkout.
    eol_is_crlf: bool,
    pub safecrlf: SafeCrlf,
}

/// What `text` or `crlf` says (convert.c `git_path_check_crlf`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Said {
    Undefined,
    Binary,
    Text,
    TextInput,
    Auto,
}

fn said(setting: &super::attributes::Setting) -> Said {
    use super::attributes::Setting;
    match setting {
        Setting::Set => Said::Text,
        Setting::Unset => Said::Binary,
        Setting::Value(value) if value == "input" => Said::TextInput,
        Setting::Value(value) if value == "auto" => Said::Auto,
        _ => Said::Undefined,
    }
}

impl Converter {
    /// The settings of `config`. Err (a reason) for a value Git would reject or one this converter does not read.
    pub(crate) fn from_config(config: &git2::Config) -> Result<Converter, String> {
        let autocrlf = autocrlf(config).ok_or("core.autocrlf has a value Git would reject")?;
        let core_eol = match config.get_entry("core.eol") {
            Err(_) => None,
            Ok(entry) if !entry.has_value() => return Err("core.eol has no value".to_string()),
            Ok(entry) => match std::str::from_utf8(entry.value_bytes()).ok() {
                Some(value) if value.eq_ignore_ascii_case("lf") => Some(false),
                Some(value) if value.eq_ignore_ascii_case("crlf") => Some(true),
                Some(value) if value.eq_ignore_ascii_case("native") => None,
                _ => return Err("core.eol has a value Git would reject".to_string()),
            },
        };
        let eol_is_crlf = match autocrlf {
            AutoCrlf::True => true,
            AutoCrlf::Input => false,
            AutoCrlf::False => core_eol.unwrap_or(cfg!(windows)),
        };
        if !safecrlf_is_valid(config) {
            return Err("core.safecrlf has a value Git would reject".to_string());
        }
        let safecrlf = match config.get_entry("core.safecrlf") {
            Err(_) => SafeCrlf::Warn,
            Ok(entry) if !entry.has_value() => SafeCrlf::Die,
            Ok(entry) if std::str::from_utf8(entry.value_bytes()).is_ok_and(|v| v.eq_ignore_ascii_case("warn")) => {
                SafeCrlf::Warn
            }
            Ok(_) => {
                if config.get_bool("core.safecrlf") == Ok(true) {
                    SafeCrlf::Die
                } else {
                    SafeCrlf::Off
                }
            }
        };
        Ok(Converter { autocrlf, eol_is_crlf, safecrlf })
    }

    /// The same settings with `core.safecrlf` off: for a caller that has checked the round trip itself.
    pub(crate) fn without_safecrlf(self) -> Converter {
        Converter { safecrlf: SafeCrlf::Off, ..self }
    }

    /// convert.c `convert_attrs`, for attributes already resolved. Err when a `filter` or a
    /// `working-tree-encoding` applies (named, so the caller can say which).
    pub(crate) fn plan(&self, resolved: &super::attributes::Resolved) -> Result<Plan, Unconverted> {
        use super::attributes::Setting;
        for attribute in ["filter", "working-tree-encoding"] {
            if let Setting::Value(value) = resolved.get(attribute) {
                return Err(Unconverted { attribute, value });
            }
        }
        // `text` settles it; the historical `crlf` counts only where `text` says nothing.
        let mut state = said(&resolved.get("text"));
        if state == Said::Undefined {
            state = said(&resolved.get("crlf"));
        }
        let eol = match resolved.get("eol") {
            Setting::Value(value) if value == "lf" => Some(false),
            Setting::Value(value) if value == "crlf" => Some(true),
            _ => None,
        };
        let crlf = match (state, eol) {
            (Said::Binary, _) => Crlf::Binary,
            (Said::Auto, Some(false)) => Crlf::AutoInput,
            (Said::Auto, Some(true)) => Crlf::AutoToWindows,
            (Said::Auto, None) => Crlf::Auto,
            (_, Some(false)) => Crlf::TextInput,
            (_, Some(true)) => Crlf::TextToWindows,
            (Said::TextInput, None) => Crlf::TextInput,
            (Said::Text, None) => {
                if self.eol_is_crlf {
                    Crlf::TextToWindows
                } else {
                    Crlf::TextInput
                }
            }
            (Said::Undefined, None) => match self.autocrlf {
                AutoCrlf::False => Crlf::Binary,
                AutoCrlf::True => Crlf::AutoToWindows,
                AutoCrlf::Input => Crlf::AutoInput,
            },
        };
        Ok(Plan { crlf, ident: matches!(resolved.get("ident"), Setting::Set) })
    }

    /// Content of `path` on its way into the repository (`convert_to_git`: line ends, then `ident`). The bytes are
    /// converted in place, so a large file is not held twice. `index_blob` is asked for the index's copy of the file
    /// only when the answer decides (`text=auto`, with a CRLF in the content): `Some(content)`, or None when the path
    /// has no regular entry; Err when it could not be read.
    pub(crate) fn to_git(
        self,
        plan: Plan,
        path: &str,
        mut bytes: Vec<u8>,
        index_blob: &mut dyn FnMut() -> Result<Option<Vec<u8>>, String>,
    ) -> Result<Vec<u8>, Stopped> {
        if plan.crlf != Crlf::Binary && !bytes.is_empty() {
            let stats = gather(&bytes);
            let automatic = matches!(plan.crlf, Crlf::Auto | Crlf::AutoInput | Crlf::AutoToWindows);
            let mut drop_cr = stats.crlf > 0;
            let mut stop = false;
            if automatic {
                if is_binary(&stats) {
                    stop = true;
                } else if drop_cr {
                    // `has_crlf_in_index`: the index's copy has a CRLF and does not look binary.
                    let copy = index_blob().map_err(Stopped::Cannot)?;
                    if copy.is_some_and(|content| index_text_has_crlf(&content)) {
                        drop_cr = false;
                    }
                }
            }
            if !stop {
                if self.safecrlf == SafeCrlf::Die {
                    self.check_round_trip(plan.crlf, path, &stats, drop_cr)?;
                }
                if drop_cr {
                    drop_cr_before_lf_in_place(&mut bytes);
                }
            }
        }
        if plan.ident {
            bytes = ident_to_git(bytes);
        }
        Ok(bytes)
    }

    /// convert.c `check_global_conv_flags_eol` for `core.safecrlf=true`: "git add" and then "git checkout" must give
    /// the file back.
    fn check_round_trip(&self, crlf: Crlf, path: &str, stats: &Stats, drop_cr: bool) -> Result<(), Stopped> {
        let automatic = matches!(crlf, Crlf::Auto | Crlf::AutoInput | Crlf::AutoToWindows);
        let (mut new_crlf, mut new_lonelf) = (stats.crlf, stats.lonelf);
        if drop_cr {
            new_lonelf += new_crlf;
            new_crlf = 0;
        }
        let output_crlf = match crlf {
            Crlf::TextToWindows | Crlf::AutoToWindows => true,
            Crlf::Auto => self.eol_is_crlf,
            _ => false,
        };
        if output_crlf && new_lonelf > 0 && !(automatic && (stats.lonecr > 0 || new_crlf > 0)) {
            new_crlf += new_lonelf;
            new_lonelf = 0;
        }
        if stats.crlf > 0 && new_crlf == 0 {
            return Err(Stopped::Safecrlf(format!("CRLF would be replaced by LF in {path}")));
        }
        if stats.lonelf > 0 && new_lonelf == 0 {
            return Err(Stopped::Safecrlf(format!("LF would be replaced by CRLF in {path}")));
        }
        Ok(())
    }

    /// Blob content on its way out to the working folder (`convert_to_working_tree`: `ident`, then line ends).
    /// `id` is the blob's object id, which `ident` writes into the file.
    #[allow(dead_code)] // the switch, the clone and the status of other lanes call it
    pub(crate) fn to_worktree<'a>(self, plan: Plan, content: &'a [u8], id: Oid) -> Cow<'a, [u8]> {
        let mut out = Cow::Borrowed(content);
        if plan.ident
            && let Some(expanded) = ident_to_worktree(&out, id)
        {
            out = Cow::Owned(expanded);
        }
        let output_crlf = match plan.crlf {
            Crlf::Binary | Crlf::TextInput | Crlf::AutoInput => false,
            Crlf::TextToWindows | Crlf::AutoToWindows => true,
            Crlf::Auto => self.eol_is_crlf,
        };
        if !output_crlf || out.is_empty() {
            return out;
        }
        let stats = gather(&out);
        if stats.lonelf == 0 {
            return out;
        }
        if matches!(plan.crlf, Crlf::Auto | Crlf::AutoInput | Crlf::AutoToWindows)
            && (stats.lonecr > 0 || stats.crlf > 0 || is_binary(&stats))
        {
            return out;
        }
        // Every LF that does not follow a CR gets one.
        let mut converted = Vec::with_capacity(out.len() + stats.lonelf);
        let mut previous = 0u8;
        for byte in out.iter() {
            if *byte == b'\n' && previous != b'\r' {
                converted.push(b'\r');
            }
            converted.push(*byte);
            previous = *byte;
        }
        Cow::Owned(converted)
    }
}

/// convert.c `has_crlf_in_index` for the index's content: it has a CRLF and does not look binary.
fn index_text_has_crlf(content: &[u8]) -> bool {
    if !content.contains(&b'\r') {
        return false;
    }
    let stats = gather(content);
    stats.crlf > 0 && !is_binary(&stats)
}

/// The CR of every CRLF dropped, in place (a CR alone stays).
pub(crate) fn drop_cr_before_lf_in_place(bytes: &mut Vec<u8>) {
    let mut write = 0;
    let mut read = 0;
    let len = bytes.len();
    while read < len {
        let byte = bytes[read];
        if byte == b'\r' && bytes.get(read + 1) == Some(&b'\n') {
            read += 1;
            continue;
        }
        bytes[write] = byte;
        write += 1;
        read += 1;
    }
    bytes.truncate(write);
}

/// convert.c `ident_to_git`: `$Id: ... $` on one line becomes `$Id$`.
fn ident_to_git(bytes: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(found) = bytes[at..].iter().position(|b| *b == b'$') {
        let dollar = at + found;
        out.extend_from_slice(&bytes[at..=dollar]);
        at = dollar + 1;
        let rest = &bytes[at..];
        if rest.len() > 3 && rest.starts_with(b"Id:") {
            let Some(close) = rest[3..].iter().position(|b| *b == b'$') else { break };
            if rest[3..3 + close].contains(&b'\n') {
                continue;
            }
            out.extend_from_slice(b"Id");
            at += 3 + close;
        }
    }
    out.extend_from_slice(&bytes[at..]);
    out
}

/// convert.c `ident_to_worktree`: `$Id$` and `$Id: ... $` on one line become `$Id: <blob id> $`. None when there is
/// nothing to expand.
#[allow(dead_code)] // reached through `to_worktree`
fn ident_to_worktree(bytes: &[u8], id: Oid) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut expanded = false;
    while let Some(found) = bytes[at..].iter().position(|b| *b == b'$') {
        let dollar = at + found;
        out.extend_from_slice(&bytes[at..=dollar]);
        at = dollar + 1;
        let rest = &bytes[at..];
        if rest.len() < 3 || !rest.starts_with(b"Id") {
            continue;
        }
        let end = match rest[2] {
            b'$' => 2,
            b':' => {
                let Some(close) = rest[3..].iter().position(|b| *b == b'$') else { break };
                let inner = &rest[3..3 + close];
                // The old text must be one word (`$Id: <word> $`, one space allowed on each side): anything else is
                // somebody's text and stays.
                let word = inner.strip_prefix(b" ").unwrap_or(inner);
                let word = word.strip_suffix(b" ").unwrap_or(word);
                if inner.contains(&b'\n') || word.contains(&b' ') {
                    continue;
                }
                3 + close
            }
            _ => continue,
        };
        out.extend_from_slice(format!("Id: {id} $").as_bytes());
        at += end + 1;
        expanded = true;
    }
    if !expanded {
        return None;
    }
    out.extend_from_slice(&bytes[at..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_becomes_lf_and_lone_carriage_returns_stay() {
        assert_eq!(to_git(Action::Text, b"a\r\nb\rc\r\n", false).as_ref(), b"a\nb\rc\n");
        assert_eq!(to_git(Action::Verbatim, b"a\r\n", false).as_ref(), b"a\r\n");
        assert_eq!(to_git(Action::Text, b"", false).as_ref(), b"");
    }

    #[test]
    fn auto_leaves_binary_looking_content_and_content_the_index_has_a_cr_for() {
        // A lone CR makes `auto` content binary: nothing is converted.
        assert_eq!(to_git(Action::Auto, b"a\r\nb\rc\r\n", false).as_ref(), b"a\r\nb\rc\r\n");
        assert_eq!(to_git(Action::Auto, b"a\0\r\n", false).as_ref(), b"a\0\r\n");
        assert_eq!(to_git(Action::Auto, b"a\r\nb\r\n", true).as_ref(), b"a\r\nb\r\n");
        assert_eq!(to_git(Action::Auto, b"a\r\nb\r\n", false).as_ref(), b"a\nb\n");
    }
}

#[cfg(test)]
#[path = "native_convert_tests.rs"]
mod converter_tests;
