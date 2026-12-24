//! Unit tests of the attribute matcher that need no Git. The comparison with `git check-attr` is in
//! `native_patch_recheck_tests.rs`.

use super::*;

fn resolve_text(text: &str, path: &str, ignore_case: bool) -> Resolved {
    let rules = Arc::new(parse_file(text.as_bytes(), true, ignore_case, Path::new("test")).expect("parse"));
    let frames = [Frame { base: String::new(), rules }, Frame { base: String::new(), rules: builtin_rules() }];
    evaluate(&frames, path)
}

#[test]
fn quoted_patterns_are_unquoted_and_bad_lines_are_dropped() {
    assert_eq!(resolve_text("\"my file.txt\" -diff\n", "my file.txt", false).get("diff"), Setting::Unset);
    assert_eq!(resolve_text("\"a\\tb\" diff\n", "a\tb", false).get("diff"), Setting::Set);
    assert_eq!(resolve_text("\"\\101b\" diff\n", "Ab", false).get("diff"), Setting::Set);
    // A leading `!` makes a negative pattern: the whole line is ignored.
    assert_eq!(resolve_text("!a.txt diff\n", "a.txt", false).get("diff"), Setting::Unspecified);
    // An invalid attribute name drops the whole line, the valid words before it too.
    assert_eq!(resolve_text("*.txt diff # note\n", "a.txt", false).get("diff"), Setting::Unspecified);
    assert_eq!(resolve_text("*.txt diff -\n", "a.txt", false).get("diff"), Setting::Unspecified);
    assert_eq!(resolve_text("*.txt builtin_x\n", "a.txt", false).get("builtin_x"), Setting::Unspecified);
    // An unterminated quote is an unquoted word (a pattern that matches nothing here).
    assert_eq!(resolve_text("\"a.txt diff\n", "a.txt", false).get("diff"), Setting::Unspecified);
}

#[test]
fn unspecified_on_purpose_is_not_the_same_as_not_mentioned() {
    let frames = |upper: &str, lower: &str| {
        let parse = |text: &str| Arc::new(parse_file(text.as_bytes(), true, false, Path::new("test")).expect("parse"));
        [
            Frame { base: String::new(), rules: parse(upper) },
            Frame { base: String::new(), rules: parse(lower) },
            Frame { base: String::new(), rules: builtin_rules() },
        ]
    };
    // A higher file that says `!diff` stops the lower file's `diff`.
    let resolved = evaluate(&frames("*.png !diff\n", "*.png diff\n"), "a.png");
    assert_eq!(resolved.get("diff"), Setting::Unspecified);
    assert!(resolved.mentions("diff"));
    // A higher file that says nothing does not.
    let resolved = evaluate(&frames("*.jpg !diff\n", "*.png diff\n"), "a.png");
    assert_eq!(resolved.get("diff"), Setting::Set);
}

#[test]
fn macros_expand_where_they_are_set_and_never_override_a_settled_name() {
    assert_eq!(resolve_text("*.bin binary\n", "a.bin", false).get("diff"), Setting::Unset);
    assert_eq!(resolve_text("*.bin binary diff\n", "a.bin", false).get("diff"), Setting::Set);
    // The words of a line settle from the last to the first: `binary` goes first here and sets `diff` to unset.
    assert_eq!(resolve_text("*.bin diff binary\n", "a.bin", false).get("diff"), Setting::Unset);
    assert_eq!(resolve_text("*.bin -binary\n", "a.bin", false).get("diff"), Setting::Unspecified);
    assert_eq!(resolve_text("*.bin binary=x\n", "a.bin", false).get("diff"), Setting::Unspecified);
    assert_eq!(
        resolve_text("[attr]generated -diff\n*.min.js generated\n", "a.min.js", false).get("diff"),
        Setting::Unset
    );
    // A later line settles the name first (the last line wins), so the macro of an earlier line cannot override it.
    assert_eq!(resolve_text("*.bin binary\n*.bin diff\n", "a.bin", false).get("diff"), Setting::Set);
    // Macros are not accepted in nested files.
    let nested = parse_file(b"[attr]mine -diff\n", false, false, Path::new("nested")).expect("parse");
    assert!(nested.is_empty());
}

