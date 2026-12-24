//! The line that stands after the second `@@` of a hunk and says where in the file the hunk is. The cases, held against
//! Git, are in `tests/native_sheet_hunk_header.rs`.

/// So many bytes of a line are looked at.
const LONGEST: usize = 80;

/// What a hunk header shows of `line`, or None for a line that names no place: without a diff driver that is every line
/// that does not begin with a letter, `_` or `$`.
pub(crate) fn shown_name(line: &[u8]) -> Option<&[u8]> {
    if !line.first().is_some_and(|byte| byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$')) {
        return None;
    }
    let mut name = &line[..line.len().min(LONGEST)];
    while let [rest @ .., b' ' | b'\t' | b'\r' | b'\n'] = name {
        name = rest;
    }
    // Only text is shown: nothing of a character the length cut in two, and nothing after a byte that is not UTF-8. The
    // blank before such a byte stays, as in Git.
    let text = std::str::from_utf8(name).unwrap_or_else(|error| {
        std::str::from_utf8(&name[..error.valid_up_to()]).expect("the text up to the first error is text")
    });
    // (Git counts these two as no characters, though not their like above U+FFFF)
    let end = text.find(['\u{fffe}', '\u{ffff}']).unwrap_or(text.len());
    Some(&name[..end])
}
