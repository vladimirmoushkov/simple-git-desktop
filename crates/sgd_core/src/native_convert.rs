//! Git's conversion of line ends (gitattributes(5), `core.autocrlf`, `core.eol`): what `git diff` compares an untracked, a
//! conflicted or an edited file's working side as, and the converter of the callers that write.
//!
//! What is reproduced: `core.autocrlf` (`true`, `input`, `false`), the `text`, `-text`, `text=auto` and `eol=lf|crlf`
//! attributes, the rule that an automatic text keeps its CRLFs when the index has some already, and Git's binary test for
//! `auto`. What does not matter: `core.safecrlf` (`git diff` warns and prints the patch). What is not:
//! `ident`, `filter` and `working-tree-encoding` attributes (never "simple", declined by the attribute guard first),
//! but for `filter=lfs`: `Inward::lfs` says that Git LFS makes a pointer of the content first (`lfs::pointer::clean`).
//!
//! The functions here answer None where they cannot vouch for Git's result: the caller then declines, and never shows
//! an unconverted side as if it were the converted one.

use super::attributes::Setting;
use crate::index::IndexFile;
use crate::process::Decline;
use git2::{Oid, Repository};
use std::borrow::Cow;
use std::ops::Range;

/// `core.autocrlf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AutoCrlf {
    False,
    True,
    Input,
}

/// The line end of a file in the working folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    Lf,
    CrLf,
}

/// The conversion of a file's line ends. In the repository they are always LF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineEnds {
    /// Only content that looks like text is converted, and none that is stored with CRLF.
    pub only_text: bool,
    /// The end in the working folder. None: nobody said it for this file, so the checkout's own counts.
    pub outside: Option<End>,
}

/// Which contents a rule is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Nothing,
    Everything,
    LooksLikeText,
}

/// What `text` says, or the older `crlf`, which has the same words. A word that Git does not know says nothing.
fn which_content(setting: &Setting) -> Option<(Which, Option<End>)> {
    match setting {
        Setting::Set => Some((Which::Everything, None)),
        Setting::Unset => Some((Which::Nothing, None)),
        Setting::Value(word) if word == "auto" => Some((Which::LooksLikeText, None)),
        Setting::Value(word) if word == "input" => Some((Which::Everything, Some(End::Lf))),
        Setting::Value(_) | Setting::Unspecified => None,
    }
}

/// The conversion that the attributes of a path and `core.autocrlf` ask for; None leaves the content as it is. Two answers are
/// looked for, which contents and which end, and each comes from the first that gives it. The twin
/// `every_combination_of_rules_is_converted_as_git_converts_it` has all of them.
fn line_ends(resolved: &super::attributes::Resolved, autocrlf: AutoCrlf) -> Option<LineEnds> {
    let content = which_content(&resolved.get("text")).or_else(|| which_content(&resolved.get("crlf")));
    let end = match resolved.get("eol") {
        Setting::Value(word) if word == "lf" => Some(End::Lf),
        Setting::Value(word) if word == "crlf" => Some(End::CrLf),
        _ => None,
    };
    let (which, outside) = match (content, autocrlf) {
        (Some((which, its_end)), _) => (which, end.or(its_end)),
        (None, _) if end.is_some() => (Which::Everything, end),
        (None, AutoCrlf::True) => (Which::LooksLikeText, Some(End::CrLf)),
        (None, AutoCrlf::Input) => (Which::LooksLikeText, Some(End::Lf)),
        (None, AutoCrlf::False) => (Which::Nothing, None),
    };
    (which != Which::Nothing).then_some(LineEnds { only_text: which == Which::LooksLikeText, outside })
}

/// What Git does to the content of one path on its way in, for a reader that also does Git LFS's part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Inward {
    /// Git LFS's clean filter comes first: what is converted after it is the pointer.
    pub lfs: bool,
    /// None: the line ends stay as they are.
    pub lines: Option<LineEnds>,
}

/// `core.autocrlf` of `config`. None for a value Git would reject.
pub(super) fn autocrlf(config: &git2::Config) -> Option<AutoCrlf> {
    let flag = |on| if on { AutoCrlf::True } else { AutoCrlf::False };
    Some(flag_or_word(config, "core.autocrlf", flag, ("input", AutoCrlf::Input))?.unwrap_or(AutoCrlf::False))
}

