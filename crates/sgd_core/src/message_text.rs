//! How a commit message is tidied before it is recorded (`git stripspace`, `--cleanup=whitespace`).

/// `text` as paragraphs with one empty line between them: no blank at the end of a line, no empty line at the start or the
/// end, and a line end after the last line. A line that holds a vertical tab or a form feed is not empty, and these are
/// no blanks at the end of a line either.
pub(crate) fn tidied(text: &str) -> String {
    let mut tidy = String::with_capacity(text.len() + 1);
    let mut begins_paragraph = false;
    for line in text.split('\n').map(|line| line.trim_end_matches([' ', '\t', '\r'])) {
        if line.is_empty() {
            begins_paragraph = true;
            continue;
        }
        if std::mem::take(&mut begins_paragraph) && !tidy.is_empty() {
            tidy.push('\n');
        }
        tidy.push_str(line);
        tidy.push('\n');
    }
    tidy
}
