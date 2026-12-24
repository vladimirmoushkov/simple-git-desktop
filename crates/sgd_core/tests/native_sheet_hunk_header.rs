//! artifacts/nogit/design/behaviour-hunk-header.md: what Git writes after the second `@@` of a hunk (no diff driver),
//! compared with the patch the engine shows. Every line of the sheet is a case here.

mod common;
mod sheet;

use common::{Sandbox, command, run};
use sgd_core::{DiffKind, DiffRequest};
use sheet::shown;

/// Ids that differ from Git today.
const FAILS: &[&str] = &[];

/// Lines that do not start with what could name a function: three or more stand between a case's line and its change.
const FILLER: &[u8] = b" .\n .\n .\n .\n";

/// (id, the lines above the change, before the filler)
fn cases() -> Vec<(&'static str, Vec<u8>)> {
    let long = |count: usize, tail: &str| format!("f{}{tail}\n", "a".repeat(count)).into_bytes();
    let mut cases: Vec<(&'static str, Vec<u8>)> = Vec::new();
    let mut add = |id, text: &[u8]| cases.push((id, text.to_vec()));
    add("p01", b"name\n");
    add("p02", b"Name()\n");
    add("p03", b"_name\n");
    add("p04", b"$name\n");
    add("p05", b"1name\n");
    add("p06", b" name\n");
    add("p07", b"\tname\n");
    add("p08", b"{\n");
    add("p09", b"(name\n");
    add("p10", b"#define X\n");
    add("p11", b"@name\n");
    add("p12", b".name\n");
    add("p13", b"-name\n");
    add("p14", b"/* name */\n");
    add("p15", "\u{e9}t\u{e9}\n".as_bytes());
    add("p16", b"name   \n");
    add("p17", b"name\t \t\n");
    add("p18", b"name\r\n");
    add("p19", b"name\x0c\n");
    add("p20", b"name\x0b\n");
    add("p21", b"a\tb  c\n");
    add("p22", b"a\n");
    add("p23", b"_\n");
    add("p24", b"name\xff\n");
    add("p25", b"a\x01b\n");
    add("p26", b"\x0cname\n");
    add("p27", b"\xef\xbb\xbfname\n");
    add("p28", b"na\xffme\n");
    add("p29", b"name \xe2\x82\n");
    add("p30", b"name\xef\xbf\xbex\n");
    add("p31", b"name\xef\xbf\xbfx\n");
    add("p32", b"name\xf0\x9f\xbf\xbex\n");
    add("p33", b"name\xef\xb7\x90x\n");
    add("q01", b"first\nsecond\n");
    add("q02", b"first\n indented\n\n}\n");
    add("q03", b"first\n2\n");
    add("q04", b" none\n");
    add("q05", b"");
    add("q06", b"}\n");
    add("r01", &long(78, ""));
    add("r02", &long(79, ""));
    add("r03", &long(80, ""));
    add("r04", &long(100, ""));
    add("r05", &long(78, "\u{e9}"));
    add("r06", &long(77, "\u{20ac}"));
    add("r07", &long(70, "          tail"));
    add("r08", &long(79, "   "));
    add("r09", &long(200, ""));
    cases
}

/// The two versions of a case's file.
fn versions(id: &str, above: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let file = |first: &str, second: &str| -> Vec<u8> {
        match id {
            // two changes far apart, one eligible line at the top
            "s01" => [b"top\n", FILLER, FILLER, first.as_bytes(), FILLER, FILLER, second.as_bytes()].concat(),
            // the same with another eligible line between them
            "s02" => [b"top\n", FILLER, first.as_bytes(), FILLER, b"middle\n", FILLER, second.as_bytes()].concat(),
            // the changed line itself could name a function
            "s03" => [b"top\n", FILLER, first.as_bytes()].concat(),
            // eligible lines among the three lines of context
            "s04" => [b"top\n", FILLER, b"near\n .\n .\n", first.as_bytes()].concat(),
            "s05" => [b"top\n", FILLER, b" .\n .\nnear\n", first.as_bytes()].concat(),
            // nothing above the context
            "s06" => [b"near\n .\n .\n", first.as_bytes()].concat(),
            // a change that only adds lines
            "s07" => [b"top\n", FILLER].concat(),
            _ => [above, FILLER, first.as_bytes()].concat(),
        }
    };
    match id {
        "s03" => (file("old name\n", ""), file("new name\n", "")),
        "s07" => (file("", ""), [file("", ""), b"added\n".to_vec()].concat()),
        _ => (file("old\n", "old too\n"), file("new\n", "new too\n")),
    }
}

/// The hunk lines of a patch.
fn hunks<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    lines.filter(|line| line.starts_with("@@")).map(str::to_string).collect()
}