/// `core.safecrlf` of `config`. None for a value Git would reject. (`git diff` only warns, whatever it says.)
pub(super) fn safecrlf(config: &git2::Config) -> Option<SafeCrlf> {
    let flag = |on| if on { SafeCrlf::Die } else { SafeCrlf::Off };
    Some(flag_or_word(config, "core.safecrlf", flag, ("warn", SafeCrlf::Warn))?.unwrap_or(SafeCrlf::Warn))
}

/// A setting that is a flag or one word more; Some(None) when it is not set. The last one counts, but Git reads them all and
/// stops at any that it does not know, so that is None here.
fn flag_or_word<T: Copy>(
    config: &git2::Config,
    key: &str,
    flag: impl Fn(bool) -> T,
    (word, its_meaning): (&str, T),
) -> Option<Option<T>> {
    let mut last = None;
    for setting in crate::config_value::all(config, key).ok()? {
        let is_word = setting.value.as_deref().is_some_and(|value| value.eq_ignore_ascii_case(word.as_bytes()));
        last = Some(if is_word { its_meaning } else { flag(setting.flag().ok()?) });
    }
    Some(last)
}

/// The conversion Git applies to `path` on its way in. A `Decline` says why not,
/// for an attribute value or a configuration the in-process routes do not reproduce, and for attributes that could not
/// be read (an attribute file that is a folder, a link in the index or larger than the limit is named by the reader).
pub(super) fn action_for(
    attributes: &super::attributes::Attributes,
    index: &dyn super::attributes::IndexBlobs,
    config: &git2::Config,
    path: &str,
) -> Result<Inward, Decline> {
    let mut resolved = crate::filter_commands::without_idle(config, attributes.resolve(path, index)?);
    let lfs = matches!(resolved.get("filter"), Setting::Value(filter) if filter == crate::lfs::settings::FILTER);
    if lfs {
        if let Some(reason) = crate::lfs::settings::foreign(config) {
            return Err(Decline::new(format!("the `filter` attribute applies to {path}: {reason}")));
        }
        resolved = resolved.without("filter");
    }
    if is_ident(&resolved) {
        return Err(Decline::new(format!(
            "the `ident` attribute applies to {path}: Git converts the file with it, which this reading does not"
        )));
    }
    match unconverted(&resolved) {
        None => {}
        Some(Unconverted { attribute: "working-tree-encoding", value }) if value.is_empty() => {
            return Err(Decline::new(format!(
                "the `working-tree-encoding` attribute of {path} names no encoding, which stops Git too"
            )));
        }
        Some(Unconverted { attribute, .. }) => {
            return Err(Decline::new(format!(
                "the `{attribute}` attribute applies to {path}: Git converts the file with it, which this reading does not"
            )));
        }
    }
    let autocrlf = autocrlf(config).ok_or_else(|| Decline::new("core.autocrlf has a value Git would reject"))?;
    Ok(Inward { lfs, lines: line_ends(&resolved, autocrlf) })
}

/// Whether `$Id$` is expanded: the attribute is there without a value. With one it says nothing.
pub(crate) fn is_ident(resolved: &super::attributes::Resolved) -> bool {
    resolved.get("ident") == Setting::Set
}

/// The `filter` or the `working-tree-encoding` that applies to a file. (A `filter` without a value names none. An empty one
/// does: Git runs the commands of `[filter ""]`.)
pub(crate) fn unconverted(resolved: &super::attributes::Resolved) -> Option<Unconverted> {
    if let Setting::Value(value) = resolved.get("filter") {
        return Some(Unconverted { attribute: "filter", value });
    }
    encoding_outside(resolved).map(|value| Unconverted { attribute: "working-tree-encoding", value })
}

/// The encoding that `working-tree-encoding` names for the working folder. None: nothing is converted, which an empty name
/// says, too, and UTF-8, the encoding in the repository: Git stores such a file as it is, valid or not. An empty text: the
/// attribute stands without a value, and Git stops for such a file.
pub(crate) fn encoding_outside(resolved: &super::attributes::Resolved) -> Option<String> {
    encoding_of(resolved.get("working-tree-encoding"))
}

/// The same for one setting of the attribute.
pub(crate) fn encoding_of(setting: Setting) -> Option<String> {
    match setting {
        Setting::Set => Some(String::new()),
        Setting::Value(name) => Some(name).filter(|name| !["", "utf-8", "utf8"].contains(&&*name.to_ascii_lowercase())),
        Setting::Unset | Setting::Unspecified => None,
    }
}

