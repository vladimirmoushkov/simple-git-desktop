//! Which large files are not downloaded because a setting leaves them out: `lfs.fetchexclude`, and `lfs.fetchinclude` for all
//! that it does not name. Such a file keeps its pointer, and the server is not asked for it.
//!
//! Each of the two counts by itself: the person's own value, also an empty one, before the one in the repository's
//! `.lfsconfig`. The patterns are those of git-lfs 3.8.1 as it was seen to match them (the table in the tests), which is
//! nearly what `.gitignore` does. A content that is here already is written all the same; git-lfs leaves the pointer then,
//! also of a file that the person committed.

use super::bring::{LONGEST_LFSCONFIG, lfsconfig_in, too_long};
use crate::config_value;
use crate::native_write::config_text;
use git2::{Config, Oid, Repository, Tree};
use std::cell::Cell;
use std::io::Read;
use std::path::Path;

pub(crate) const FILE: &str = ".lfsconfig";
const EXCLUDE: &str = "lfs.fetchexclude";
const INCLUDE: &str = "lfs.fetchinclude";
/// Longer lists are refused.
const LONGEST: usize = 64 * 1024;
/// How many characters, ranges and names all files together may be compared with. A list that needs more is refused: each file
/// is compared with the whole list, and a repository can have very many files.
const STEPS: u64 = 100_000_000;

/// The setting that leaves a file out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct By {
    pub setting: &'static str,
    /// Only the repository's `.lfsconfig` says so.
    pub is_the_repositorys: bool,
}

impl std::fmt::Display for By {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.setting)?;
        if self.is_the_repositorys { f.write_str(" in the repository's .lfsconfig") } else { Ok(()) }
    }
}

struct List {
    by: By,
    patterns: Vec<Pattern>,
}

pub(crate) struct LeftOut {
    exclude: List,
    include: List,
    steps: Steps,
}

/// What is left of [`STEPS`]. None: nothing is.
struct Steps(Cell<u64>);

impl Steps {
    fn take(&self, count: usize) -> Option<()> {
        let left = self.0.get().checked_sub(count as u64);
        self.0.set(left.unwrap_or(0));
        left.map(drop)
    }
}

impl LeftOut {
    /// For a move that brings `brought` as `.lfsconfig` (`Some(None)`: it removes the file). When it leaves the file alone,
    /// the one in the working folder counts, then that of the index and that of HEAD. Err: a value that can't be followed.
    pub(crate) fn of_move(
        repo: &Repository,
        config: &Config,
        brought: Option<Option<(Oid, u32)>>,
    ) -> Result<LeftOut, String> {
        let text = match brought {
            Some(Some((id, mode))) => lfsconfig_in(repo, id, mode)?,
            Some(None) => None,
            None => here(repo)?,
        };
        LeftOut::of(config, text.as_deref())
    }

    /// For the files of `tree` in a folder that is still to be made.
    pub(crate) fn of_tree(repo: &Repository, config: &Config, tree: &Tree<'_>) -> Result<LeftOut, String> {
        let text = committed(repo, tree)?;
        LeftOut::of(config, text.as_deref())
    }

    /// For the files that are in the working folder.
    pub(crate) fn here(repo: &Repository, config: &Config) -> Result<LeftOut, String> {
        LeftOut::of(config, here(repo)?.as_deref())
    }

    fn of(config: &Config, lfsconfig: Option<&[u8]>) -> Result<LeftOut, String> {
        let list = |setting: &'static str| {
            let own = config_value::text(config, setting).map_err(|unusable| unusable.to_string())?;
            let is_the_repositorys = own.is_none();
            let text = match (own, lfsconfig) {
                (Some(own), _) => own,
                (None, None) => String::new(),
                (None, Some(text)) => config_text::value_of(text, setting)
                    .map_err(|reason| format!("{setting} in {FILE} can't be read ({reason})"))?
                    .unwrap_or_default(),
            };
            let by = By { setting, is_the_repositorys };
            if text.len() > LONGEST {
                return Err(format!("{by} is longer than {LONGEST} bytes, which is not followed here"));
            }
            // (the file systems of these two do not tell capitals apart)
            let folds = cfg!(any(windows, target_os = "macos"));
            let patterns = text.split(',').map(str::trim).filter(|one| !one.is_empty());
            Ok(List { by, patterns: patterns.map(|one| Pattern::of(one, folds)).collect() })
        };
        Ok(LeftOut { exclude: list(EXCLUDE)?, include: list(INCLUDE)?, steps: Steps(Cell::new(STEPS)) })
    }

    /// The setting that leaves the file at `path` out. Err: the lists are too long for this many files.
    pub(crate) fn by(&self, path: &str) -> Result<Option<By>, String> {
        if self.exclude.patterns.is_empty() && self.include.patterns.is_empty() {
            return Ok(None);
        }
        let parts: Vec<Vec<char>> = path.split('/').map(|part| part.chars().collect()).collect();
        let is_in = |list: &List| {
            for pattern in &list.patterns {
                match pattern.matches(&parts, &self.steps) {
                    Some(true) => return Ok(true),
                    Some(false) => {}
                    None => {
                        return Err(format!("{} is too long for this many files, which is not followed here", list.by));
                    }
                }
            }
            Ok(false)
        };
        if is_in(&self.exclude)? {
            return Ok(Some(self.exclude.by));
        }
        Ok((!self.include.patterns.is_empty() && !is_in(&self.include)?).then_some(self.include.by))
    }
}

