//! Whether two commits make the same change, answered without an installed Git: what counts of a change goes into a digest,
//! and equal digests are the same change. What counts is what `git rev-list --cherry-mark` goes by. Two things are told
//! apart here that are one for Git: names that differ only in blanks, and a submodule and a text file that holds the line
//! which `git diff` shows for a submodule. The cases, held against Git, are in `tests/native_same_change.rs`.
//!
//! A commit taken for the same change is left out of a list without a word. So only inside the text of one file may two
//! things look alike, and only where they do for Git. All the rest has a fixed length or its length before it: no content
//! can pass for a name, a mode or the next file.

use crate::errors::Decline;
use sha2::{Digest as _, Sha256};
use std::borrow::Cow;

const SUBMODULE: u32 = 0o160000;

/// What a file is on one side of a commit.
pub(crate) enum Side<'c> {
    /// It isn't there.
    Absent,
    /// A text, as the repository has it: a plain file, an executable one, or the target of a link.
    Text { mode: u32, bytes: &'c [u8] },
    /// A binary file or a submodule: only its id says what it is.
    Id { mode: u32, id: &'c [u8] },
}

impl Side<'_> {
    /// Keeps apart what would otherwise look alike: no file and an empty one, a binary file and a submodule with its id.
    fn kind(&self) -> u8 {
        match self {
            Side::Absent => 0,
            Side::Text { .. } => 1,
            Side::Id { mode: SUBMODULE, .. } => 2,
            Side::Id { .. } => 3,
        }
    }

    fn mode(&self) -> u32 {
        match self {
            Side::Absent => 0,
            Side::Text { mode, .. } | Side::Id { mode, .. } => *mode,
        }
    }

    fn is_text(&self) -> bool {
        matches!(self, Side::Text { .. })
    }

    /// What is compared where the other side is a text: for a submodule the line that `git diff` shows for it.
    fn compared(&self) -> Cow<'_, [u8]> {
        match self {
            Side::Text { bytes, .. } => Cow::Borrowed(bytes),
            Side::Id { mode: SUBMODULE, id } => {
                let digits: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
                Cow::Owned(format!("Subproject commit {digits}\n").into_bytes())
            }
            Side::Absent | Side::Id { .. } => Cow::Borrowed(b""),
        }
    }
}

/// Hands over the lines of the comparison of two texts, the old one and the new one, piece by piece as `git diff` prints
/// them with three lines of context: each line whole, with its mark (b'+', b'-' or b' ') and without "No newline at end of
/// file". For two equal texts there are none. Not asked where neither side is a text.
///
/// Where one of the two is empty (also for a file that comes or goes) there is nothing to compare: every line of the other
/// one is handed over with the same mark, b'-' of the old text and b'+' of the new one. A line break at the very end begins
/// no further line. Such a text can be hundreds of megabytes long: keep nothing of it, and ask for Cancel on the way. An
/// error ends `add`, and nothing of the file is added.
pub(crate) type Pieces<'p> = &'p dyn Fn(&[u8], &[u8], &mut dyn FnMut(u8, &[u8])) -> Result<(), Decline>;

/// What the changes of a commit come to. Two commits whose digests are equal are the same change.
pub(crate) struct ChangeDigest {
    files: Sha256,
}

impl ChangeDigest {
    pub(crate) fn new() -> ChangeDigest {
        ChangeDigest { files: Sha256::new() }
    }

    /// One file, in the order of the paths, in one call. That holds for a file that becomes a link or a submodule, too:
    /// `git diff` shows it as one that goes and one that comes, but what counts is the comparison of its two contents.
    pub(crate) fn add(&mut self, path: &[u8], old: Side<'_>, new: Side<'_>, pieces: Pieces<'_>) -> Result<(), Decline> {
        let mut text = Sha256::new();
        if old.is_text() || new.is_text() {
            pieces(&old.compared(), &new.compared(), &mut |mark, line| add_line(&mut text, mark, line))?;
        }
        self.files.update([old.kind(), new.kind()]);
        self.field(path);
        // A mode that stays doesn't count, so that an edit of an executable file is the edit of a plain one.
        let modes = if old.mode() == new.mode() { [0, 0] } else { [old.mode(), new.mode()] };
        self.files.update(modes.map(u32::to_be_bytes).concat());
        // How long the text is shows only at its end, too late for a length before it. Its digest has a fixed length.
        self.files.update(text.finalize());
        for side in [&old, &new] {
            if let Side::Id { id, .. } = side {
                self.field(id);
            }
        }
        Ok(())
    }