/// How often each kind of content occurs that decides about line ends.
#[derive(Clone, Copy, Default)]
struct Stats {
    /// CRLF, counted once.
    paired: usize,
    lone_cr: usize,
    lone_lf: usize,
    zeros: usize,
    ordinary: usize,
    /// What a text seldom has, zeros aside.
    odd: usize,
}

/// Counts what decides about line ends. Git's answers for every byte value (`generated_contents_are_converted_as_git_converts_them`)
/// give the classes: the control characters but backspace, tab, form feed and escape, and DEL, speak for binary content; a
/// Ctrl-Z that ends the file (the old sign for "end of file") for neither.
fn gather(bytes: &[u8]) -> Stats {
    let (mut lf, mut cr, mut crlf, mut nul, mut odd) = (0usize, 0usize, 0usize, 0usize, 0usize);
    // blocks of 255: their counts fit in a byte, so the compiler can count many bytes in one step
    for start in (0..bytes.len()).step_by(255) {
        let block = &bytes[start..bytes.len().min(start + 255)];
        let mut found = [0u8; 4];
        for &byte in block {
            let allowed = (byte.wrapping_sub(8) < 6) & (byte != 11) | (byte == 27);
            found[0] += u8::from(byte == b'\n');
            found[1] += u8::from(byte == b'\r');
            found[2] += u8::from(byte == 0);
            found[3] += u8::from((byte < 32) & !allowed | (byte == 127));
        }
        lf += usize::from(found[0]);
        cr += usize::from(found[1]);
        nul += usize::from(found[2]);
        odd += usize::from(found[3]);
        if found[1] > 0 {
            let following = &bytes[start + 1..bytes.len().min(start + 256)];
            let pairs: u8 = block.iter().zip(following).map(|(a, b)| u8::from((*a == b'\r') & (*b == b'\n'))).sum();
            crlf += usize::from(pairs);
        }
    }
    let end_sign = usize::from(bytes.last() == Some(&0x1a));
    Stats {
        paired: crlf,
        lone_cr: cr - crlf,
        lone_lf: lf - crlf,
        zeros: nul,
        ordinary: bytes.len() - lf - cr - odd,
        odd: odd - end_sign,
    }
}

/// Whether `text=auto` leaves the content alone as binary: a NUL, a CR without its LF, or more than one odd character for
/// every 128 ordinary ones.
fn is_binary(stats: &Stats) -> bool {
    stats.zeros > 0 || stats.lone_cr > 0 || stats.odd > stats.ordinary / 128
}

/// Whether a file's CRLFs are stored as LFs: by a rule for everything always, by one for text when the file looks like text
/// and the index's copy is not a text with CRLF already. That copy may have to be read, so it is asked about last.
fn stored_with_lf<E>(
    lines: LineEnds,
    file: &Stats,
    copy_has_crlf: impl FnOnce() -> Result<bool, E>,
) -> Result<bool, E> {
    Ok(file.paired > 0 && (!lines.only_text || (!is_binary(file) && !copy_has_crlf()?)))
}

/// Whether `content`, the index's copy of a file, is a text with CRLF.
fn is_crlf_text(content: &[u8]) -> bool {
    let stats = gather(content);
    stats.paired > 0 && !is_binary(&stats)
}

/// `bytes` as Git stores them. None: it depends on the index's copy, and `copy_has_crlf` cannot tell.
pub(super) fn to_git(
    lines: Option<LineEnds>,
    mut bytes: Vec<u8>,
    copy_has_crlf: impl FnOnce() -> Option<bool>,
) -> Option<Vec<u8>> {
    if let Some(lines) = lines
        && stored_with_lf(lines, &gather(&bytes), || copy_has_crlf().ok_or(())).ok()?
    {
        drop_cr_before_lf_in_place(&mut bytes);
    }
    Some(bytes)
}

/// Whether the index's copy of `path` (in a conflict our side) is a text with CRLF; one that is not there, or is no file, is
/// none. None: it is larger than `limit` or cannot be read.
pub(super) fn copy_has_crlf(index: &IndexFile, repo: &Repository, path: &str, limit: u64) -> Option<bool> {
    let first = index.entries.partition_point(|entry| entry.path.as_str() < path);
    let mut copies = index.entries[first..].iter().take_while(|entry| entry.path == path);
    let Some(copy) = copies.find(|entry| matches!(entry.stage, 0 | 2)).filter(|entry| entry.is_regular_file()) else {
        return Some(false);
    };
    let id = index.oid(copy).ok()?;
    let (size, _) = repo.odb().ok()?.read_header(id).ok()?;
    if size as u64 > limit {
        return None;
    }
    Some(is_crlf_text(repo.find_blob(id).ok()?.content()))
}

