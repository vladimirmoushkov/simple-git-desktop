//! Aligns removed and added lines into rows. C#: `DiffAlignment.ReadAsync` (ported from the R32 WPF client), with
//! "\ No newline at end of file" markers turned into flags on the line they follow.

use std::collections::VecDeque;

use sgd_core::{PatchLine, PatchLineKind};

/// One aligned row: a removed and/or added line, a context line (before == after), or a note.
#[derive(Default)]
pub struct Aligned<'a> {
    pub before: Option<&'a PatchLine>,
    pub after: Option<&'a PatchLine>,
    pub block_start: bool,
    pub note: Option<&'static str>,
    pub message: Option<&'static str>,
    pub hidden_lines: u32,
    pub header_line: Option<&'a str>,
    pub before_no_newline: bool,
    pub after_no_newline: bool,
}

/// "\ No newline at end of file" (the text after the backslash is Git's, unlocalized).
fn is_no_newline_marker(line: &PatchLine) -> bool {
    line.kind == PatchLineKind::Plain && line.text.starts_with("\\ ")
}

/// "@@ -a,b +c,d @@" → c.
fn hunk_new_start(header: &str) -> Option<u32> {
    let plus = header.find(" +")?;
    let digits: &str = &header[plus + 2..];
    let end = digits.bytes().take_while(|b| b.is_ascii_digit()).count();
    if end == 0 { None } else { digits[..end].parse().ok() }
}

/// Walks the patch and calls `emit` for every aligned row, in order. `emit` returns false to stop (too large).
#[allow(unused_assignments)]
pub fn align<'a>(patch: &'a [PatchLine], mut emit: impl FnMut(Aligned<'a>) -> bool) {
    let mut removed: VecDeque<&PatchLine> = VecDeque::new();
    let mut in_run = false;
    let mut adding = false;
    let mut block_start = false;
    let mut has_code = false;
    let mut last_new_line = 0u32;
    // The old side's last line when it has no line terminator (only one line per file can lack one).
    let mut old_without_newline: Option<u32> = None;

    macro_rules! lacks_newline {
        ($before:expr) => {
            match ($before, old_without_newline) {
                (Some(line), Some(number)) => line.old_line == Some(number),
                _ => false,
            }
        };
    }

    // Emits the rest of the removed lines of a run (no added lines pair with them).
    macro_rules! finish_run {
        () => {
            if in_run {
                while let Some(line) = removed.pop_front() {
                    has_code = true;
                    let no_newline = lacks_newline!(Some(line));
                    if !emit(Aligned {
                        before: Some(line),
                        block_start,
                        before_no_newline: no_newline,
                        ..Default::default()
                    }) {
                        return;
                    }
                    block_start = false;
                }
                in_run = false;
                adding = false;
            }
        };
    }

    for (index, line) in patch.iter().enumerate() {
        if is_no_newline_marker(line) {
            continue;
        }
        // A marker right after this line says the line has no terminator.
        let no_newline = patch.get(index + 1).is_some_and(is_no_newline_marker);

        match line.kind {
            PatchLineKind::Added | PatchLineKind::Removed => {
                if line.kind == PatchLineKind::Removed && adding {
                    finish_run!();
                }
                if !in_run {
                    in_run = true;
                    block_start = true;
                }
                if line.kind == PatchLineKind::Removed {
                    if no_newline {
                        old_without_newline = line.old_line;
                    }
                    removed.push_back(line);
                } else {
                    adding = true;
                    has_code = true;
                    last_new_line = line.new_line.unwrap_or(last_new_line);
                    let before = removed.pop_front();
                    let before_no_newline = lacks_newline!(before);
                    if !emit(Aligned {
                        before,
                        after: Some(line),
                        block_start,
                        before_no_newline,
                        after_no_newline: no_newline,
                        ..Default::default()
                    }) {
                        return;
                    }
                    block_start = false;
                }
                continue;
            }
            _ => {}
        }

        finish_run!();
        match line.kind {
            PatchLineKind::Context => {
                has_code = true;
                last_new_line = line.new_line.unwrap_or(last_new_line);
                if !emit(Aligned { before: Some(line), after: Some(line), ..Default::default() }) {
                    return;
                }
            }
            PatchLineKind::Hunk if has_code => {
                let hidden = match hunk_new_start(&line.text) {
                    Some(start) if start > last_new_line + 1 => start - last_new_line - 1,
                    _ => 0,
                };
                if !emit(Aligned { note: Some("… unchanged lines …"), hidden_lines: hidden, ..Default::default() })
                {
                    return;
                }
            }
            PatchLineKind::Header => {
                let text = line.text.as_str();
                if text.starts_with("diff --git ") {
                    // (a file that became a link has a second part: no lines are left out before it)
                    (has_code, last_new_line) = (false, 0);
                }
                let message = if text == "GIT binary patch" || text.starts_with("Binary files ") {
                    Some("Binary file changed")
                } else if text.starts_with("rename from ") {
                    Some("File renamed")
                } else if text.starts_with("copy from ") {
                    Some("File copied")
                } else if text.starts_with("old mode ") {
                    Some("File permissions changed")
                } else {
                    None
                };
                // Every header line goes to the builder (modes, renames, submodules); the message keeps R32's text.
                if !emit(Aligned { message, header_line: Some(text), ..Default::default() }) {
                    return;
                }
            }
            _ => {}
        }
    }
    finish_run!();
}
