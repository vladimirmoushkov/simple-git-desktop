//! A command line that is split without a shell: `gpg.ssh.defaultKeyCommand`, and the programs for ssh where only the name
//! is asked for or no shell is there. Blanks, quotes and backslashes mean what they mean to Git, which is less than a
//! shell makes of them (artifacts/nogit/design/ssh-behaviour.md, section 5; the twin is
//! `generated_command_lines_are_split_as_git_splits_them`).

/// Why a line has no words.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Unfinished {
    Quote,
    Backslash,
}

impl Unfinished {
    /// As Git says it.
    pub(crate) fn text(self) -> &'static str {
        match self {
            Unfinished::Quote => "unclosed quote",
            Unfinished::Backslash => "cmdline ends with \\",
        }
    }
}

const BLANKS: [char; 4] = [' ', '\t', '\n', '\r'];

/// The words of `line`. There is always one more than there are gaps between them, so blanks at an end leave an empty word
/// there: Git hands it on, and a program may count its arguments.
pub(crate) fn split(line: &str) -> Result<Vec<String>, Unfinished> {
    let mut words = Vec::new();
    let mut rest = Some(line);
    while let Some(text) = rest {
        let (word, behind) = first_word(text)?;
        words.push(word);
        rest = behind.map(|text| text.trim_start_matches(BLANKS));
    }
    Ok(words)
}

/// The word `text` begins with, and what comes after the blank that ends it; None at the end of the line.
fn first_word(mut text: &str) -> Result<(String, Option<&str>), Unfinished> {
    let mut word = String::new();
    loop {
        let plain = text.find(|c| BLANKS.contains(&c) || matches!(c, '\'' | '"' | '\\')).unwrap_or(text.len());
        word.push_str(&text[..plain]);
        let mut behind = text[plain..].chars();
        text = match behind.next() {
            None => return Ok((word, None)),
            Some('\'') => {
                let (inside, after) = behind.as_str().split_once('\'').ok_or(Unfinished::Quote)?;
                word.push_str(inside);
                after
            }
            Some('"') => in_double_quotes(behind.as_str(), &mut word)?,
            Some('\\') => {
                word.push(behind.next().ok_or(Unfinished::Backslash)?);
                behind.as_str()
            }
            Some(_) => return Ok((word, Some(behind.as_str()))),
        };
    }
}

/// Adds what stands before the closing quote to `word`, and answers what stands behind it. A backslash protects any
/// character here, where a shell knows a few only.
fn in_double_quotes<'t>(text: &'t str, word: &mut String) -> Result<&'t str, Unfinished> {
    let mut characters = text.chars();
    while let Some(c) = characters.next() {
        word.push(match c {
            '"' => return Ok(characters.as_str()),
            '\\' => characters.next().ok_or(Unfinished::Backslash)?,
            other => other,
        });
    }
    Err(Unfinished::Quote)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines Git was asked about; the ones without words are errors there.
    #[test]
    fn a_line_becomes_the_words_git_makes_of_it() {
        let some: [(&str, &[&str]); 14] = [
            ("ssh-add -L", &["ssh-add", "-L"]),
            ("", &[""]),
            (" a", &["", "a"]),
            ("a \t\r\n", &["a", ""]),
            ("a\u{b}b\u{c}c\u{a0}d", &["a\u{b}b\u{c}c\u{a0}d"]),
            (r#"sh  -c 'a "b" \c' "d \"e\"" f\ g"#, &["sh", "-c", r#"a "b" \c"#, r#"d "e""#, "f g"]),
            ("a '' \"\"", &["a", "", ""]),
            (r#"a"b"'c'd"#, &["abcd"]),
            ("a \\ ", &["a", " "]),
            (r#""\n\$""#, &["n$"]),
            ("a\\\nb", &["a\nb"]),
            ("\u{e9}\\\u{e9}", &["\u{e9}\u{e9}"]),
            ("$HOME * #c", &["$HOME", "*", "#c"]),
            (r"'a\'", &[r"a\"]),
        ];
        for (line, words) in some {
            assert_eq!(split(line).unwrap(), words, "{line:?}");
        }
        for line in ["a 'b", "a \"b", r#"a "b\""#, "'"] {
            assert_eq!(split(line), Err(Unfinished::Quote), "{line:?}");
        }
        for line in ["a \\", r#"a "b\"#, "\\"] {
            assert_eq!(split(line), Err(Unfinished::Backslash), "{line:?}");
        }
    }
}