// `Converter` is for the callers that write: staging (the working file into the index), and status, the switch
// and the clone (a blob out to the working folder). It is told nothing about libgit2: libgit2's own reading of
// `.gitattributes` is never asked. The caller resolves the attributes with `Attributes` in the direction of its command
// (`ReadOrder::FileThenIndex` to add and compare, `IndexThenFile` to check out) and hands the result to `plan`.

/// What Git does to the content of one path: line ends, and the `ident` keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Plan {
    /// None: the line ends stay as they are.
    pub lines: Option<LineEnds>,
    pub ident: bool,
}

impl Plan {
    pub(crate) const UNTOUCHED: Plan = Plan { lines: None, ident: false };

    /// Content passes through untouched in both directions.
    pub(crate) fn is_identity(&self) -> bool {
        *self == Plan::UNTOUCHED
    }
}

/// A `filter` or a `working-tree-encoding` that applies: something this converter does not do. An encoding without a name is
/// an empty `value` (`encoding_outside`).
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
    /// What a file gets on checkout whose rule names no end.
    own_end: End,
    pub safecrlf: SafeCrlf,
}

impl Converter {
    /// The settings of `config`. Err (a reason) for a value Git would reject or one this converter does not read.
    pub(crate) fn from_config(config: &git2::Config) -> Result<Converter, String> {
        Converter::on_a_system_with(if cfg!(windows) { End::CrLf } else { End::Lf }, config)
    }

    /// `native` is the line end of the system, which counts where no setting names one.
    fn on_a_system_with(native: End, config: &git2::Config) -> Result<Converter, String> {
        let autocrlf = autocrlf(config).ok_or("core.autocrlf has a value Git would reject")?;
        let eol = config.get_entry("core.eol").ok().filter(|entry| entry.has_value());
        let core_eol = match eol.map(|entry| entry.value_bytes().to_ascii_lowercase()).as_deref() {
            Some(b"lf") => End::Lf,
            Some(b"crlf") => End::CrLf,
            // `native`; and Git passes over a word it does not know, and over a missing one
            _ => native,
        };
        let own_end = match autocrlf {
            AutoCrlf::True => End::CrLf,
            AutoCrlf::Input => End::Lf,
            AutoCrlf::False => core_eol,
        };
        let safecrlf = safecrlf(config).ok_or("core.safecrlf has a value Git would reject")?;
        Ok(Converter { autocrlf, own_end, safecrlf })
    }

    /// The same settings with `core.safecrlf` off: for a caller that has checked the round trip itself.
    pub(crate) fn without_safecrlf(self) -> Converter {
        Converter { safecrlf: SafeCrlf::Off, ..self }
    }

    /// What the resolved attributes of a path ask for. Err when a `filter` or a
    /// `working-tree-encoding` applies (named, so the caller can say which).
    pub(crate) fn plan(&self, resolved: &super::attributes::Resolved) -> Result<Plan, Unconverted> {
        if let Some(unconverted) = unconverted(resolved) {
            return Err(unconverted);
        }
        Ok(Plan { lines: line_ends(resolved, self.autocrlf), ident: is_ident(resolved) })
    }

    fn end_outside(&self, lines: LineEnds) -> End {
        lines.outside.unwrap_or(self.own_end)
    }

    /// How many CRs a content that is stored gets when it is written to the working folder: one for each LF that has none, by a
    /// rule for everything, and by one for text when the content is a text without any CRLF. (It is counted only where the
    /// end outside is CRLF.)
    fn added_cr(&self, lines: LineEnds, stored: impl FnOnce() -> Stats) -> usize {
        (self.end_outside(lines) == End::CrLf)
            .then(stored)
            .filter(|stored| !lines.only_text || (stored.paired == 0 && !is_binary(stored)))
            .map_or(0, |stored| stored.lone_lf)
    }