    // id-lint: the digest of a change, not the name of an object
    pub(crate) fn finish(self) -> [u8; 32] {
        self.files.finalize().into()
    }

    fn field(&mut self, bytes: &[u8]) {
        self.files.update((bytes.len() as u64).to_be_bytes());
        self.files.update(bytes);
    }
}

/// Adds a line to the text of a file, with its mark and without blanks and line breaks. Where a line ends doesn't count,
/// as in Git: a new line `a+b` and two new lines `a` and `b` are one text.
fn add_line(text: &mut Sha256, mark: u8, line: &[u8]) {
    // The mark of a line that stays is a blank, and counts as little as the others.
    if mark != b' ' {
        text.update([mark]);
    }
    // (every other byte counts: a form feed and a no-break space are no blanks here)
    for run in line.split(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n')) {
        text.update(run);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: u32 = 0o100644;
    const EXECUTABLE: u32 = 0o100755;
    const LINK: u32 = 0o120000;

    /// A file of a commit: its path, and what it is before and after.
    type File<'c> = (&'c [u8], Side<'c>, Side<'c>);

    fn text(mode: u32, bytes: &(impl AsRef<[u8]> + ?Sized)) -> Side<'_> {
        Side::Text { mode, bytes: bytes.as_ref() }
    }

    fn id(mode: u32, id: &str) -> Side<'_> {
        Side::Id { mode, id: id.as_bytes() }
    }

    /// What the caller does where one of the texts is empty.
    fn whole(old: &[u8], new: &[u8], line: &mut dyn FnMut(u8, &[u8])) -> Result<(), Decline> {
        assert!(old.is_empty() || new.is_empty(), "two texts to compare");
        for (mark, text) in [(b'-', old), (b'+', new)] {
            text.split_inclusive(|byte| *byte == b'\n').for_each(|one| line(mark, one));
        }
        Ok(())
    }

    /// The digest of a commit whose files need no comparison.
    fn digest<const N: usize>(files: [File<'_>; N]) -> [u8; 32] {
        let mut digest = ChangeDigest::new();
        for (path, old, new) in files {
            digest.add(path, old, new, &whole).unwrap();
        }
        digest.finish()
    }

    fn added(content: &str) -> [u8; 32] {
        digest([(b"f", Side::Absent, text(PLAIN, content))])
    }

    fn deleted(content: &str) -> [u8; 32] {
        digest([(b"f", text(PLAIN, content), Side::Absent)])
    }

    /// Adds a file that goes from one mode to another and whose comparison gives `lines`, each with its mark before it.
    fn add_edited(digest: &mut ChangeDigest, path: &str, modes: [u32; 2], lines: &str) {
        let lines: Vec<(u8, &str)> = lines.split_inclusive('\n').map(|line| (line.as_bytes()[0], &line[1..])).collect();
        let without = |mark: u8| lines.iter().filter(|line| line.0 != mark).map(|line| line.1).collect::<String>();
        let (old, new) = (without(b'+'), without(b'-'));
        let pieces = |was: &[u8], is: &[u8], line: &mut dyn FnMut(u8, &[u8])| {
            assert_eq!((was, is), (old.as_bytes(), new.as_bytes()), "the texts to compare, the old one first");
            lines.iter().for_each(|(mark, text)| line(*mark, text.as_bytes()));
            Ok(())
        };
        digest.add(path.as_bytes(), text(modes[0], &old), text(modes[1], &new), &pieces).unwrap();
    }

    fn edited(lines: &str) -> [u8; 32] {
        edited_as("f", [PLAIN, PLAIN], lines)
    }

    fn edited_as(path: &str, modes: [u32; 2], lines: &str) -> [u8; 32] {
        let mut digest = ChangeDigest::new();
        add_edited(&mut digest, path, modes, lines);
        digest.finish()
    }

    #[test]
    fn blanks_and_line_breaks_do_not_count_and_every_other_byte_does() {
        let plain = edited(" 7\n-old\n+new\n");
        for same in [
            " 7\n-old\n+n e w\n",
            " 7\n-old\n+ \t new \t\n",
            " 7\r\n-old\r\n+new\r\n",
            " 7\n-old\n+n\rew\n",
            "  7 \n-old\n+new\n",
            " 7\n-old\n+new",
            " \n 7\n-old\n+new\n",
        ] {
            assert!(edited(same) == plain, "{same:?}");
        }
        for other in [
            " 7\n-old\n+New\n",
            " 7\n-odd\n+new\n",
            " 8\n-old\n+new\n",
            " 7\n-old\n+n\x0cew\n",
            " 7\n-old\n+n\x0bew\n",
            " 7\n-old\n+n\0ew\n",
            " 7\n-old\n+n\u{a0}ew\n",
            " 7\x0c\n-old\n+new\n",
        ] {
            assert!(edited(other) != plain, "{other:?}");
        }
        assert!(edited("-a b\n+ab\n") == edited("-ab\n+a b\n"), "only blanks change");
        for byte in 0..=u8::MAX {
            let with = digest([(b"f", Side::Absent, text(PLAIN, &[b'a', byte, b'b']))]);
            // (a line break inside makes two lines of it, and so one mark more)
            let without = if byte == b'\n' { added("a+b") } else { added("ab") };
            assert_eq!(with == without, matches!(byte, b' ' | b'\t' | b'\r' | b'\n'), "byte {byte}");
        }
    }

    #[test]
    fn marks_count_and_the_ends_of_lines_do_not() {
        assert!(edited("-x\n+a+b\n") == edited("-x\n+a\n+b\n"), "one line, or two with the same text");
        assert!(edited(" a\n b\n+c\n") == edited(" ab\n+c\n"), "lines that stay have no mark");
        assert!(edited("+ab\n+c\n") != edited("+a\n+bc\n"), "the mark is at another place");
        assert!(edited("-x\n+a-b\n") != edited("-x\n-b\n+a\n"), "the same letters, in another order");
        assert!(edited("-old\n+new\n") != edited("-new\n+old\n"), "the reverse change");
        assert!(edited("+a\n") != edited("-a\n"), "comes, or goes");
        assert!(edited(" a\n+b\n") != edited("+a\n+b\n"), "stays, or comes");
        assert!(edited("+new\n k\n") != edited(" k\n+new\n"), "before a line that stays, or after it");
        assert!(edited("+new\n+\n") != edited("+new\n"), "an empty line more");
        assert!(edited("+new\n+\n") == edited("+new\n+ \t\n"), "an empty line, or one of blanks");
    }

    #[test]
    fn names_count_as_they_are() {
        let named = |path| edited_as(path, [PLAIN, PLAIN], "-old\n+new\n");
        for other in ["g", "F", "x/f", "f ", "f\t", " f", "ff", ""] {
            assert!(named(other) != named("f"), "{other:?}");
        }
        assert!(named("a b") != named("ab"), "a blank in a name");
    }

    #[test]
    fn a_mode_counts_where_it_changes_comes_or_goes() {
        let lines = "-old\n+new\n";
        let plain = edited(lines);
        assert!(edited_as("f", [EXECUTABLE, EXECUTABLE], lines) == plain, "an executable file is edited");
        assert!(edited_as("f", [LINK, LINK], lines) == plain, "a link gets another target");
        let made_executable = edited_as("f", [PLAIN, EXECUTABLE], lines);
        assert!(made_executable != plain, "made executable as well");
        assert!(made_executable != edited_as("f", [EXECUTABLE, PLAIN], lines), "the other way round");

        let only_mode = |modes: [u32; 2], content: &str| {
            let mut digest = ChangeDigest::new();
            digest.add(b"f", text(modes[0], content), text(modes[1], content), &|_, _, _| Ok(())).unwrap();
            digest.finish()
        };
        assert!(only_mode([PLAIN, EXECUTABLE], "a\n") == only_mode([PLAIN, EXECUTABLE], ""), "no content is looked at");
        assert!(
            only_mode([PLAIN, EXECUTABLE], "a\n") != only_mode([EXECUTABLE, PLAIN], "a\n"),
            "only the mode, reversed"
        );

        let comes = |mode| digest([(b"f", Side::Absent, text(mode, "a\n"))]);
        let goes = |mode| digest([(b"f", text(mode, "a\n"), Side::Absent)]);
        assert!(comes(PLAIN) != comes(EXECUTABLE) && comes(PLAIN) != comes(LINK), "added");
        assert!(goes(PLAIN) != goes(EXECUTABLE) && goes(PLAIN) != goes(LINK), "deleted");
        // (a damaged folder can have the mode 0 in it; an entry with it is still no missing file)
        assert!(comes(0) != edited_as("f", [0, 0], "+a\n"), "added, or an empty file filled");
        assert!(goes(0) != edited_as("f", [0, 0], "-a\n"), "deleted, or a file emptied");
    }

    #[test]
    fn a_file_that_comes_or_goes_counts_with_all_its_lines() {
        assert!(added("a b\nc\n") == added("ab\n c"), "other blanks, no last line break");
        assert!(added("a+b\n") == added("a\nb\n"), "one line, or two with the same text");
        assert!(deleted("a-b") == deleted("a\r\nb\r\n"), "the same of one that goes");
        assert!(added("ab\nc\n") != added("a\nbc\n") && added("a\nc\n") != added("a\nd\n"), "other lines");
        assert!(added("a\n") != deleted("a\n"), "comes, or goes");
        assert!(added("-a\n") != deleted("+a\n"), "a content like a mark");

        let different = [
            added(""),
            added("\n"),
            added("\n\n"),
            added("a\n"),
            deleted(""),
            deleted("a\n"),
            edited("+a\n"), // an empty file is filled
            edited("-a\n"), // a file is emptied
        ];
        for (number, one) in different.iter().enumerate() {
            assert!(!different[..number].contains(one), "number {number} is like one before it");
        }
    }

    #[test]
    fn what_is_no_text_counts_by_its_ids() {
        let changed = |mode, old, new| digest([(b"f", id(mode, old), id(mode, new))]);
        assert!(changed(PLAIN, "1", "2") == changed(EXECUTABLE, "1", "2"), "a mode that stays");
        assert!(changed(PLAIN, "1", "2") == changed(LINK, "1", "2"), "a link that is no text");
        assert!(changed(PLAIN, "1", "2") != changed(PLAIN, "3", "2"), "another before");
        assert!(changed(PLAIN, "1", "2") != changed(PLAIN, "1", "3"), "another after");
        assert!(changed(PLAIN, "1", "2") != changed(PLAIN, "2", "1"), "the reverse change");
        assert!(changed(PLAIN, "1", "23") != changed(PLAIN, "12", "3"), "the ids have a border");
        assert!(changed(PLAIN, "1", "2") != changed(SUBMODULE, "1", "2"), "a binary file, a submodule");
        assert!(changed(PLAIN, "a b", "2") != changed(PLAIN, "ab", "2"), "an id is no text: all its bytes count");

        let mut without_text = ChangeDigest::new();
        for (old, new) in [(id(SUBMODULE, "1"), id(SUBMODULE, "2")), (Side::Absent, id(PLAIN, "1"))] {
            without_text.add(b"f", old, new, &|_, _, _| panic!("no text to go over")).unwrap();
        }

        let comes = |side| digest([(b"f", Side::Absent, side)]);
        assert!(comes(id(PLAIN, "1")) != comes(id(PLAIN, "2")), "added, another");
        assert!(comes(id(PLAIN, "1")) != comes(id(EXECUTABLE, "1")), "added, with another mode");
        assert!(comes(id(PLAIN, "1")) != comes(text(PLAIN, "1")), "a text like an id");
        assert!(comes(id(PLAIN, "1")) != digest([(b"f", id(PLAIN, "1"), Side::Absent)]), "comes, or goes");
        let made_executable = |is: &'static str| digest([(b"f", id(PLAIN, is), id(EXECUTABLE, is))]);
        assert!(made_executable("1") != made_executable("2"), "only the mode changes, and the contents differ");

        // (the caller never puts a text beside a binary file; it would count all the same)
        let mixed = |old| digest([(b"f", text(PLAIN, old), id(PLAIN, "1"))]);
        assert!(mixed("a\n") != mixed("b\n") && mixed("a\n") == mixed(" a"));
        assert!(mixed("") != digest([(b"f", id(PLAIN, "1"), text(PLAIN, ""))]), "which of the two is the text");
    }

    #[test]
    fn every_file_counts_in_its_order() {
        let pair = |one: (&str, &str), other: (&str, &str)| {
            let mut digest = ChangeDigest::new();
            add_edited(&mut digest, one.0, [PLAIN, PLAIN], one.1);
            add_edited(&mut digest, other.0, [PLAIN, PLAIN], other.1);
            digest.finish()
        };
        let both = pair(("a", "-1\n+2\n"), ("b", "-3\n+4\n"));
        assert!(both == pair(("a", "-1\n+ 2\n"), ("b", "-3\n+4")), "the same twice");
        assert!(both != pair(("a", "-3\n+4\n"), ("b", "-1\n+2\n")), "the changes crossed");
        assert!(both != pair(("b", "-3\n+4\n"), ("a", "-1\n+2\n")), "the other order");
        assert!(both != pair(("a", "-1\n+2\n-3\n"), ("b", "+4\n")), "a line in the other file");
        assert!(both != edited_as("a", [PLAIN, PLAIN], "-1\n+2\n"), "a file more");
        let moved = |from, to| {
            digest([(b"a" as &[u8], text(PLAIN, from), Side::Absent), (b"b", Side::Absent, text(PLAIN, to))])
        };
        assert!(moved("1\n", "1\n") != moved("2\n", "2\n"), "moved, other contents");
    }

    /// A file that becomes a link is one comparison, so lines that both contents have are lines that stay.
    #[test]
    fn a_file_that_becomes_something_else_is_one_comparison() {
        let to_link = |lines| edited_as("f", [PLAIN, LINK], lines);
        assert!(to_link("-a\n+t") == to_link(" \n-a\n+t"), "an empty line more in both");
        assert!(to_link("-c\n+c") != to_link(" c"), "the last line break is all that differs, or nothing");
        assert!(to_link("-a\n+t") != edited("-a\n+t"), "a link in the place of the file, or another text in it");
        assert!(to_link("-a\n+t") != edited_as("f", [EXECUTABLE, LINK], "-a\n+t"), "the file was executable");
        assert!(to_link("-a\n+t") != edited_as("f", [LINK, PLAIN], "-a\n+t"), "a link becomes a file");

        // A submodule beside a text that has the submodule's own line in it: that line stays. With one blank more in it, one
        // line goes and another comes, though without blanks they are equal.
        let beside = |id: &[u8], content: &str, lines: &[(u8, &str)], reverse: bool| {
            let mut digest = ChangeDigest::new();
            let (module, file) = (Side::Id { mode: SUBMODULE, id }, text(PLAIN, content));
            let (old, new) = if reverse { (file, module) } else { (module, file) };
            let pieces = |was: &[u8], is: &[u8], line: &mut dyn FnMut(u8, &[u8])| {
                let module = if reverse { is } else { was };
                assert!(id != b"\x12\x34" || module == b"Subproject commit 1234\n", "{module:?}");
                assert_eq!(if reverse { was } else { is }, content.as_bytes());
                lines.iter().for_each(|(mark, text)| line(*mark, text.as_bytes()));
                Ok(())
            };
            digest.add(b"f", old, new, &pieces).unwrap();
            digest.finish()
        };
        let own = [(b' ', "Subproject commit 1234\n"), (b'+', "x\n")];
        let wider = [(b'-', "Subproject commit 1234\n"), (b'+', "Subproject  commit 1234\n"), (b'+', "x\n")];
        let (one, other) = ("Subproject commit 1234\nx\n", "Subproject  commit 1234\nx\n");
        assert!(beside(b"\x12\x34", one, &own, false) != beside(b"\x12\x34", other, &wider, false));
        assert!(beside(b"\x12\x34", one, &own, true) != beside(b"\x12\x34", other, &wider, true));
        assert!(beside(b"\x12\x34", "", &[], false) != beside(b"\x12\x35", "", &[], false), "another commit");
    }

    /// The commit that the next two tests are about: two new files, `a` with a line `1` and `b` with a line `2`.
    fn two_files() -> [u8; 32] {
        digest([(b"a", Side::Absent, text(PLAIN, "1\n")), (b"b", Side::Absent, text(PLAIN, "2\n"))])
    }

    /// What is written before the text of a new file: what it is, its name behind `length`, its modes.
    fn head(length: &[u8], name: &str) -> Vec<u8> {
        [&[0, 1], length, name.as_bytes(), &[0; 4], &PLAIN.to_be_bytes()].concat()
    }

    const ONE: &[u8] = &1u64.to_be_bytes();

    /// The next test puts these bytes into names and texts. When the layout changes, it has to follow, or it shows nothing.
    #[test]
    fn two_files_are_written_down_like_this() {
        let of_text = |text: &str| Sha256::digest(text).to_vec();
        let written = [head(ONE, "a"), of_text("+1"), head(ONE, "b"), of_text("+2")].concat();
        assert_eq!(two_files()[..], Sha256::digest(written)[..]);
    }

    /// A name or a text that has in it all that stands between two files doesn't pass for these two.
    #[test]
    fn no_name_and_no_content_looks_like_the_next_file() {
        let of_text = Sha256::digest("+1");
        for length in [&[], ONE] {
            let name = [b"a", &head(&[], "")[2..], &of_text, &[0, 1], length, b"b"].concat();
            assert!(digest([(&name, Side::Absent, text(PLAIN, "2\n"))]) != two_files(), "a name, {length:?}");
        }
        for end in [&[][..], &of_text] {
            let content = [b"1", end, &head(ONE, "b"), b"+2"].concat();
            assert!(digest([(b"a", Side::Absent, text(PLAIN, &content))]) != two_files(), "a text, {end:?}");
        }
        let as_git_shows_it =
            "1\ndiff --git a/b b/b\nnew file mode 100644\n--- /dev/null\n+++ b/b\n@@ -0,0 +1 @@\n+2\n";
        for like in [as_git_shows_it, "1\n\0\u{1}b2\n"] {
            assert!(digest([(b"a", Side::Absent, text(PLAIN, like))]) != two_files(), "{like:?}");
        }
    }

    /// The caller's refusal, or its Cancel: with two texts, and on the way through a file that comes or goes.
    #[test]
    fn an_error_of_the_caller_is_told_and_adds_nothing() {
        let mut digest = ChangeDigest::new();
        let sides = [
            (text(PLAIN, "1"), text(PLAIN, "2")),
            (Side::Absent, text(PLAIN, "1\n2")),
            (text(PLAIN, "1\n2"), Side::Absent),
        ];
        for (old, new) in sides {
            let told = digest.add(b"f", old, new, &|_, _, line| {
                line(b'-', b"1");
                Err(Decline::new("too large"))
            });
            assert_eq!(told, Err(Decline::new("too large")));
        }
        assert!(digest.finish() == ChangeDigest::new().finish());
    }

    /// Two commits that change nothing are the same change.
    #[test]
    fn no_file_at_all_is_a_change_of_its_own() {
        assert!(digest([]) == ChangeDigest::new().finish());
        assert!(digest([]) != added(""));
    }
}