/// `.lfsconfig` as it is now. Only a plain file counts.
fn here(repo: &Repository) -> Result<Option<Vec<u8>>, String> {
    let file = repo.workdir().map(|folder| folder.join(FILE));
    if let Some(file) = file.filter(|file| std::fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file())) {
        let mut text = Vec::new();
        std::fs::File::open(file)
            .and_then(|file| file.take(LONGEST_LFSCONFIG as u64 + 1).read_to_end(&mut text))
            .map_err(|error| format!("{FILE} can't be read ({error})"))?;
        return if text.len() > LONGEST_LFSCONFIG { Err(too_long()) } else { Ok(Some(text)) };
    }
    let staged = repo.index().ok().and_then(|index| index.get_path(Path::new(FILE), 0));
    if let Some(entry) = staged {
        return lfsconfig_in(repo, entry.id, entry.mode);
    }
    repo.head().and_then(|head| head.peel_to_tree()).map_or(Ok(None), |tree| committed(repo, &tree))
}

fn committed(repo: &Repository, tree: &Tree<'_>) -> Result<Option<Vec<u8>>, String> {
    tree.get_name(FILE).map_or(Ok(None), |entry| lfsconfig_in(repo, entry.id(), entry.filemode() as u32))
}

/// "2 files are left out by lfs.fetchexclude": one sentence for each setting that did.
pub(crate) fn said(by: &[By]) -> Vec<String> {
    let mut settings = by.to_vec();
    settings.sort_unstable();
    settings.dedup();
    let count = |setting: &By| by.iter().filter(|one| *one == setting).count();
    let sentence = |setting: By| match count(&setting) {
        1 => format!("1 file is left out by {setting}"),
        some => format!("{some} files are left out by {setting}"),
    };
    settings.into_iter().map(sentence).collect()
}

/// One pattern of a list.
#[derive(Debug)]
struct Pattern {
    /// It has a slash (or a backslash) before its end: it begins at the top. Otherwise it is one name, at any depth.
    is_from_the_top: bool,
    /// None: nothing has such a name.
    names: Option<Vec<Name>>,
    folds: bool,
}

#[derive(Debug, PartialEq)]
enum Name {
    /// `**`: any number of folders.
    Folders,
    Of(Vec<Token>),
}

type Kind = fn(char) -> bool;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// `*`
    Any,
    /// `?`
    One,
    Char(char),
    /// `[...]`
    Class {
        is_not: bool,
        ranges: Vec<(char, char)>,
        kinds: Vec<Kind>,
    },
}

impl Pattern {
    fn of(text: &str, folds: bool) -> Pattern {
        let text = text.trim_end_matches('/');
        let mut names: Vec<Name> = Vec::new();
        let mut is_known = !text.is_empty();
        for part in text.split('/').filter(|part| !part.is_empty()) {
            let name = if part == "**" { Some(Name::Folders) } else { tokens(part, folds).map(Name::Of) };
            match name {
                Some(Name::Folders) if names.last() == Some(&Name::Folders) => {}
                Some(name) => names.push(name),
                None => is_known = false,
            }
        }
        Pattern { is_from_the_top: text.contains(['/', '\\']), names: is_known.then_some(names), folds }
    }