    /// Content of `path` on its way into the repository (line ends, then `ident`). The bytes are converted in place, so a large
    /// file is not held twice. `index_blob` is asked for the index's copy of the file only when the answer decides
    /// (`text=auto`, with a CRLF in the content): `Some(content)`, or None when the path has no regular entry; Err when it
    /// could not be read.
    pub(crate) fn to_git(
        self,
        plan: Plan,
        path: &str,
        mut bytes: Vec<u8>,
        index_blob: &mut dyn FnMut() -> Result<Option<Vec<u8>>, String>,
    ) -> Result<Vec<u8>, Stopped> {
        if let Some(lines) = plan.lines {
            let file = gather(&bytes);
            let copy_has_crlf = || Ok(index_blob()?.is_some_and(|copy| is_crlf_text(&copy)));
            let with_lf = stored_with_lf(lines, &file, copy_has_crlf).map_err(Stopped::Cannot)?;
            if self.safecrlf == SafeCrlf::Die {
                self.check_round_trip(lines, path, &file, with_lf)?;
            }
            if with_lf {
                drop_cr_before_lf_in_place(&mut bytes);
            }
        }
        Ok(if plan.ident { ident_to_git(bytes) } else { bytes })
    }

    /// `core.safecrlf=true` stops for a file that a checkout would not give back as it is:
    /// - "LF would be replaced by CRLF": it has an LF without a CR, and a checkout would write CRLF for it;
    /// - "CRLF would be replaced by LF": its CRLFs are stored as LFs (`with_lf`), and a checkout would write LF.
    ///
    /// Else nothing changes: a rule for text leaves binary content alone, and CRLFs that stay because of the index's copy come
    /// back.
    fn check_round_trip(&self, lines: LineEnds, path: &str, file: &Stats, with_lf: bool) -> Result<(), Stopped> {
        let stored = if with_lf { Stats { paired: 0, lone_lf: file.lone_lf + file.paired, ..*file } } else { *file };
        let writes_crlf = self.added_cr(lines, || stored) > 0;
        let (from, to) = if writes_crlf && file.lone_lf > 0 {
            ("LF", "CRLF")
        } else if with_lf && !writes_crlf {
            ("CRLF", "LF")
        } else {
            return Ok(());
        };
        Err(Stopped::Safecrlf(format!("{from} would be replaced by {to} in {path}")))
    }

    /// Blob content on its way out to the working folder (`ident`, then line ends).
    /// `id` is the blob's object id, which `ident` writes into the file.
    #[allow(dead_code)] // the switch, the clone and the status of other lanes call it
    pub(crate) fn to_worktree<'a>(self, plan: Plan, content: &'a [u8], id: Oid) -> Cow<'a, [u8]> {
        let mut out = Cow::Borrowed(content);
        let may_get_crlf = plan.lines.is_some_and(|lines| lines.only_text && lines.outside != Some(End::Lf));
        if plan.ident
            && let Some(expanded) = ident_to_worktree(&out, id, may_get_crlf)
        {
            out = Cow::Owned(expanded);
        }
        let added = plan.lines.map_or(0, |lines| self.added_cr(lines, || gather(&out)));
        if added == 0 {
            return out;
        }
        Cow::Owned(with_crlf(&out, added))
    }
}

/// `content` with a CR before each LF that has none; every other byte stays. `added` says how many there are (`gather`), so
/// the result is allocated once.
fn with_crlf(content: &[u8], added: usize) -> Vec<u8> {
    let mut written = vec![0; content.len() + added];
    let (mut length, mut previous) = (0, 0);
    // Eight bytes without an LF are copied at once. Of the forms measured with lines of 2, of up to 5, 60 and 200, and of
    // 5,000 letters this one was never far from the fastest: a copy for each line loses with short lines, one byte after the
    // other with long ones.
    for block in content.chunks(8) {
        if let Ok(word) = <[u8; 8]>::try_from(block)
            && !has_line_feed(u64::from_ne_bytes(word))
        {
            written[length..length + 8].copy_from_slice(block);
            length += 8;
            previous = block[7];
            continue;
        }
        for &byte in block {
            if byte == b'\n' && previous != b'\r' {
                written[length] = b'\r';
                length += 1;
            }
            written[length] = byte;
            length += 1;
            previous = byte;
        }
    }
    written
}

