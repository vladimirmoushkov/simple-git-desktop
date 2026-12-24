//! Whether a commit message ends in a block of trailers (`Signed-off-by: ...`), so that one more line belongs directly
//! below it. The rules are those of `git interpret-trailers`' page; the cases it leaves open are held against Git in
//! `tests/native_sheet_trailers.rs`.

/// How the lines Git writes itself begin. One of them makes a block of trailers out of lines that are mostly text.
const WRITTEN_BY_GIT: [&str; 2] = ["Signed-off-by: ", "(cherry picked from commit "];

fn is_empty_line(line: &str) -> bool {
    line.bytes().all(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
}

/// `Key: value`, with blanks allowed before the colon. An address (`http://...`) is no trailer.
fn is_trailer(line: &str) -> bool {
    let after_key = line.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-');
    after_key.len() < line.len()
        && !after_key.starts_with("://")
        && after_key.trim_start_matches([' ', '\t']).starts_with(':')
}

/// `comment`: the repository's comment character. Comments count neither for nor against the block.
pub(crate) fn ends_in_trailers(message: &str, comment: u8) -> bool {
    let is_comment = |line: &str| line.as_bytes().first() == Some(&comment);
    let mut lines: Vec<&str> = message.strip_suffix('\n').unwrap_or(message).split('\n').collect();
    // What an older Git wrote below the message after a conflict is not part of it: `Conflicts:` and a list of files.
    // (`# Conflicts:`, as it is written today, is a comment)
    let is_listed = |line: &str| line.is_empty() || line.starts_with('\t') || is_comment(line);
    while let Some(last) = lines.iter().rposition(|line| !is_listed(line)).filter(|last| lines[*last] == "Conflicts:") {
        lines.truncate(last);
    }
    while lines.pop_if(|line| is_empty_line(line) || is_comment(line)).is_some() {}

    // The first lines are the title, whatever they look like.
    let Some(title) = lines.iter().position(|line| !is_empty_line(line)) else { return false };
    let Some(gap) = lines[title..].iter().rposition(|line| is_empty_line(line)) else { return false };
    let (mut trailers, mut others, mut by_git) = (0usize, 0usize, false);
    let mut below_trailer = false;
    for line in &lines[title + gap + 1..] {
        if is_comment(line) {
            below_trailer = false;
        } else if line.starts_with([' ', '\t']) {
            // (goes with the line above it: a long value costs nothing, a long text counts line by line)
            others += usize::from(!below_trailer);
        } else {
            let written = WRITTEN_BY_GIT.iter().any(|start| line.starts_with(start));
            below_trailer = written || is_trailer(line);
            by_git |= written;
            trailers += usize::from(below_trailer);
            others += usize::from(!below_trailer);
        }
    }
    // one line in four is enough where Git wrote one of them
    trailers > 0 && (others == 0 || (by_git && 3 * trailers >= others))
}