    /// Whether it names the file at `path`, or a folder that the file is in. None: `steps` did not last.
    fn matches(&self, path: &[Vec<char>], steps: &Steps) -> Option<bool> {
        steps.take(1)?;
        let Some(names) = &self.names else { return Some(false) };
        let is = |name: &[Token], part: &[char]| fits(name, part, self.folds, steps);
        if !self.is_from_the_top {
            let Some(Name::Of(name)) = names.first() else { return Some(!names.is_empty()) };
            for part in path {
                if is(name, part)? {
                    return Some(true);
                }
            }
            return Some(false);
        }
        steps.take(names.len())?;
        if names.iter().filter(|name| **name != Name::Folders).count() > path.len() {
            return Some(false);
        }
        // where in the path the names so far can end
        let mut ends = vec![false; path.len() + 1];
        ends[0] = true;
        for (at, name) in names.iter().enumerate() {
            steps.take(path.len() + 1)?;
            let is_last = at + 1 == names.len();
            let mut next = vec![false; path.len() + 1];
            match name {
                // (at the end it stands for something: `a/**` is what is in `a`)
                Name::Folders if is_last => return Some(ends[..path.len()].contains(&true)),
                Name::Folders => {
                    let first = ends.iter().position(|end| *end).unwrap_or(ends.len());
                    next[first..].fill(true);
                }
                Name::Of(name) => {
                    for (at, part) in path.iter().enumerate().filter(|(at, _)| ends[*at]) {
                        next[at + 1] = is(name, part)?;
                    }
                }
            }
            ends = next;
        }
        Some(ends[1..].contains(&true))
    }
}

/// None: a bracket or a backslash that is left open.
fn tokens(part: &str, folds: bool) -> Option<Vec<Token>> {
    let mut out: Vec<Token> = Vec::new();
    let mut rest = part.chars().peekable();
    while let Some(char) = rest.next() {
        out.push(match char {
            '*' if out.last() == Some(&Token::Any) => continue,
            '*' => Token::Any,
            '?' => Token::One,
            '\\' => Token::Char(folded(rest.next()?, folds)),
            '[' => {
                let is_not = rest.next_if(|char| matches!(char, '!' | '^')).is_some();
                let (mut ranges, mut kinds): (Vec<(char, char)>, Vec<Kind>) = (Vec::new(), Vec::new());
                let mut is_first = true;
                loop {
                    let from = match rest.next()? {
                        ']' if !is_first => break,
                        '[' if rest.next_if_eq(&':').is_some() => {
                            let name: String = std::iter::from_fn(|| rest.next_if(|char| *char != ':')).collect();
                            rest.next()?;
                            rest.next_if_eq(&']')?;
                            kinds.push(kind(&name)?);
                            is_first = false;
                            continue;
                        }
                        '\\' => rest.next()?,
                        char => char,
                    };
                    is_first = false;
                    let mut after = rest.clone();
                    // (a `-` before the closing bracket is itself)
                    let to = match (after.next(), after.next()) {
                        (Some('-'), Some(to)) if to != ']' => {
                            rest = after;
                            if to == '\\' { rest.next()? } else { to }
                        }
                        _ => from,
                    };
                    ranges.push((from, to));
                }
                Token::Class { is_not, ranges, kinds }
            }
            char => Token::Char(folded(char, folds)),
        });
    }
    Some(out)
}

/// `[[:alpha:]]` and the like.
fn kind(name: &str) -> Option<Kind> {
    Some(match name {
        "alnum" => |char| char.is_ascii_alphanumeric(),
        "alpha" => |char| char.is_ascii_alphabetic(),
        "blank" => |char| matches!(char, ' ' | '\t'),
        "cntrl" => |char| char.is_ascii_control(),
        "digit" => |char| char.is_ascii_digit(),
        "graph" => |char| char.is_ascii_graphic(),
        "lower" => |char| char.is_ascii_lowercase(),
        "print" => |char| char == ' ' || char.is_ascii_graphic(),
        "punct" => |char| char.is_ascii_punctuation(),
        "space" => |char| char.is_ascii_whitespace() || char == '\u{b}',
        "upper" => |char| char.is_ascii_uppercase(),
        "xdigit" => |char| char.is_ascii_hexdigit(),
        _ => return None,
    })
}

fn folded(char: char, folds: bool) -> char {
    if folds { char.to_lowercase().next().unwrap_or(char) } else { char }
}