/// Whether one of the eight bytes is an LF: XOR makes it zero, and only from a zero byte does taking 1 off each byte borrow
/// into the top bit of a byte that had none.
fn has_line_feed(word: u64) -> bool {
    const ONES: u64 = u64::from_ne_bytes([1; 8]);
    let bytes = word ^ (ONES * b'\n' as u64);
    bytes.wrapping_sub(ONES) & !bytes & (ONES << 7) != 0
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

/// Where the next `$` is, from `from` on.
fn next_dollar(bytes: &[u8], from: usize) -> Option<usize> {
    let mut start = from;
    // whole blocks without one are passed over in one step each
    while let Some(block) = bytes.get(start..start + 64) {
        if block.iter().fold(false, |found, byte| found | (*byte == b'$')) {
            break;
        }
        start += 64;
    }
    bytes.get(start..)?.iter().position(|byte| *byte == b'$').map(|at| start + at)
}

/// Where the text of a `$Id:` that starts at `from` ends: at its `$`, or at the end of the line. None: neither follows.
fn keyword_end(bytes: &[u8], from: usize) -> Option<usize> {
    bytes[from..].iter().position(|byte| matches!(byte, b'$' | b'\n')).map(|at| from + at)
}

/// The `ident` attribute on the way in: `$Id: any text $` on one line is stored as `$Id$`.
fn ident_to_git(mut bytes: Vec<u8>) -> Vec<u8> {
    // `bytes[..kept]` is the result for `bytes[..done]`
    let (mut kept, mut done, mut at) = (0, 0, 0);
    while let Some(dollar) = next_dollar(&bytes, at) {
        at = dollar + 1;
        if !bytes[at..].starts_with(b"Id:") {
            continue;
        }
        let Some(end) = keyword_end(&bytes, dollar + 4) else { break };
        at = end + 1;
        if bytes[end] == b'$' {
            bytes.copy_within(done..dollar + 3, kept);
            kept += dollar + 3 - done;
            done = end;
        }
    }
    if done > 0 {
        let rest = bytes.len() - done;
        bytes.copy_within(done.., kept);
        bytes.truncate(kept + rest);
    }
    bytes
}

/// The `ident` attribute on the way out: `$Id$` and `$Id: any text $` become `$Id: <the blob's name> $`. None when nothing
/// changes. Git has two ways of doing it, which differ in what they make of unfinished keywords and of text that another
/// version control system wrote: `plain` for files that `text=auto` may give CRLFs, the other for all the rest. Both rules come
/// from what Git writes for every short string of the characters that matter.
fn ident_to_worktree(bytes: &[u8], id: Oid, plain: bool) -> Option<Vec<u8>> {
    let next = if plain { next_keyword_plain } else { next_keyword };
    let mut found = next(bytes, 0)?;
    let keyword = format!("$Id: {id} $");
    let mut out = Vec::with_capacity(bytes.len() + 4 * keyword.len());
    let mut done = 0;
    loop {
        out.extend_from_slice(&bytes[done..found.start]);
        out.extend_from_slice(keyword.as_bytes());
        done = found.end;
        match next(bytes, done) {
            Some(range) => found = range,
            None => break,
        }
    }
    out.extend_from_slice(&bytes[done..]);
    Some(out)
}

/// The next keyword to replace, from `at` on. Foreign text, which stays, has a blank inside (not as its first or last
/// character); its last `$` can begin the next keyword.
fn next_keyword_plain(bytes: &[u8], mut at: usize) -> Option<Range<usize>> {
    while let Some(dollar) = next_dollar(bytes, at) {
        at = dollar + 1;
        let word = &bytes[at..];
        if word.starts_with(b"Id$") {
            return Some(dollar..dollar + 4);
        }
        if word.starts_with(b"Id:") {
            let end = keyword_end(bytes, dollar + 4)?;
            if bytes[end] == b'$' && !inside(&bytes[dollar + 4..end]).contains(&b' ') {
                return Some(dollar..end + 1);
            }
            at = end;
        }
    }
    None
}

/// The next keyword to replace, from `at` on. Foreign text, which stays, starts with a blank and has a blank, tab or CR inside
/// (`$Id: file.c 1.2 2020 $`). Three peculiarities: the character that ends an unfinished `$`, `$I` or `$Id` is passed over, also
/// when it is a `$` (`$$Id$` stays); an unfinished `$Id` and that character are lost when a `$Id: any text $` follows at once
/// (`$Id $Id: x $`); and that text is then never foreign.
fn next_keyword(bytes: &[u8], mut at: usize) -> Option<Range<usize>> {
    // where the unfinished `$Id`s begin that end right at `at`
    let mut unfinished: Option<usize> = None;
    while let Some(dollar) = next_dollar(bytes, at) {
        let before = unfinished.take().filter(|_| dollar == at);
        let word = &bytes[dollar + 1..];
        if word.starts_with(b"Id$") {
            return Some(dollar..dollar + 4);
        }
        if word.starts_with(b"Id:") {
            let end = keyword_end(bytes, dollar + 4)?;
            let text = &bytes[dollar + 4..end];
            let foreign = before.is_none()
                && text.first() == Some(&b' ')
                && inside(text).iter().any(|byte| matches!(byte, b' ' | b'\t' | b'\r'));
            if bytes[end] == b'$' && !foreign {
                return Some(before.unwrap_or(dollar)..end + 1);
            }
            at = end + 1;
            continue;
        }
        let letters = word.iter().zip(b"Id").take_while(|(a, b)| a == b).count();
        at = bytes.len().min(dollar + letters + 2);
        if letters == 2 {
            unfinished = before.or(Some(dollar));
        }
    }
    None
}

/// `text` without its first and its last character.
fn inside(text: &[u8]) -> &[u8] {
    text.get(1..text.len().saturating_sub(1)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERYTHING: Option<LineEnds> = Some(LineEnds { only_text: false, outside: None });
    const TEXT: Option<LineEnds> = Some(LineEnds { only_text: true, outside: None });

    /// `bytes` as stored, over a copy in the index that has CRLF or has none; the copy must not be asked for when None.
    fn stored(lines: Option<LineEnds>, bytes: &[u8], copy: Option<bool>) -> Vec<u8> {
        let copy = || Some(copy.expect("the copy decides nothing here"));
        to_git(lines, bytes.to_vec(), copy).expect("an answer")
    }

    #[test]
    fn crlf_becomes_lf_and_lone_carriage_returns_stay() {
        assert_eq!(stored(EVERYTHING, b"a\r\nb\rc\r\n", None), b"a\nb\rc\n");
        assert_eq!(stored(None, b"a\r\n", None), b"a\r\n");
        assert_eq!(stored(EVERYTHING, b"", None), b"");
    }

    /// Every place of an LF, and of a CR in front of it, around the end of a block.
    #[test]
    fn an_lf_gets_its_cr_wherever_a_block_ends() {
        for length in 0..40 {
            for at in 0..=length {
                for text in [&b"\n"[..], b"\r\n", b"\n\n", b"\r\r\n", b"\n\r"] {
                    let mut content = vec![b'x'; length];
                    content.splice(at..at, text.iter().copied());
                    let mut wanted = Vec::new();
                    for (place, byte) in content.iter().enumerate() {
                        if *byte == b'\n' && (place == 0 || content[place - 1] != b'\r') {
                            wanted.push(b'\r');
                        }
                        wanted.push(*byte);
                    }
                    let added = gather(&content).lone_lf;
                    let written = with_crlf(&content, added);
                    assert_eq!(written, wanted, "{length} {at} {text:?}");
                }
            }
        }
    }

    #[test]
    fn a_line_feed_is_found_among_eight_bytes_of_any_value() {
        for other in 0..=255u8 {
            assert_eq!(has_line_feed(u64::from_ne_bytes([other; 8])), other == b'\n');
            for place in 0..8 {
                let mut bytes = [other; 8];
                bytes[place] = b'\n';
                assert!(has_line_feed(u64::from_ne_bytes(bytes)), "{bytes:?}");
            }
        }
    }

    #[test]
    fn auto_leaves_binary_looking_content_and_content_the_index_has_a_cr_for() {
        // A lone CR makes `auto` content binary: nothing is converted.
        assert_eq!(stored(TEXT, b"a\r\nb\rc\r\n", None), b"a\r\nb\rc\r\n");
        assert_eq!(stored(TEXT, b"a\0\r\n", None), b"a\0\r\n");
        assert_eq!(stored(TEXT, b"a\r\nb\r\n", Some(true)), b"a\r\nb\r\n");
        assert_eq!(stored(TEXT, b"a\r\nb\r\n", Some(false)), b"a\nb\n");
        assert_eq!(to_git(TEXT, b"a\r\n".to_vec(), || None), None);
        assert_eq!(to_git(TEXT, b"a\n".to_vec(), || None).as_deref(), Some(&b"a\n"[..]));
    }
}

#[cfg(test)]
#[path = "native_convert_tests.rs"]
mod converter_tests;
