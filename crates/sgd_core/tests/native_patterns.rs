//! The patterns of `.gitignore`, `.gitattributes` and `info/sparse-checkout`, and the lines they stand in, against the real
//! Git: `git check-attr`, `git check-ignore --no-index` and `git sparse-checkout check-rules` answer for every case.
//! Short patterns are tried completely, longer ones and whole files are generated from fixed seeds.

mod common;

use common::{Sandbox, run};
use sgd_core::IgnoreAnswer;
use sgd_core::pattern_probe::{self, AttributeFiles};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

struct Dice(u64);

impl Dice {
    /// `SIMPLE_GIT_DESKTOP_PATTERN_SEED=<number>` gives every generated test other cases.
    fn new(seed: u64) -> Dice {
        let other = std::env::var("SIMPLE_GIT_DESKTOP_PATTERN_SEED").ok().and_then(|text| text.parse::<u64>().ok());
        Dice(seed.wrapping_add(other.unwrap_or(0).wrapping_mul(1_000_003)))
    }

    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((mixed ^ (mixed >> 31)) % limit as u64) as usize
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn join(&mut self, pieces: &[&'static [u8]], most: usize) -> Vec<u8> {
        (0..1 + self.below(most)).flat_map(|_| self.pick(pieces).to_vec()).collect()
    }
}

/// Runs Git in `directory` with `input`; an exit code of 1 is an answer ("none of them") of `check-ignore`.
fn ask(directory: &Path, args: &[&str], input: Vec<u8>) -> Vec<Vec<u8>> {
    let mut child = common::command()
        .current_dir(directory)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start git");
    let mut pipe = child.stdin.take().expect("stdin");
    let writer = std::thread::spawn(move || pipe.write_all(&input));
    let output = child.wait_with_output().expect("git ends");
    writer.join().expect("the writer ends").expect("git reads its input");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(matches!(output.status.code(), Some(0 | 1)) && !said.contains("fatal"), "git {args:?}: {said}");
    let mut fields: Vec<Vec<u8>> = output.stdout.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect();
    assert_eq!(fields.pop().as_deref(), Some(&b""[..]), "the output ends with a NUL");
    fields
}

fn with_nul<T: AsRef<[u8]>>(paths: &[T]) -> Vec<u8> {
    paths.iter().flat_map(|path| [path.as_ref(), &b"\0"[..]].concat()).collect()
}

fn text(bytes: &[u8]) -> String {
    bytes.escape_ascii().to_string()
}

/// Fails with the first differences and their number.
fn none(differences: Vec<String>, asked: usize) {
    assert!(asked > 0, "nothing was asked");
    let first = differences.iter().take(60).cloned().collect::<Vec<_>>().join("\n");
    assert!(differences.is_empty(), "{} of {asked} answers differ from Git's:\n{first}", differences.len());
}

// ---------------------------------------------------------------------------------------------------------------
// Attributes

type Answers = Vec<BTreeMap<String, String>>;

fn git_attributes(repo: &Path, fold: bool, paths: &[&str]) -> Answers {
    run(repo, &["config", "core.ignorecase", if fold { "true" } else { "false" }]);
    let fields = ask(repo, &["check-attr", "-z", "--stdin", "-a"], with_nul(paths));
    let mut answers: BTreeMap<Vec<u8>, BTreeMap<String, String>> = BTreeMap::new();
    for field in fields.chunks(3) {
        let shown = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        answers.entry(field[0].clone()).or_default().insert(shown(&field[1]), shown(&field[2]));
    }
    paths.iter().map(|path| answers.get(path.as_bytes()).cloned().unwrap_or_default()).collect()
}

fn our_attributes(files: &AttributeFiles, paths: &[&str]) -> Answers {
    pattern_probe::attributes(files, paths)
        .into_iter()
        .map(|answer| answer.expect("the attributes are read").into_iter().collect())
        .collect()
}

/// A pattern in quotes, every byte as three octal digits: any pattern can be written so.
fn quoted(pattern: &[u8]) -> String {
    let inside: String = pattern.iter().map(|byte| format!("\\{byte:03o}")).collect();
    format!("\"{inside}\"")
}

/// Asks Git and us which of `paths` each pattern matches: every pattern gives a name of its own.
fn compare_patterns(repo: &Path, patterns: &[Vec<u8>], paths: &[&str], differences: &mut Vec<String>) -> usize {
    // (a file above 64 KiB is refused by us)
    const FILE: usize = 60 * 1024;
    let mut left = patterns;
    let mut matched = 0;
    while !left.is_empty() {
        let mut lines = String::new();
        let mut count = 0;
        while count < left.len() && lines.len() + 4 * left[count].len() + 20 < FILE {
            lines += &format!("{} p{count}\n", quoted(&left[count]));
            count += 1;
        }
        let (part, rest) = left.split_at(count);
        left = rest;
        std::fs::write(repo.join(".gitattributes"), lines).expect("write");
        for fold in [false, true] {
            let files = AttributeFiles { worktree: repo.to_path_buf(), ignore_case: fold, ..Default::default() };
            let theirs = git_attributes(repo, fold, paths);
            let ours = our_attributes(&files, paths);
            for ((path, theirs), ours) in paths.iter().zip(theirs).zip(ours) {
                matched += theirs.len();
                let names = |of: &BTreeMap<String, String>| of.keys().cloned().collect::<BTreeSet<_>>();
                for name in names(&theirs).symmetric_difference(&names(&ours)) {
                    let pattern = &part[name[1..].parse::<usize>().expect("a number")];
                    let who = if theirs.contains_key(name) { "Git only" } else { "ours only" };
                    differences.push(format!("{} on {path:?}, ignore case {fold}: {who}", text(pattern)));
                }
            }
        }
    }
    assert!(matched > 0, "Git matched something");
    patterns.len() * paths.len() * 2
}

/// Every word over `letters` with 1 to `longest` of them.
fn words(letters: &[&str], longest: usize) -> Vec<String> {
    let mut all = Vec::new();
    let mut last = vec![String::new()];
    for _ in 0..longest {
        last = last.iter().flat_map(|word| letters.iter().map(move |letter| format!("{word}{letter}"))).collect();
        all.extend(last.iter().cloned());
    }
    all
}

/// Every path over `letters` and `/`, no part of it empty.
fn paths_of(letters: &[&str], longest: usize) -> Vec<String> {
    let letters = [letters, &["/"]].concat();
    words(&letters, longest).into_iter().filter(|path| path.split('/').all(|part| !part.is_empty())).collect()
}

fn as_str(paths: &[String]) -> Vec<&str> {
    paths.iter().map(String::as_str).collect()
}

#[test]
fn every_short_pattern_of_stars_and_slashes_matches_what_git_matches() {
    let sandbox = Sandbox::new("patterns_stars");
    let repo = sandbox.init("repo");
    let patterns: Vec<Vec<u8>> = words(&["a", "*", "/", "?", "\\"], 5).into_iter().map(String::into_bytes).collect();
    let mut differences = Vec::new();
    let mut asked = compare_patterns(&repo, &patterns, &as_str(&paths_of(&["a", "b"], 5)), &mut differences);
    let long: Vec<Vec<u8>> = words(&["a", "**", "*", "/"], 6).into_iter().map(String::into_bytes).collect();
    let paths = ["a", "aa", "a/a", "b/a", "a/b", "a/b/a", "b/a/a", "a/b/b/a", "aa/b/aa", "b/b/b/b", "ab/a", "a/ba/a"];
    asked += compare_patterns(&repo, &long, &paths, &mut differences);
    none(differences, asked);
}

#[test]
fn every_short_bracket_matches_what_git_matches() {
    let sandbox = Sandbox::new("patterns_brackets");
    let repo = sandbox.init("repo");
    let inside = words(&["a", "c", "-", "[", "]", "!", "^", "\\", "/", ":", "C"], 4);
    let patterns: Vec<Vec<u8>> = inside.into_iter().map(|word| format!("[{word}").into_bytes()).collect();
    let mut paths =
        vec!["a", "b", "c", "d", "A", "B", "C", "D", "-", "[", "]", "!", "^", ":", "Z", "_", "a]", "[]", "b/c"];
    if !cfg!(windows) {
        paths.push("\\");
    }
    let mut differences = Vec::new();
    let asked = compare_patterns(&repo, &patterns, &paths, &mut differences);
    none(differences, asked);
}

const CLASSES: &[&str] = &[
    "alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space", "upper", "xdigit",
    "word", "ALPHA", "alph", "", "alpha ", "ascii",
];

#[test]
fn character_classes_hold_the_bytes_git_says() {
    let sandbox = Sandbox::new("patterns_classes");
    let repo = sandbox.init("repo");
    let mut patterns = Vec::new();
    for class in CLASSES {
        for form in [
            "[[:@:]]",
            "[![:@:]]",
            "[^[:@:]x]",
            "[[:@:]-z]",
            "[a-[:@:]]",
            "[[:@:]",
            "[[:@]",
            "[:@:]",
            "[[:@:][:digit:]]",
            "[_[:@:]",
        ] {
            patterns.push(form.replace('@', class).into_bytes());
        }
    }
    // (every byte but NUL, which ends a path, and `/`; those that aren't text come with the ignore rules)
    let paths: Vec<String> = (1..128u8)
        .filter(|byte| *byte != b'/' && !(cfg!(windows) && *byte == b'\\'))
        .map(|byte| (byte as char).to_string())
        .filter(|path| path != ".")
        .chain(["\u{e9}".to_string(), "\u{c9}".to_string(), "e]".to_string()])
        .collect();
    let mut differences = Vec::new();
    let asked = compare_patterns(&repo, &patterns, &as_str(&paths), &mut differences);
    none(differences, asked);
}

const PIECES: &[&[u8]] = &[
    b"a",
    b"b",
    b"c",
    b"A",
    b"C",
    b"ab",
    b"/",
    b"/",
    b"/",
    b"*",
    b"*",
    b"**",
    b"**/",
    b"/**",
    b"/**/",
    b"***",
    b"?",
    b"[a-c]",
    b"[!a]",
    b"[^b/]",
    b"[A-C]",
    b"[c-a]",
    b"[]a]",
    b"[[:alpha:]]",
    b"[![:upper:]]",
    b"[",
    b"]",
    b"\\",
    b"\\*",
    b"\\a",
    b"\\/",
    b"\\\\",
    b".",
    b" ",
    b"!",
    b"#",
    b"\xc3\xa9",
    b"\xe9",
];

const PARTS: &[&str] =
    &["a", "b", "c", "ab", "abc", "A", "Ab", "cc", "a.b", "a b", ".a", "\u{e9}", "a]", "*", "!a", "#a"];

#[test]
fn generated_patterns_match_what_git_matches() {
    let sandbox = Sandbox::new("patterns_generated");
    let repo = sandbox.init("repo");
    let mut dice = Dice::new(20_261_223);
    let mut differences = Vec::new();
    let mut asked = 0;
    for _ in 0..4 {
        let patterns: Vec<Vec<u8>> = (0..4000).map(|_| dice.join(PIECES, 7)).collect();
        let mut paths = BTreeSet::new();
        while paths.len() < 150 {
            let parts: Vec<&str> = (0..1 + dice.below(5)).map(|_| dice.pick(PARTS)).collect();
            paths.insert(parts.join("/"));
        }
        let paths: Vec<String> = paths.into_iter().collect();
        asked += compare_patterns(&repo, &patterns, &as_str(&paths), &mut differences);
    }
    none(differences, asked);
}

/// Compares whole attribute files, which are in `repo` and named by `files`.
fn compare_files(repo: &Path, files: &mut AttributeFiles, paths: &[&str], what: &str, differences: &mut Vec<String>) {
    for fold in [false, true] {
        files.ignore_case = fold;
        let theirs = git_attributes(repo, fold, paths);
        for ((path, theirs), ours) in paths.iter().zip(theirs).zip(our_attributes(files, paths)) {
            if theirs != ours {
                differences.push(format!("{what} on {path:?}, ignore case {fold}: Git {theirs:?}, ours {ours:?}"));
            }
        }
    }
}

const LINES: &[&str] = &[
    "a x",
    "a\tx",
    "  a x",
    "\ta x",
    "\ra x",
    "\u{b}a x",
    "\u{c}a x",
    "a\u{b}x",
    "a x\u{b}y",
    "a x\ry",
    "a x\r",
    "a x\r\r",
    "#a x",
    " #a x",
    "a #x",
    "a x #y",
    "a",
    "a ",
    "a x\ty  z ",
    "",
    " ",
    "\r",
    "a x\u{c}",
    "\\ x",
    "a\\ x",
    "a\\ b x",
    // quotes
    "\"a\" x",
    "\"a\"x",
    "\"a\"x y",
    "\"a\"\tx",
    "\"a\"",
    "\"a b\" x",
    "\"a\\142\" x",
    "\"a x",
    "\"a\\q\" x",
    "\"\\a\" x",
    "\"\" x",
    "\"a\"\" x",
    "\"!a\" x",
    "!a x",
    "\\!a x",
    "\"\\!a\" x",
    "\"\\\\!a\" x",
    "\"\\141\" x",
    "\"\\1\" x",
    "\"\\14\" x",
    "\"\\400\" x",
    "\"\\777\" x",
    "\"\\0141\" x",
    "\"a\\\" x",
    "\"\\\"\" x",
    "\"\\303\\251\" x",
    "\"a\\tb\" x",
    "\"\\x61\" x",
    "\"\\n\" x",
    "\"a/\" x",
    "\"/a\" x",
    "\"#a\" x",
    "\"\\101\" x",
    "\"\\148\" x",
    "\"\\e\" x",
    "\"\\?a\" x",
    "\"\\'a\" x",
    "\"a\\000b\" x",
    "\"\\000\" x",
    // states
    "a -x",
    "a !x",
    "a x=v",
    "a -x=v",
    "a !x=v",
    "a =v",
    "a -",
    "a !",
    "a x=",
    "a x=a=b",
    "a --x",
    "a !-x",
    "a -!x",
    "a !!x",
    "a x-",
    "a .x",
    "a x.y",
    "a _x",
    "a 9",
    "a x/y",
    "a x,y",
    "a x\u{e9}",
    "a x=\u{e9}",
    "a x=\"b c\"",
    "a X x",
    "a x+",
    "a x -x",
    "a -x x",
    "a x !x",
    "a !x x",
    "a x=1 x=2",
    "a x=1 -x",
    "a x=set",
    "a x=unset",
    "a x=unspecified",
    "a x=#",
    "a builtin_x",
    "a builtin_",
    "a y builtin_x=1",
    "a -builtin_x",
    "a builtin",
    "a Builtin_x",
    "a xbuiltin_",
    // macros
    "a binary",
    "a binary diff",
    "a diff binary",
    "a -binary",
    "a !binary",
    "a binary=x",
    "a !diff binary",
    "[attr]",
    "[attr] ",
    "[attr]m x -y z=1\na m",
    "a m\n[attr]m x",
    "[attr]m\na m",
    "[attr] m x\na m",
    "[attr]  m x\na m",
    "[attr] m x\nab m",
    "[attr]\tm x\nab m",
    "[attr] m=1 -x\nab m",
    "[attr] -x\nab m",
    "\"[attr]\" m x\nab m",
    "\"[attr]\"m x\nab m",
    "\"[attr] m\" x\nab m",
    "\"[attr] m y\" x\nab m",
    "[attr]m  x\r\na m\r",
    "[attr]-m x\na m",
    "[attr]!m x\na m",
    "[attr]m=1 x\na m",
    "[attr]\u{e9} x\na m",
    "\"[attr]m\" x\na m",
    "\"[attr] m\" x\na m",
    "\"[attr]m y\" x\na m",
    "\"[attr]\"m x\na m",
    "\"[attr] \" m x\na m",
    "\"[attr]m\"y x\na m",
    "\"[attr]m\\ty\" x\na m",
    "\"[attr]m\\ny\" x\na m",
    "\"[attr]\" m x\na m",
    "[attr]m m x\na m",
    "[attr]m n\n[attr]n m x\na n",
    "[attr]m x\n[attr]m y\na m",
    "[attr]binary foo\na binary",
    "[attr]m x -y\na y m",
    "[attr]m x -y\na m y",
    "[attr]m !x\na x\na m",
    "[attr]builtin_m x\na builtin_m\na y",
    "[ATTR]m x\na m",
];

#[test]
fn attribute_lines_of_every_form_are_read_as_git_reads_them() {
    let sandbox = Sandbox::new("patterns_lines");
    let repo = sandbox.init("repo");
    let paths = [
        "a", "ab", "d/a", "\"a", "\"a\"", "\"aq\"", "!a", "A", "m", "a b", "a\tb", "#a", "\u{e9}", "\"", "x61", "aH",
        "?a", "\u{c}8",
    ];
    let mut files = AttributeFiles { worktree: repo.clone(), ..Default::default() };
    let mut differences = Vec::new();
    for lines in LINES {
        // with and without the line end, and before another line that must not suffer
        for whole in
            [lines.to_string(), format!("{lines}\n"), format!("\u{feff}{lines}\n"), format!("{lines}\n* last\n")]
        {
            std::fs::write(repo.join(".gitattributes"), &whole).expect("write");
            compare_files(&repo, &mut files, &paths, &format!("{whole:?}"), &mut differences);
        }
    }
    none(differences, LINES.len() * 4 * paths.len() * 2);
}

#[test]
fn a_very_long_attribute_line_is_left_out_where_git_leaves_it_out() {
    let sandbox = Sandbox::new("patterns_long_lines");
    let repo = sandbox.init("repo");
    let mut files = AttributeFiles { worktree: repo.clone(), ..Default::default() };
    let mut differences = Vec::new();
    for length in 2040..2055 {
        let value = "v".repeat(length - 4);
        for whole in [
            format!("a x={value}"),
            format!("a x={value}\nb y\n"),
            format!("a x={}\r\nb y\r\n", &value[1..]),
            format!("a x={}\r", &value[1..]),
            format!("a x={}\r\r\nb y\r\n", &value[2..]),
            format!("{}a x\nb y\n", " ".repeat(length - 3)),
            format!("{} x\nb y\n", "a".repeat(length - 2)),
            format!("a x{}\nb y\n", " ".repeat(length - 3)),
            format!("#{}\nb y\n", "#".repeat(length - 1)),
            format!("\u{feff}a x={}\nb y\n", &value[3..]),
        ] {
            std::fs::write(repo.join(".gitattributes"), &whole).expect("write");
            let named = format!("a line of {length} bytes: {}...", text(&whole.as_bytes()[..6]));
            compare_files(&repo, &mut files, &["a", "b"], &named, &mut differences);
        }
    }
    none(differences, 15 * 10 * 4);
}

fn attribute_line(dice: &mut Dice, macros: bool) -> Vec<u8> {
    const NAMES: &[&str] = &["x", "y", "z", "x", "y", "m", "n", "binary", "diff", "text", "eol", "merge"];
    const ODD: &[&[u8]] =
        &[b"-", b"!", b"=1", b"--x", b"x/y", b"#", b"builtin_x", b"\xc3\xa9", b"x=\xc3\xa9", b"x\xe9=1"];
    const BLANKS: &[&[u8]] = &[b" ", b" ", b"  ", b"\t", b" \t ", b"\r"];
    let mut line = if dice.chance(5) { dice.pick(BLANKS).to_vec() } else { Vec::new() };
    if macros && dice.chance(15) {
        line.extend_from_slice(b"[attr]");
        line.extend_from_slice(dice.pick(&["m", "n", "binary", "x"]).as_bytes());
    } else {
        let mut pattern = match dice.below(4) {
            0 => dice.pick(&["*", "a", "b", "*.c", "d/", "/a", "d/*", "**/a", "e/a"]).as_bytes().to_vec(),
            _ => dice.join(PIECES, 4),
        };
        if dice.chance(15) {
            pattern = quoted(&pattern).into_bytes();
        } else if dice.chance(5) {
            pattern = [&b"\""[..], &pattern, &b"\""[..]].concat();
        }
        line.extend(pattern);
    }
    for _ in 0..dice.below(5) {
        line.extend_from_slice(dice.pick(BLANKS));
        if dice.chance(3) {
            line.extend_from_slice(dice.pick(ODD));
            continue;
        }
        line.extend_from_slice(dice.pick(&["", "", "", "-", "!"]).as_bytes());
        line.extend_from_slice(dice.pick(NAMES).as_bytes());
        line.extend_from_slice(dice.pick(&["", "", "", "=1", "=v=w", "="]).as_bytes());
    }
    line.extend_from_slice(dice.pick(&[b"\n", b"\n", b"\n", b"\r\n", b" \n"]));
    line
}

fn attribute_file(dice: &mut Dice, macros: bool) -> Vec<u8> {
    (0..dice.below(8)).flat_map(|_| attribute_line(dice, macros)).collect()
}

#[test]
fn generated_attribute_files_take_their_places_as_in_git() {
    let sandbox = Sandbox::new("patterns_places");
    let repo = sandbox.init("repo");
    let global = sandbox.write(&sandbox.root, "global-attributes", "");
    run(&repo, &["config", "core.attributesFile", &global.to_string_lossy().replace('\\', "/")]);
    let info = repo.join(".git").join("info").join("attributes");
    std::fs::create_dir_all(info.parent().expect("a folder")).expect("create");
    std::fs::create_dir_all(repo.join("d").join("e")).expect("create");
    let mut files = AttributeFiles {
        worktree: repo.clone(),
        info: Some(info.clone()),
        global: Some(global.clone()),
        ignore_case: false,
    };
    let paths = ["a", "b", "ab", "f.c", "A", "d/a", "d/b", "d/f.c", "d/e/a", "d/e/c", "d/e/f.c", "e/a", "e/x/a"];
    let mut dice = Dice::new(7);
    let mut differences = Vec::new();
    let rounds = 250;
    for round in 0..rounds {
        let places = [
            &info,
            &repo.join("d/e/.gitattributes"),
            &repo.join("d/.gitattributes"),
            &repo.join(".gitattributes"),
            &global,
        ];
        let mut said = String::new();
        for place in places {
            // (macros are written into the files of folders as well, where Git does not take them)
            let bytes = attribute_file(&mut dice, true);
            said += &format!(" | {}", text(&bytes));
            std::fs::write(place, bytes).expect("write");
        }
        compare_files(&repo, &mut files, &paths, &format!("round {round}{said}"), &mut differences);
    }
    none(differences, rounds * paths.len() * 2);
}

#[test]
fn an_attribute_file_git_finds_too_large_is_not_read_by_us_either() {
    let sandbox = Sandbox::new("patterns_large");
    let repo = sandbox.init("repo");
    let file = repo.join(".gitattributes");
    std::fs::write(&file, "a x\n").expect("write");
    let files = AttributeFiles { worktree: repo.clone(), ..Default::default() };
    assert_eq!(git_attributes(&repo, false, &["a"]), our_attributes(&files, &["a"]));
    std::fs::OpenOptions::new().append(true).open(&file).expect("open").set_len(100 * 1024 * 1024 + 1).expect("length");
    assert!(git_attributes(&repo, false, &["a"])[0].is_empty(), "Git leaves the file out");
    assert!(pattern_probe::attributes(&files, &["a"])[0].is_err(), "we name it");
}

// ---------------------------------------------------------------------------------------------------------------
// Ignore rules

/// The tree each case gets in a folder of its own. Those with a `/` at the end are folders.
fn tree() -> Vec<Vec<u8>> {
    let mut paths: Vec<&[u8]> = vec![
        b"b",
        b"c",
        b"A",
        b"a.c",
        b"#c",
        b"!c",
        b"a b",
        b"a]",
        b"-",
        b"a/",
        b"a/a",
        b"a/b",
        b"a/c/",
        b"a/c/a",
        b"a/c/b/",
        b"a/c/b/c",
        b"ab/",
        b"ab/c",
        b"ab/b/",
        b"ab/b/c",
        b"C/",
        b"C/a",
        b"\xc3\xa9",
    ];
    if cfg!(target_os = "linux") {
        paths.extend([&b"b "[..], b"b  ", b"b\t", b"b\r", b"*", b"\xe9", b"a/\xe9/", b"a/\xe9/b", b"\xff", b"b\xc3"]);
    } else {
        // names that differ in case only are one file on Windows and macOS
        paths.retain(|path| !path.starts_with(b"A") && !path.starts_with(b"C"));
    }
    paths.into_iter().map(<[u8]>::to_vec).collect()
}

fn on_disk(root: &Path, path: &[u8]) -> PathBuf {
    #[cfg(unix)]
    let relative: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(path);
    #[cfg(not(unix))]
    let relative = std::str::from_utf8(path).expect("text");
    root.join(relative)
}

fn plant(root: &Path) {
    for path in tree() {
        let full = on_disk(root, &path);
        if path.ends_with(b"/") {
            std::fs::create_dir_all(full).expect("create");
        } else {
            std::fs::create_dir_all(full.parent().expect("a folder")).expect("create");
            std::fs::write(full, "").expect("write");
        }
    }
}

/// Every path of the tree below each folder of `folders`, asked of Git and of us; `cases` says what is in each folder.
fn compare_ignored(repo: &Path, folders: &[String], cases: &[String], differences: &mut Vec<String>) -> usize {
    let mut asked = 0;
    let mut named = 0;
    for fold in [false, true] {
        run(repo, &["config", "core.ignorecase", if fold { "true" } else { "false" }]);
        let paths: Vec<(usize, Vec<u8>)> = folders
            .iter()
            .enumerate()
            .flat_map(|(at, folder)| tree().into_iter().map(move |path| (at, [folder.as_bytes(), &path].concat())))
            .collect();
        let bare: Vec<&[u8]> = paths.iter().map(|(_, path)| path.strip_suffix(b"/").unwrap_or(path)).collect();
        let fields = ask(repo, &["check-ignore", "-v", "-n", "-z", "--no-index", "--stdin"], with_nul(&bare));
        assert_eq!(fields.len(), paths.len() * 4, "one answer for each path");
        let git = common::native(Vec::new());
        let location = git.open(repo).expect("open");
        let wanted: Vec<Vec<u8>> = paths.iter().map(|(_, path)| path.clone()).collect();
        let ours = pattern_probe::ignored(&git, &location, &wanted);
        for (((at, path), answer), ours) in paths.iter().zip(fields.chunks(4)).zip(ours) {
            let theirs = !answer[2].is_empty() && !answer[2].starts_with(b"!");
            named += usize::from(theirs);
            let want = if theirs { IgnoreAnswer::Ignored } else { IgnoreAnswer::NotIgnored };
            if ours != want {
                let (line, pattern) = (text(&answer[1]), text(&answer[2]));
                differences.push(format!(
                    "{} on {}, ignore case {fold}: Git {want:?} (line {line}: {pattern}), ours {ours:?}",
                    cases[*at],
                    text(path)
                ));
            }
        }
        asked += paths.len();
    }
    assert!(named > 0, "Git ignored something");
    asked
}

/// Gives each case a folder with the tree and a `.gitignore` of its own.
fn compare_ignore_files(name: &str, cases: &[Vec<u8>]) {
    let sandbox = Sandbox::new(name);
    let repo = sandbox.init("repo");
    let folders: Vec<String> = (0..cases.len()).map(|at| format!("t{at}/")).collect();
    for (folder, case) in folders.iter().zip(cases) {
        plant(&repo.join(folder));
        std::fs::write(repo.join(folder).join(".gitignore"), case).expect("write");
    }
    let shown: Vec<String> = cases.iter().map(|case| text(case)).collect();
    let mut differences = Vec::new();
    let asked = compare_ignored(&repo, &folders, &shown, &mut differences);
    none(differences, asked);
}

const IGNORE_LINES: &[&[u8]] = &[
    b"b",
    b"b ",
    b"b  ",
    b"b\\ ",
    b"b\\  ",
    b"b \\ ",
    b"b\\ \\ ",
    b"b\\\\ ",
    b"b\\\\\\ ",
    b"b\t",
    b"b\t ",
    b"b \t",
    b" b",
    b"!b",
    b"\\!c",
    b"#c",
    b"\\#c",
    b" #c",
    b"b\r",
    b"b\r\n",
    b"b \r\n",
    b"b\r\r\n",
    b"b \r",
    b"b\\ \r\n",
    b"b\\\r\n",
    b"b\\",
    b"\\",
    b"\\\\",
    b"\\ ",
    b" ",
    b"!",
    b"!\n*",
    b"*\n!",
    b"*\n! ",
    b"*\n!\\!c",
    b"!!c",
    b"*\n!!c",
    b"*\n!b",
    b"/",
    b"!/",
    b"*\n!/",
    b"a",
    b"a/",
    b"a\n!a/b",
    b"a/*\n!a/c",
    b"a/*\n!a/c\n!a/c/a",
    b"a/**",
    b"/a/",
    b"c/a",
    b"**/a",
    b"**/",
    b"*/",
    b"\xef\xbb\xbfb",
    b"c\n\xef\xbb\xbfb",
    b"\xef\xbb\xbf#c\nb",
    b"\xef\xbb\xbf",
    b"\xe9",
    b"[\xe9]",
    b"[\x80-\xff]",
    b"?",
    b"??",
    b"[!a]",
    b"b?",
    b"b*",
    b"\r\n",
    b"\n\n\nb",
    b"*\r\n!b\r\n",
    b"\"b\"",
    b"\\b",
    b"!\\b",
    b"*\n!\\b",
    b"b\n#b\n",
    b"a/\\",
    b"a/b\\",
    b"b[ ",
    b"a\\/b",
    b"/a/b ",
    b"*\n!a/\n!a/b",
    b"*\n!*/\n!c",
    b"A",
    b"[A-C]",
    b"[[:upper:]]",
    b"\\A",
    b"//b",
    b"a//b",
    b"a/c/",
    b"ab**/c",
];

#[test]
fn ignore_lines_of_every_form_are_read_as_git_reads_them() {
    let cases: Vec<Vec<u8>> = IGNORE_LINES
        .iter()
        .flat_map(|line| [line.to_vec(), [line, &b"\n"[..]].concat(), [line, &b"\n-\n"[..]].concat()])
        .collect();
    compare_ignore_files("patterns_ignore_lines", &cases);
}

fn ignore_line(dice: &mut Dice) -> Vec<u8> {
    let mut line = dice.pick(&[&b""[..], b"", b"", b"", b"", b"!", b"!", b"/", b"#", b" "]).to_vec();
    line.extend(match dice.below(3) {
        0 => dice.pick(&["*", "a", "b", "c", "a/", "/a", "a/*", "**/c", "a/c", "*.c", "ab/**"]).as_bytes().to_vec(),
        _ => dice.join(PIECES, 5),
    });
    line.extend_from_slice(dice.pick(&[&b""[..], b"", b"", b"", b"", b"", b"/", b" ", b"  ", b"\\ ", b"\t", b"\\  "]));
    line.extend_from_slice(dice.pick(&[&b"\n"[..], b"\n", b"\n", b"\n", b"\r\n", b"\r\r\n", b"\n\n"]));
    line
}

fn ignore_file(dice: &mut Dice, most: usize) -> Vec<u8> {
    (0..1 + dice.below(most)).flat_map(|_| ignore_line(dice)).collect()
}

#[test]
fn generated_ignore_files_are_read_as_git_reads_them() {
    let mut dice = Dice::new(41);
    let single: Vec<Vec<u8>> = (0..500).map(|_| ignore_file(&mut dice, 1)).collect();
    compare_ignore_files("patterns_ignore_single", &single);
    let several: Vec<Vec<u8>> = (0..500).map(|_| ignore_file(&mut dice, 5)).collect();
    compare_ignore_files("patterns_ignore_several", &several);
}

#[test]
fn ignore_files_of_folders_and_outside_the_checkout_take_their_places_as_in_git() {
    let sandbox = Sandbox::new("patterns_ignore_places");
    let repo = sandbox.init("repo");
    let global = sandbox.write(&sandbox.root, "global-ignore", "");
    run(&repo, &["config", "core.excludesFile", &global.to_string_lossy().replace('\\', "/")]);
    let info = repo.join(".git").join("info").join("exclude");
    std::fs::create_dir_all(info.parent().expect("a folder")).expect("create");
    plant(&repo);
    let mut dice = Dice::new(99);
    let mut differences = Vec::new();
    let mut asked = 0;
    for round in 0..150 {
        let places =
            [&global, &info, &repo.join(".gitignore"), &repo.join("a/.gitignore"), &repo.join("a/c/.gitignore")];
        let mut said = format!("round {round}");
        for place in places {
            let bytes = if dice.chance(70) { ignore_file(&mut dice, 3) } else { Vec::new() };
            said += &format!(" | {}", text(&bytes));
            std::fs::write(place, bytes).expect("write");
        }
        // (a round may ignore nothing; one line that always does keeps the check of the harness)
        let mut top = std::fs::read(repo.join(".gitignore")).expect("read");
        top.extend_from_slice(b"\n-\n");
        std::fs::write(repo.join(".gitignore"), top).expect("write");
        asked += compare_ignored(&repo, &[String::new()], &[said], &mut differences);
    }
    none(differences, asked);
}

// ---------------------------------------------------------------------------------------------------------------
// The pattern file of a sparse checkout (not in cone mode)

#[test]
fn the_lines_of_a_sparse_checkout_choose_the_paths_git_chooses() {
    let sandbox = Sandbox::new("patterns_sparse");
    let repo = sandbox.init("repo");
    run(&repo, &["config", "core.sparseCheckout", "true"]);
    run(&repo, &["config", "core.sparseCheckoutCone", "false"]);
    std::fs::create_dir_all(repo.join(".git/info")).expect("create");
    let paths = paths_of(&["a", "b"], 5).into_iter().chain(["C".into(), "C/a".into(), "a/C/a".into()]);
    let paths: Vec<String> = paths.flat_map(|path| [format!("{path}/"), path]).collect();
    let mut dice = Dice::new(5);
    let fixed = [
        "",
        "\n",
        "\n\n",
        "\r\n",
        " ",
        " \n",
        "!",
        "!\n",
        "*\n!",
        "*\n!\n",
        "/",
        "**/",
        "/*\n!/*/",
        "*\n!*/\n",
        "*\n!a",
        "a \n!b\n",
        "\\",
        "*\n!/a/b/",
        " x\n",
        "\t\n",
        "*\n!**\n",
        "\n!\n*\n",
        " ",
        " \r\n",
        "/a/**/\n",
        "*\n!/a/*/\n",
    ];
    let mut cases: Vec<Vec<u8>> = fixed.iter().map(|case| case.as_bytes().to_vec()).collect();
    cases.extend((0..250).map(|_| ignore_file(&mut dice, 4)));
    let asked_bytes: Vec<&[u8]> = paths.iter().map(String::as_bytes).collect();
    let mut differences = Vec::new();
    let mut asked = 0;
    for case in &cases {
        std::fs::write(repo.join(".git/info/sparse-checkout"), case).expect("write");
        for fold in [false, true] {
            run(&repo, &["config", "core.ignorecase", if fold { "true" } else { "false" }]);
            let chosen: BTreeSet<Vec<u8>> =
                ask(&repo, &["sparse-checkout", "check-rules", "-z"], with_nul(&paths)).into_iter().collect();
            for (path, ours) in paths.iter().zip(pattern_probe::sparse(case, fold, &asked_bytes)) {
                let theirs = chosen.contains(path.as_bytes());
                if ours != theirs {
                    differences
                        .push(format!("{} on {path:?}, ignore case {fold}: Git {theirs}, ours {ours}", text(case)));
                }
            }
            asked += paths.len();
        }
    }
    none(differences, asked);
}

// ---------------------------------------------------------------------------------------------------------------
// Patterns made to cost much, and bytes that are no pattern

#[test]
fn no_bytes_make_the_rules_panic() {
    const SPECIAL: &[u8] = b"*?[]\\/!-^:# \"\r\n\ta";
    let mut dice = Dice::new(3);
    let sandbox = Sandbox::new("patterns_bytes");
    let files = AttributeFiles { worktree: sandbox.root.clone(), ..Default::default() };
    for _ in 0..20_000 {
        let mut bytes = |most: usize| -> Vec<u8> {
            (0..dice.below(most))
                .map(|_| if dice.chance(80) { dice.pick(SPECIAL) } else { 1 + dice.below(255) as u8 })
                .collect()
        };
        let (pattern, path) = (bytes(24), bytes(12));
        pattern_probe::sparse(&pattern, true, &[&path[..]]);
    }
    for _ in 0..300 {
        let lines: Vec<u8> =
            (0..400).map(|_| if dice.chance(80) { dice.pick(SPECIAL) } else { 1 + dice.below(255) as u8 }).collect();
        std::fs::write(sandbox.root.join(".gitattributes"), &lines).expect("write");
        for answer in pattern_probe::attributes(&files, &["a", "a/b", "a-a a"]) {
            answer.expect("the file is read");
        }
    }
}