#[test]
fn patterns_match_as_gitattributes_say() {
    let matches = |pattern: &str, path: &str, fold: bool| {
        resolve_text(&format!("{pattern} mark\n"), path, fold).get("mark") == Setting::Set
    };
    assert!(matches("*.rs", "a/b/c.rs", false));
    assert!(matches("/top.txt", "top.txt", false));
    assert!(!matches("/top.txt", "a/top.txt", false));
    assert!(matches("docs/*.md", "docs/a.md", false));
    assert!(!matches("docs/*.md", "docs/sub/a.md", false));
    assert!(matches("docs/**", "docs/sub/a.md", false));
    assert!(matches("**/a.md", "x/y/a.md", false));
    assert!(matches("**/a.md", "a.md", false));
    assert!(!matches("tests/", "tests", false));
    assert!(!matches("tests/", "tests/a.txt", false));
    assert!(matches("*.PNG", "pic.png", true));
    assert!(!matches("*.PNG", "pic.png", false));
    assert!(matches("[a-c]?.txt", "bz.txt", false));
    assert!(!matches("[!a-c]?.txt", "bz.txt", false));
    assert!(matches("[[:digit:]]*", "7up", false));
    assert!(matches("a\\*b", "a*b", false));
    assert!(!matches("a\\*b", "axb", false));
}

#[test]
fn an_overlong_line_and_a_byte_order_mark() {
    let long = format!("{} diff\n", "a".repeat(2100));
    assert!(parse_file(long.as_bytes(), true, false, Path::new("t")).expect("parse").is_empty());
    let with_mark = b"\xEF\xBB\xBF*.txt diff\n";
    assert!(!parse_file(with_mark, true, false, Path::new("t")).expect("parse").is_empty());
    assert!(parse_file(b"*.txt diff\0\n", true, false, Path::new("t")).is_err());
}

#[test]
fn file_settings_keeps_what_the_status_read_needs() {
    let directory = std::env::temp_dir().join(format!("sgd-attr-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("folder");
    let file = directory.join("attributes");
    std::fs::write(&file, "*.png binary\n* text=auto\n\"q q.txt\" filter=lfs\n*.dat !diff\n").expect("write");
    let png = file_settings(&file, "x/y.png", false).expect("read");
    assert!(png.contains(&("diff".into(), Setting::Unset)));
    assert!(png.contains(&("text".into(), Setting::Value("auto".into()))), "the later line settled text first");
    assert_eq!(
        file_settings(&file, "a.txt", false).expect("read"),
        vec![("text".into(), Setting::Value("auto".into()))]
    );
    assert_eq!(file_settings(&file, "q q.txt", false).expect("read").len(), 2);
    assert!(file_settings(&file, "x.dat", false).expect("read").contains(&("diff".into(), Setting::Unspecified)));
    assert!(file_settings(&directory.join("missing"), "a", false).expect("read").is_empty());
    let _ = std::fs::remove_dir_all(&directory);
}

struct OneBlob(Option<&'static str>, bool);

impl IndexBlobs for OneBlob {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline> {
        Ok(match (path, self.0, self.1) {
            (".gitattributes", _, true) => IndexBlob::Removed,
            (".gitattributes", Some(text), _) => IndexBlob::Regular(text.as_bytes().to_vec()),
            _ => IndexBlob::Absent,
        })
    }
}

/// A working file and an index copy that disagree: `git add` and `git diff` read the file, `git checkout` the index.
#[test]
fn the_read_order_picks_the_working_file_or_the_index_first() {
    let folder = std::env::temp_dir().join(format!("simplegit-attrs-order-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(".gitattributes"), "*.txt mark=file\n").unwrap();
    let make = |order: ReadOrder| {
        Attributes::new(Sources {
            system: None,
            global: None,
            info: None,
            worktree: folder.clone(),
            ignore_case: false,
            fallback: IndexFallback::Use,
            order,
        })
    };
    let mark = |order: ReadOrder, index: &OneBlob| make(order).resolve("a.txt", index).map(|r| r.get("mark"));
    let both = OneBlob(Some("*.txt mark=index\n"), false);
    assert_eq!(mark(ReadOrder::FileThenIndex, &both).unwrap(), Setting::Value("file".into()));
    assert_eq!(mark(ReadOrder::IndexThenFile, &both).unwrap(), Setting::Value("index".into()));
    // No index copy: the file in either order.
    let none = OneBlob(None, false);
    assert_eq!(mark(ReadOrder::IndexThenFile, &none).unwrap(), Setting::Value("file".into()));
    // The index says the file is gone after the move: nothing is read in the checkout order, the file in the other.
    let removed = OneBlob(None, true);
    assert_eq!(mark(ReadOrder::IndexThenFile, &removed).unwrap(), Setting::Unspecified);
    assert_eq!(mark(ReadOrder::FileThenIndex, &removed).unwrap(), Setting::Value("file".into()));
    std::fs::remove_dir_all(&folder).unwrap();
}