fn check() {
    let sandbox = Sandbox::new("sheet_hunk");
    let repo = sandbox.init("repo");
    let mut cases = cases();
    cases.extend(["s01", "s02", "s03", "s04", "s05", "s06", "s07"].map(|id| (id, Vec::new())));
    for (id, above) in &cases {
        sandbox.write_bytes(&repo, id, &versions(id, above).0);
    }
    let old = sandbox.commit(&repo, "old");
    for (id, above) in &cases {
        sandbox.write_bytes(&repo, id, &versions(id, above).1);
    }
    let new = sandbox.commit(&repo, "new");
    let built_in = common::native(Vec::new());
    let location = built_in.open(&repo).unwrap();
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    for (id, above) in &cases {
        if !sheet::takes(id, FAILS, false) {
            continue;
        }
        let output = command()
            .current_dir(&repo)
            .args(["-c", "core.quotePath=false", "diff", "--no-color", &old, &new, "--", id])
            .output()
            .expect("git diff");
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        let want = hunks(text.split('\n'));
        let request = DiffRequest {
            directory: location.worktree_path.clone().expect("a checkout"),
            path: id.to_string(),
            old_path: None,
            kind: DiffKind::Commit,
            commit: Some(new.clone()),
            parent: Some(old.clone()),
            ignore_whitespace: false,
            full_context: false,
        };
        let got = built_in.patch(&location, &request).map(|patch| hunks(patch.iter().map(|line| line.text.as_str())));
        let said: Vec<String> = want.iter().map(|hunk| shown(hunk.as_bytes())).collect();
        let (before, after) = versions(id, above);
        lines.push(format!("| {id} | {} | {} | {} |", shown(&before), shown(&after), said.join(" then ")));
        match got {
            Ok(got) if got == want => {}
            Ok(got) => {
                let got: Vec<String> = got.iter().map(|hunk| shown(hunk.as_bytes())).collect();
                differences.push(format!("{id}: Git {}\n    built in {}", said.join(" then "), got.join(" then ")));
            }
            Err(error) => differences.push(format!("{id}: Git {}\n    built in: {error:#}", said.join(" then "))),
        }
    }
    assert_eq!(run(&repo, &["status", "--porcelain"]), "");
    sheet::record("hunk-header", &lines);
    sheet::verdict(differences);
}

#[test]
fn a_hunk_header_names_what_git_names() {
    check();
}

/// Files put together by chance with several changes each: a hunk shows the nearest name above it, wherever the hunk
/// before it ended, and nothing where no line names a place.
#[test]
fn generated_files_with_several_hunks_show_what_git_shows() {
    const LINES: [&str; 12] = [
        " .\n",
        " .\n",
        " .\n",
        "\n",
        "}\n",
        "\tcall()\n",
        "2\n",
        "# x\n",
        "fn one()\n",
        "_two\n",
        "$three  \n",
        "Four\r\n",
    ];
    let mut state = 0x2545_f491_u32;
    let mut below = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % limit
    };
    let mut files: Vec<(String, String, String)> = Vec::new();
    for number in 0..150 {
        // (in one file of four no line names a place, in another one few do)
        let kinds = [8, 12, 12, 12][number % 4];
        let few = number % 4 == 1;
        let (mut old, mut new) = (String::new(), String::new());
        for line in 0..20 + below(100) {
            let text = LINES[if few && below(10) > 0 { below(8) } else { below(kinds) }];
            match below(12) {
                0 => {
                    old.push_str(text);
                    new.push_str(&format!(" changed {line}\n"));
                }
                1 if below(3) == 0 => new.push_str(&format!("added {line}\n{text}")),
                2 if below(3) == 0 => old.push_str(text),
                _ => [&mut old, &mut new].into_iter().for_each(|file| file.push_str(text)),
            }
            if below(8) == 0 {
                [&mut old, &mut new].into_iter().for_each(|file| file.push_str(&" .\n".repeat(8)));
            }
        }
        old.push_str("the end");
        new.push_str("the new end");
        files.push((format!("f{number}"), old, new));
    }
    let sandbox = Sandbox::new("sheet_hunk_generated");
    let repo = sandbox.init("repo");
    for (name, old, _) in &files {
        sandbox.write_bytes(&repo, name, old.as_bytes());
    }
    let old = sandbox.commit(&repo, "old");
    for (name, _, new) in &files {
        sandbox.write_bytes(&repo, name, new.as_bytes());
    }
    let new = sandbox.commit(&repo, "new");
    let built_in = common::native(Vec::new());
    let location = built_in.open(&repo).unwrap();
    let (mut several, mut without, mut differences) = (0, 0, Vec::new());
    for (name, ..) in &files {
        let output =
            command().current_dir(&repo).args(["diff", "--no-color", &old, &new, "--", name]).output().unwrap();
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        let want = hunks(text.split('\n'));
        let request = DiffRequest {
            directory: location.worktree_path.clone().expect("a checkout"),
            path: name.clone(),
            old_path: None,
            kind: DiffKind::Commit,
            commit: Some(new.clone()),
            parent: Some(old.clone()),
            ignore_whitespace: false,
            full_context: false,
        };
        let patch = built_in.patch(&location, &request).unwrap();
        let got = hunks(patch.iter().map(|line| line.text.as_str()));
        several += usize::from(want.len() > 2);
        without += want.iter().filter(|hunk| hunk.ends_with("@@")).count();
        if got != want {
            differences.push(format!("{name}: Git {want:?}\n    built in {got:?}"));
        }
    }
    assert!(several > 75 && without > 50, "{several} files with several hunks, {without} hunks without a name");
    sheet::verdict(differences);
}