/// Whether `part` is named by `tokens`. Only the last star is ever tried again, so that the time is at most the product of
/// both lengths, however many stars there are. None: `steps` did not last.
fn fits(tokens: &[Token], part: &[char], folds: bool, steps: &Steps) -> Option<bool> {
    steps.take(tokens.len())?;
    if tokens.iter().filter(|token| **token != Token::Any).count() > part.len() {
        return Some(false);
    }
    let is = |token: &Token, char: char| match token {
        Token::Any => false,
        Token::One => true,
        Token::Char(wanted) => folded(char, folds) == *wanted,
        Token::Class { is_not, ranges, kinds } => {
            let has = |char: char| {
                ranges.iter().any(|(from, to)| (*from..=*to).contains(&char)) || kinds.iter().any(|kind| kind(char))
            };
            let other = |char: char| has(folded(char, true)) || char.to_uppercase().next().is_some_and(has);
            (has(char) || folds && other(char)) != *is_not
        }
    };
    let (mut at, mut next) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while next < part.len() {
        steps.take(match tokens.get(at) {
            Some(Token::Class { ranges, kinds, .. }) => 3 * (ranges.len() + kinds.len()),
            _ => 1,
        })?;
        if tokens.get(at) == Some(&Token::Any) {
            star = Some((at, next));
            at += 1;
        } else if tokens.get(at).is_some_and(|token| is(token, part[next])) {
            (at, next) = (at + 1, next + 1);
        } else if let Some((of, from)) = star {
            star = Some((of, from + 1));
            (at, next) = (of + 1, from + 1);
        } else {
            return Some(false);
        }
    }
    Some(tokens[at..].iter().all(|token| *token == Token::Any))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left_out(exclude: &str, include: &str) -> LeftOut {
        let list = |setting, text: &str| {
            let patterns = text.split(',').map(str::trim).filter(|one| !one.is_empty());
            let by = By { setting, is_the_repositorys: false };
            List { by, patterns: patterns.map(|one| Pattern::of(one, false)).collect() }
        };
        LeftOut { exclude: list(EXCLUDE, exclude), include: list(INCLUDE, include), steps: Steps(Cell::new(STEPS)) }
    }

    const PATHS: [&str; 10] = [
        "a.bin",
        "x/a.bin",
        "sub/a.bin",
        "x/sub/a.bin",
        "sub/deep/c.bin",
        "x/sub/deep/c.bin",
        "suba/a.bin",
        "sub.bin",
        "a.bin.d/q.bin",
        "a]b.bin",
    ];

    /// What git-lfs 3.8.1 downloaded with `lfs.fetchinclude`, each by `git lfs pull` and by a switch. The digits are places in
    /// [`PATHS`].
    #[test]
    fn patterns_name_the_files_that_git_lfs_was_seen_to_download() {
        for (pattern, files) in [
            ("a.bin", "01236"),
            ("sub", "2345"),
            ("sub/", "2345"),
            ("/sub", "24"),
            ("sub/a.bin", "2"),
            ("/sub/a.bin", "2"),
            ("deep", "45"),
            ("deep/", "45"),
            ("sub/deep", "4"),
            ("deep/c.bin", ""),
            ("*/a.bin", "126"),
            ("sub/*", "24"),
            ("sub/**", "24"),
            ("/sub/*", "24"),
            ("x/*", "135"),
            ("x/**", "135"),
            ("**/sub/**", "2345"),
            ("**/sub", "2345"),
            ("**/a.bin", "01236"),
            ("**/sub/a.bin", "23"),
            ("sub/**/c.bin", "4"),
            ("x/**/c.bin", "5"),
            ("s?b", "2345"),
            ("su*", "234567"),
            ("sub*", "234567"),
            ("sub*/a.bin", "26"),
            ("[!a]*", "12345678"),
            ("[^a]*", "12345678"),
            ("[a-b].bin", "01236"),
            ("[[:alpha:]].bin", "01234568"),
            ("\\a.bin", "0"),
            ("a.bin/", "01236"),
            ("sub/deep/", "4"),
            ("*.bin/", "0123456789"),
            ("*/", "0123456789"),
            ("**/", "0123456789"),
            ("/", ""),
            ("/*", "0123456789"),
            ("/**", "0123456789"),
            ("//sub", "24"),
            ("sub//a.bin", "2"),
            ("a\\]b.bin", "9"),
            ("***", "0123456789"),
            ("x/sub/", "35"),
            ("#a.bin", ""),
            ("a.*in", "01236"),
            ("./a.bin", ""),
            ("sub/../a.bin", ""),
            ("[a", ""),
            ("a.bin,,sub", "0123456"),
        ] {
            let list = left_out("", pattern);
            let named = (0..PATHS.len()).filter(|at| list.by(PATHS[*at]).unwrap().is_none());
            assert_eq!(named.map(|at| at.to_string()).collect::<String>(), files, "{pattern}");
        }
    }

    /// The same for `lfs.fetchexclude`, among other files.
    #[test]
    fn patterns_leave_out_what_git_lfs_was_seen_to_leave_out() {
        let paths = ["a.bin", "b.dat", "sub/a.bin", "sub/deep/c.bin", "sub/B.BIN", "sp ace.bin", "gr\u{f6}\u{df}e.bin"];
        for (pattern, files) in [
            ("*.bin", "02356"),
            ("a.bin", "02"),
            ("/a.bin", "0"),
            ("sub", "234"),
            ("*.BIN", "4"),
            ("A.BIN", ""),
            (" a.bin , b.dat ", "012"),
            ("a.bin b.dat", ""),
            ("!a.bin", ""),
            ("./sub", ""),
            ("sub\\*", ""),
            ("[ab].*", "012"),
            ("{a,b}.*", ""),
            ("", ""),
            (",", ""),
            ("*", "0123456"),
            ("sp ace.bin", "5"),
            ("gr\u{f6}\u{df}e.bin", "6"),
            ("*.bin,!a.bin", "02356"),
        ] {
            let list = left_out(pattern, "");
            let left = (0..paths.len()).filter(|at| list.by(paths[*at]).unwrap().is_some());
            assert_eq!(left.map(|at| at.to_string()).collect::<String>(), files, "{pattern}");
        }
        let both = left_out("sub", "*.bin");
        let by = |path| both.by(path).unwrap().map(|by| by.setting);
        assert_eq!((by("a.bin"), by("b.dat"), by("sub/a.bin")), (None, Some(INCLUDE), Some(EXCLUDE)));
    }

    #[test]
    fn capitals_count_only_where_the_file_system_tells_them_apart() {
        let steps = Steps(Cell::new(STEPS));
        let path: Vec<Vec<char>> = vec!["Sub".chars().collect(), "A.bin".chars().collect()];
        for pattern in ["sub", "SUB/a.BIN", "[r-t]ub", "[[:lower:]].bin"] {
            assert_eq!(Pattern::of(pattern, true).matches(&path, &steps), Some(true), "{pattern}");
            assert_eq!(Pattern::of(pattern, false).matches(&path, &steps), Some(false), "{pattern}");
        }
    }

    /// The list comes from a repository: no pattern may take long, whatever is in it.
    #[test]
    fn a_pattern_full_of_stars_ends_soon() {
        let start = std::time::Instant::now();
        let name = "a".repeat(255);
        let deep = vec![name.as_str(); 16].join("/");
        for pattern in [
            "*a".repeat(LONGEST / 2 - 1),
            "*a".repeat(120) + "b",
            "**/*a".repeat(8) + "/**/b",
            "**/".repeat(20_000) + "b",
        ] {
            assert!(
                left_out(&pattern, "").by(&deep).is_ok_and(|by| by.is_none()) || pattern.starts_with("**/*a"),
                "{}",
                &pattern[..20]
            );
        }
        assert!(!matches!(left_out(&"*a*b,".repeat(LONGEST / 5), "").by(&deep), Ok(Some(_))));
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    }

    /// The list is compared with every file, so a long one and many files together come to an end as well.
    #[test]
    fn a_long_list_for_very_many_files_is_refused() {
        let start = std::time::Instant::now();
        let ranges = format!("*[{}]", (0..15_000).map(|at| char::from_u32(0x4e00 + at).unwrap()).collect::<String>());
        let path = vec!["b".repeat(200); 10].join("/");
        for pattern in [ranges, "*a*b*c,".repeat(LONGEST / 7), "x/y,".repeat(LONGEST / 4)] {
            for list in [left_out(&pattern, ""), left_out("", &pattern)] {
                let error = (0..100_000).find_map(|at| list.by(&format!("{path}/{at}")).err()).expect("it ends");
                assert!(error.starts_with("lfs.fetch") && error.contains("too long for this many files"), "{error}");
                assert!(list.by(&path).is_err(), "it stays so");
            }
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "{:?}", start.elapsed());
        // what people write is far from it
        let list = left_out("*.psd, *.zip, /assets/**/raw, docs", "*.bin, media");
        assert!((0..100_000).all(|at| list.by(&format!("assets/textures/large/file-{at}.bin")).is_ok()));
    }

    #[test]
    fn a_sentence_counts_the_files_of_each_setting() {
        let by = |setting, is_the_repositorys| By { setting, is_the_repositorys };
        let files = [by(INCLUDE, true), by(EXCLUDE, false), by(INCLUDE, true)];
        assert_eq!(
            said(&files),
            [
                "1 file is left out by lfs.fetchexclude",
                "2 files are left out by lfs.fetchinclude in the repository's .lfsconfig"
            ]
        );
    }
}
