//! The shared converter against Git, in both directions, on generated files and rules: `git hash-object --stdin-paths`
//! (the content of a working file on its way in) and `git cat-file --batch --filters` (a blob on its way out), for
//! every `core.autocrlf`, `core.eol`, attribute lines (quoted patterns, `!` lines, `text`, `crlf`, `eol`, `ident`) and
//! content (CRLF, lone CR, NUL, no final newline, `$Id$`) below. Inside the crate because the converter is
//! crate-private; it uses the integration tests' harness.

use super::*;
use crate::index_tests::common;
use crate::native_patch::attributes::{Attributes, IndexFallback, NoIndex, Sources};
use std::path::{Path, PathBuf};
use std::process::Stdio;

fn run_git(directory: &Path, args: &[&str], input: Option<&[u8]>) -> Vec<u8> {
    use std::io::Write;
    let mut command = common::command();
    command.current_dir(directory).args(args).env("LC_ALL", "C").env("GIT_OPTIONAL_LOCKS", "0");
    command
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().expect("start git");
    if let Some(input) = input {
        child.stdin.take().expect("stdin").write_all(input).expect("write to git");
    }
    let output = child.wait_with_output().expect("wait for git");
    assert!(
        output.status.success(),
        "git {} failed ({}): {}",
        args.join(" "),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

const CONTENTS: [&[u8]; 26] = [
    b"",
    b"a\n",
    b"a\r\n",
    b"a\r\nb\n",
    b"a\r\nb\rc\r\n",
    b"a\rb",
    b"a\0\r\n",
    b"x\r\n\r\n",
    b"no newline",
    b"two\r\nlines",
    b"$Id$\n",
    b"$Id$",
    b"$Id: old text $\r\n",
    b"$Id: a\nb $\n",
    b"$Id:$ $Id$ $Idx$ $Id\n",
    b"a\nb\n",
    b"a\r\nb\r\n",
    b"\xff\xfe\r\n\x01\x02\n",
    b"x $Id: one $ y $Id: two $\r\n",
    b"\r\n",
    b"$Id:  x  $\n",
    b"$Id: x y$\n",
    b"$Id:x$ y $Id: z $\n",
    b"$Id: $Id$ $\n",
    b"$Id:\tx$\r\n",
    b"a\r\n$Id: 0123456789012345678901234567890123456789 $\n",
];

const NAMES: [&str; 3] = ["f.txt", "a b.txt", "g.dat"];

const ATTRIBUTES: [&str; 28] = [
    "",
    "* text=auto\n",
    "*.txt text\n",
    "*.txt -text\n",
    "*.txt text=auto\n",
    "*.txt text=input\n",
    "*.txt eol=crlf\n",
    "*.txt eol=lf\n",
    "* text=auto eol=crlf\n",
    "* text=auto eol=lf\n",
    "*.txt crlf\n",
    "*.txt -crlf\n",
    "*.txt crlf=input\n",
    "\"a b.txt\" text\n",
    "\"a b.txt\" -text\n",
    "*.txt text\n!*.txt\n",
    "*.txt text\n*.txt !text\n",
    "*.txt ident\n",
    "* text ident\n",
    "* text=auto ident\n",
    "g.dat text eol=crlf\n*.txt -text\n",
    "* -text\n*.txt text=auto\n",
    "* text=other\n",
    "* text=other crlf\n",
    "* text=AUTO\n",
    "* crlf=auto\n",
    "* crlf=other\n",
    "* ident=other\n",
];

struct Case {
    root: PathBuf,
    _sandbox: common::Sandbox,
}

fn case() -> Case {
    let sandbox = common::Sandbox::new("convert_parity");
    let root = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&root).expect("create the repository folder");
    run_git(&root, &["init", "--quiet", "--initial-branch=main"], None);
    for (number, content) in CONTENTS.iter().enumerate() {
        for name in NAMES {
            let folder = root.join(format!("c{number:02}"));
            std::fs::create_dir_all(&folder).expect("a folder");
            std::fs::write(folder.join(name), content).expect("write a file");
        }
    }
    Case { root, _sandbox: sandbox }
}

fn paths() -> Vec<String> {
    let mut all = Vec::new();
    for number in 0..CONTENTS.len() {
        for name in NAMES {
            all.push(format!("c{number:02}/{name}"));
        }
    }
    all
}

#[test]
fn conversion_in_both_directions_matches_git() {
    let case = case();
    let root = &case.root;
    let repo = git2::Repository::open(root).expect("open");
    let paths = paths();
    let listing: String = paths.iter().map(|p| format!("{p}\n")).collect();
    // the blobs as they are (no conversion): what a checkout starts from
    let raw: Vec<String> = String::from_utf8(run_git(
        root,
        &["hash-object", "-w", "--no-filters", "--stdin-paths"],
        Some(listing.as_bytes()),
    ))
    .expect("ids")
    .lines()
    .map(String::from)
    .collect();
    let (mut compared, mut combinations) = (0usize, 0usize);
    // Every combination takes minutes (a Git process per rule set); the ordinary run takes the four that differ most.
    // `CONVERT_FULL=1` takes all nine, as the evidence run does.
    let full = std::env::var_os("CONVERT_FULL").is_some();
    for autocrlf in ["false", "true", "input"] {
        for eol in [None, Some("lf"), Some("crlf")] {
            if !full
                && !matches!(
                    (autocrlf, eol),
                    ("false", None) | ("true", None) | ("input", None) | ("false", Some("crlf"))
                )
            {
                continue;
            }
            let mut local = repo.config().expect("config").open_level(git2::ConfigLevel::Local).expect("local");
            local.set_str("core.autocrlf", autocrlf).expect("set");
            match eol {
                Some(value) => local.set_str("core.eol", value).expect("set"),
                None => {
                    let _ = local.remove("core.eol");
                }
            }
            local.set_str("core.safecrlf", "false").expect("set");
            drop(local);
            for attributes in ATTRIBUTES {
                combinations += 1;
                let label = format!("core.autocrlf={autocrlf} core.eol={eol:?} attributes {attributes:?}");
                if attributes.is_empty() {
                    let _ = std::fs::remove_file(root.join(".gitattributes"));
                } else {
                    std::fs::write(root.join(".gitattributes"), attributes).expect("write attributes");
                }
                let snapshot = repo.config().and_then(|mut c| c.snapshot()).expect("snapshot");
                let converter = Converter::from_config(&snapshot).expect("settings");
                let sources =
                    Sources::new(&snapshot, None, None, None, root.clone(), IndexFallback::Use).expect("sources");
                let matcher = Attributes::new(sources);
                let plans: Vec<Plan> = paths
                    .iter()
                    .map(|path| {
                        let resolved = matcher.resolve(path, &NoIndex).expect("attributes");
                        converter.plan(&resolved).expect("no filter here")
                    })
                    .collect();

                // into the repository
                let expected: Vec<String> =
                    String::from_utf8(run_git(root, &["hash-object", "-w", "--stdin-paths"], Some(listing.as_bytes())))
                        .expect("ids")
                        .lines()
                        .map(String::from)
                        .collect();
                for (at, path) in paths.iter().enumerate() {
                    let bytes = std::fs::read(root.join(path)).expect("read");
                    let converted = converter
                        .to_git(plans[at], path, bytes, &mut || Ok(None))
                        .unwrap_or_else(|stopped| panic!("{label}: {path}: {stopped:?}"));
                    let id = Oid::hash_object(git2::ObjectType::Blob, &converted).expect("hash").to_string();
                    assert_eq!(id, expected[at], "{label}: {path} into the repository, content {:?}", CONTENTS[at / 3]);
                    compared += 1;
                }

                // out to the working folder
                let request: String = paths.iter().zip(&raw).map(|(p, id)| format!("{id} {p}\n")).collect();
                let output = run_git(root, &["cat-file", "--batch", "--filters"], Some(request.as_bytes()));
                // `--batch` states the blob's size, not the filtered content's: the content runs to the next header
                let mut rest: &[u8] = &output;
                for (at, path) in paths.iter().enumerate() {
                    let newline = rest.iter().position(|b| *b == b'\n').expect("a header");
                    let body = &rest[newline + 1..];
                    let end = match raw.get(at + 1) {
                        Some(next) => {
                            let marker = format!("\n{next} blob ");
                            body.windows(marker.len()).position(|w| w == marker.as_bytes()).expect("the next header")
                        }
                        None => body.len() - 1,
                    };
                    let content = &body[..end];
                    rest = &body[(end + 1).min(body.len())..];
                    let id = Oid::from_str(&raw[at]).expect("an id");
                    let ours = converter.to_worktree(plans[at], CONTENTS[at / 3], id);
                    assert_eq!(
                        ours.as_ref(),
                        content,
                        "{label}: {path} out to the working folder, blob {:?}",
                        CONTENTS[at / 3]
                    );
                    compared += 1;
                }
            }
        }
    }
    eprintln!("CONVERT: {compared} conversions of {combinations} rule sets equal to Git's, both directions");
}

#[test]
fn a_filter_or_an_encoding_is_named_and_not_converted() {
    let case = case();
    let repo = git2::Repository::open(&case.root).expect("open");
    std::fs::write(case.root.join(".gitattributes"), "*.txt filter=lfs\n*.dat working-tree-encoding=utf-16\n").unwrap();
    let snapshot = repo.config().and_then(|mut c| c.snapshot()).expect("snapshot");
    let converter = Converter::from_config(&snapshot).expect("settings");
    let matcher =
        Attributes::new(Sources::new(&snapshot, None, None, None, case.root.clone(), IndexFallback::Use).unwrap());
    let plan = |path: &str| converter.plan(&matcher.resolve(path, &NoIndex).unwrap());
    assert_eq!(plan("c00/f.txt"), Err(Unconverted { attribute: "filter", value: "lfs".to_string() }));
    assert_eq!(plan("c00/g.dat"), Err(Unconverted { attribute: "working-tree-encoding", value: "utf-16".to_string() }));
    // UTF-8 is what the repository has: the bytes stay, also those that are none
    std::fs::write(case.root.join("raw"), b"\xff\xfea\0\r\nb\n").unwrap();
    let raw = run_git(&case.root, &["hash-object", "--no-filters", "raw"], None);
    // Git goes on, or stops, for each form of the attribute: in both directions, and in a comparison
    for (form, stops) in [
        ("working-tree-encoding=UTF-8", false),
        ("working-tree-encoding=utf8", false),
        ("working-tree-encoding=Utf-8", false),
        ("working-tree-encoding=UTF_8", true),
        ("working-tree-encoding=US-ASCII", true),
        ("ident=x", false),
        ("ident=", false),
        ("filter", false),
        ("working-tree-encoding", true),
        ("-working-tree-encoding", false),
        ("!working-tree-encoding", false),
        ("working-tree-encoding=", false),
    ] {
        std::fs::write(case.root.join(".gitattributes"), format!("*.txt {form}\n")).unwrap();
        let output = common::command()
            .current_dir(&case.root)
            .args(["hash-object", "-w", "--path", "c00/f.txt", "raw"])
            .output()
            .unwrap();
        assert_eq!(output.status.success() && output.stdout == raw, !stops, "{form}: {output:?}");
        let matcher =
            Attributes::new(Sources::new(&snapshot, None, None, None, case.root.clone(), IndexFallback::Use).unwrap());
        let resolved = matcher.resolve("c00/f.txt", &NoIndex).unwrap();
        assert_eq!(converter.plan(&resolved).is_err(), stops, "{form}");
        assert_eq!(action_for(&matcher, &NoIndex, &snapshot, "c00/f.txt").is_err(), stops, "{form}");
    }
}

/// A setting that is written twice: Git stops at a word it does not know in either line, and else the later line counts.
#[test]
fn a_setting_written_twice_is_read_as_git_reads_it() {
    let case = case();
    let config = case.root.join(".git/config");
    let plain = std::fs::read_to_string(&config).unwrap();
    std::fs::write(case.root.join(".gitattributes"), "* text=auto\n").unwrap();
    std::fs::write(case.root.join("mixed"), b"a\r\nb\n").unwrap();
    let mut stopped = 0;
    for key in ["autocrlf", "safecrlf", "eol"] {
        const LINES: [&str; 9] = ["", "= banana", "= true", "= false", "= input", "= warn", "= crlf", "=", "= 0"];
        for first in LINES {
            for second in LINES {
                let text = format!("{plain}[core]\n\t{key} {first}\n\t{key} {second}\n");
                std::fs::write(&config, &text).unwrap();
                let output = common::command()
                    .current_dir(&case.root)
                    .args(["hash-object", "-w", "--path", "mixed", "mixed"])
                    .env("LC_ALL", "C")
                    .output()
                    .unwrap();
                let repo = git2::Repository::open(&case.root).unwrap();
                let snapshot = repo.config().and_then(|mut c| c.snapshot()).unwrap();
                let ours = Converter::from_config(&snapshot).ok().and_then(|converter| {
                    let sources = Sources::new(&snapshot, None, None, None, case.root.clone(), IndexFallback::Use);
                    let resolved = Attributes::new(sources.unwrap()).resolve("mixed", &NoIndex).unwrap();
                    let plan = converter.plan(&resolved).unwrap();
                    converter.to_git(plan, "mixed", b"a\r\nb\n".to_vec(), &mut || Ok(None)).ok()
                });
                let ours = ours.map(|bytes| Oid::hash_object(git2::ObjectType::Blob, &bytes).unwrap().to_string());
                let theirs =
                    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string());
                stopped += usize::from(theirs.is_none());
                assert_eq!(ours, theirs, "{key} {first}, then {second}: {output:?}");
            }
        }
    }
    assert!(stopped > 80, "{stopped}");
}

/// `core.safecrlf=true` for every rule, setting and content of the table above, over a copy in the index with CRLF and
/// without one: Git's sentence, or none. (Rules that ask for the same are asked once, since each is a run of Git.)
#[test]
fn a_file_that_would_not_come_back_is_refused_for_every_rule_where_git_refuses_it() {
    const WORDS: [&str; 5] = ["", "NAME", "-NAME", "NAME=auto", "NAME=input"];
    const CONTENTS: [&[u8]; 6] = [b"a\nb\n", b"a\r\nb\r\n", b"a\r\nb\n", b"a\rb\r\nc\n", b"a\0\r\nb\n", b"a"];
    let sandbox = common::Sandbox::new("convert_safe");
    let root = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&root).unwrap();
    run_git(&root, &["init", "--quiet"], None);
    let copy: &[u8] = b"old\r\n";
    let copy_id = run_git(&root, &["hash-object", "-w", "--no-filters", "--stdin"], Some(copy));
    let copy_id = String::from_utf8(copy_id).unwrap().trim().to_string();
    let config = root.join(".git/config");
    let plain = std::fs::read_to_string(&config).unwrap();
    let mut asked = Vec::new();
    let (mut lf, mut crlf, mut none) = (0, 0, 0);
    for autocrlf in ["false", "true", "input"] {
        for eol in ["lf", "crlf"] {
            std::fs::write(&config, format!("{plain}[core]\n\tautocrlf={autocrlf}\n\teol={eol}\n\tsafecrlf=true\n"))
                .unwrap();
            let repo = git2::Repository::open(&root).unwrap();
            let snapshot = repo.config().and_then(|mut c| c.snapshot()).unwrap();
            let converter = Converter::from_config(&snapshot).unwrap();
            for text in WORDS {
                for older in WORDS {
                    for end in ["", "eol=lf", "eol=crlf"] {
                        let rule = format!("{} {} {end}", text.replace("NAME", "text"), older.replace("NAME", "crlf"));
                        std::fs::write(root.join(".gitattributes"), format!("f {rule}\n")).unwrap();
                        let sources = Sources::new(&snapshot, None, None, None, root.clone(), IndexFallback::Use);
                        let resolved = Attributes::new(sources.unwrap()).resolve("f", &NoIndex).unwrap();
                        let plan = converter.plan(&resolved).unwrap();
                        if asked.contains(&(autocrlf, eol, plan)) {
                            continue;
                        }
                        asked.push((autocrlf, eol, plan));
                        for content in CONTENTS {
                            for with_copy in [false, true] {
                                let label = format!("{autocrlf}, {eol}, `{rule}`, {content:?}, copy {with_copy}");
                                let _ = std::fs::remove_file(root.join(".git/index"));
                                if with_copy {
                                    let entry = format!("100644,{copy_id},f");
                                    run_git(&root, &["update-index", "--add", "--cacheinfo", &entry], None);
                                }
                                std::fs::write(root.join("f"), content).unwrap();
                                let output = common::command()
                                    .current_dir(&root)
                                    .args(["add", "f"])
                                    .env("LC_ALL", "C")
                                    .output()
                                    .unwrap();
                                let said = String::from_utf8_lossy(&output.stderr).into_owned();
                                let index = &mut || Ok(with_copy.then(|| copy.to_vec()));
                                match converter.to_git(plan, "f", content.to_vec(), index) {
                                    Ok(_) => {
                                        assert!(output.status.success(), "{label}: {said}");
                                        none += 1;
                                    }
                                    Err(Stopped::Safecrlf(ours)) => {
                                        assert!(
                                            !output.status.success() && said.contains(&ours),
                                            "{label}: {ours} | {said}"
                                        );
                                        *(if ours.starts_with("LF") { &mut lf } else { &mut crlf }) += 1;
                                    }
                                    Err(other) => panic!("{label}: {other:?}"),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    println!("{lf} times LF, {crlf} times CRLF, {none} times neither");
    assert!(lf > 20 && crlf > 20 && none > 100, "{lf} {crlf} {none}");
}

/// `core.safecrlf=true` gives the sentence Git gives, or none, for each content and rule.
#[test]
fn safecrlf_stops_where_git_stops() {
    let case = case();
    let root = &case.root;
    let repo = git2::Repository::open(root).expect("open");
    let mut local = repo.config().unwrap().open_level(git2::ConfigLevel::Local).unwrap();
    local.set_str("core.safecrlf", "true").unwrap();
    let full = std::env::var_os("CONVERT_FULL").is_some();
    for autocrlf in ["false", "true", "input"] {
        if !full && autocrlf == "input" {
            continue;
        }
        local.set_str("core.autocrlf", autocrlf).unwrap();
        for attributes in ["", "* text=auto\n", "*.txt text\n", "*.txt eol=crlf\n", "*.txt text eol=lf\n"] {
            std::fs::write(root.join(".gitattributes"), attributes).unwrap();
            let snapshot = repo.config().and_then(|mut c| c.snapshot()).unwrap();
            let converter = Converter::from_config(&snapshot).unwrap();
            let matcher =
                Attributes::new(Sources::new(&snapshot, None, None, None, root.clone(), IndexFallback::Use).unwrap());
            for (number, content) in CONTENTS.iter().enumerate() {
                let path = format!("c{number:02}/f.txt");
                let mut command = common::command();
                command.current_dir(root).args(["hash-object", "-w", "--path", &path, "--stdin"]).env("LC_ALL", "C");
                command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    command.creation_flags(0x0800_0000);
                }
                let mut child = command.spawn().unwrap();
                std::io::Write::write_all(&mut child.stdin.take().unwrap(), content).unwrap();
                let output = child.wait_with_output().unwrap();
                let plan = converter.plan(&matcher.resolve(&path, &NoIndex).unwrap()).unwrap();
                let ours = converter.to_git(plan, &path, content.to_vec(), &mut || Ok(None));
                let label = format!("core.autocrlf={autocrlf} attributes {attributes:?} content {content:?}");
                match ours {
                    Err(Stopped::Safecrlf(sentence)) => {
                        assert!(!output.status.success(), "{label}: Git did not stop");
                        let said = String::from_utf8_lossy(&output.stderr).into_owned();
                        assert!(said.contains(&sentence), "{label}: ours {sentence:?}, Git {said:?}");
                    }
                    Ok(converted) => {
                        assert!(
                            output.status.success(),
                            "{label}: Git stopped: {}",
                            String::from_utf8_lossy(&output.stderr)
                        );
                        let id = Oid::hash_object(git2::ObjectType::Blob, &converted).unwrap().to_string();
                        assert_eq!(id, String::from_utf8_lossy(&output.stdout).trim(), "{label}");
                    }
                    Err(other) => panic!("{label}: {other:?}"),
                }
            }
        }
    }
}

/// A `.gitattributes` that is a folder, a link or too large is named as the reason, not a generic sentence.
#[test]
fn an_unreadable_attribute_file_is_named_as_the_reason() {
    let case = case();
    let repo = git2::Repository::open(&case.root).expect("open");
    let snapshot = repo.config().and_then(|mut c| c.snapshot()).expect("snapshot");
    let reason = |case: &Case| {
        let matcher =
            Attributes::new(Sources::new(&snapshot, None, None, None, case.root.clone(), IndexFallback::Use).unwrap());
        action_for(&matcher, &NoIndex, &snapshot, "c00/f.txt").expect_err("declined").reason().to_string()
    };
    std::fs::create_dir(case.root.join(".gitattributes")).unwrap();
    assert!(reason(&case).contains(".gitattributes") && reason(&case).contains("is not a file"), "{}", reason(&case));
    std::fs::remove_dir(case.root.join(".gitattributes")).unwrap();
    std::fs::write(case.root.join(".gitattributes"), vec![b'#'; 70 * 1024]).unwrap();
    assert!(reason(&case).contains("is larger than 64 KiB"), "{}", reason(&case));
    std::fs::write(case.root.join(".gitattributes"), "*.txt ident\n").unwrap();
    assert!(reason(&case).contains("`ident` attribute applies to c00/f.txt"), "{}", reason(&case));
}

/// Pieces that decide something, put together by a fixed sequence of numbers.
fn generated(count: usize) -> Vec<Vec<u8>> {
    const PIECES: [&[u8]; 34] = [
        b"a",
        b"word ",
        b"\n",
        b"\n",
        b"\r\n",
        b"\r\n",
        b"\r",
        b"\r\r\n",
        b"\0",
        b"\x01",
        b"\x08",
        b"\x0b",
        b"\x0c",
        b"\x1a",
        b"\x1b",
        b"\x7f",
        b"\x80",
        b"\xff",
        b"\t",
        b" ",
        b"$",
        b"$Id$",
        b"$Id",
        b"$Id:",
        b"$Id: ",
        b"$Id: a $",
        b"$Id: a b $",
        b"$Id: a\tb $",
        b"$Id:a b$",
        b"$Id: a\rb$",
        b"$Id: a\n",
        b"Id$",
        b"$$Id$$",
        b"$Id: 0123456789012345678901234567890123456789 $",
    ];
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 20) as usize % below
    };
    let mut all: Vec<Vec<u8>> = (0..count)
        .map(|_| {
            // most of them from a few kinds of pieces only: with all kinds together nearly everything looks binary
            let kinds: Vec<usize> = (0..1 + next(5)).map(|_| next(PIECES.len())).collect();
            (0..next(14)).flat_map(|_| PIECES[kinds[next(kinds.len())]].to_vec()).collect()
        })
        .collect();
    // one control character for so many others: where Git begins to take it for text; and the sign for "end of file"
    for bad in 1..4usize {
        for others in [bad * 128 - 2, bad * 128 - 1, bad * 128, bad * 128 + 1] {
            for (start, tail) in [("\r\n", ""), ("\n", ""), ("\r\n", "\x1a"), ("\n", "\x1a\x1a"), ("\r\n\n", "\x1a\n")]
            {
                all.push(
                    [start.as_bytes(), "\x01".repeat(bad).as_bytes(), "x".repeat(others).as_bytes(), tail.as_bytes()]
                        .concat(),
                );
            }
        }
    }
    // what decides comes late, around the sizes of a machine's words, pages and buffers
    for size in [
        1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 255, 256, 257, 4095, 4096, 4097, 8192, 65535, 65536, 65537,
        300_000,
    ] {
        for tail in ["\r\n", "\r", "\n", "\0", "\rx", "\r\n\0", "$Id: x $", "$Id: x y $\r\n", "$Id$\n"] {
            for start in ["", "\n", "\r\n"] {
                all.push([start.as_bytes(), "x".repeat(size).as_bytes(), tail.as_bytes()].concat());
            }
        }
    }
    // every short sequence of what decides about `$Id$`, all in one file with lines between them that end what is unfinished
    let parts: [&[u8]; 10] = [b"$Id", b"$Id:", b"$Id$", b"$", b" ", b"a", b"\n", b"I", b"$Id: a b $", b"$Id:x$"];
    let mut packed = Vec::new();
    for number in 0..10_000usize {
        for digit in [number / 1000, number / 100 % 10, number / 10 % 10, number % 10] {
            packed.extend_from_slice(parts[digit]);
        }
        packed.extend_from_slice(b"\n#####\n");
    }
    all.push(packed);
    // every byte value beside a line end
    for byte in 0..=255u8 {
        all.push(vec![b'\r', b'\n', byte]);
        all.push(vec![b'\n', byte, b'z']);
    }
    all
}

/// Whether the system ended the program: by a signal, or on Windows with one of its own error numbers (0xC.......).
fn gave_no_answer(status: std::process::ExitStatus) -> bool {
    match status.code() {
        None => cfg!(unix),
        Some(code) => cfg!(windows) && code as u32 >> 28 == 0xC,
    }
}

/// `git checkout-index` for `in/<name>` of all `names`. Where Git ends without an answer, the halves are asked one after the other;
/// returned are the names it gave no answer for even alone.
fn write_out(root: &Path, names: &[String]) -> Vec<String> {
    use std::io::Write;
    let mut child = common::command()
        .current_dir(root)
        .args(["checkout-index", "--force", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let listing: String = names.iter().map(|name| format!("in/{name}\n")).collect();
    // (a Git that has ended does not read the rest: its status says so)
    drop(child.stdin.take().unwrap().write_all(listing.as_bytes()));
    let output = child.wait_with_output().unwrap();
    if output.status.success() {
        return Vec::new();
    }
    assert!(
        gave_no_answer(output.status),
        "git checkout-index: {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    if let [name] = names {
        return vec![name.clone()];
    }
    let (first, second) = names.split_at(names.len() / 2);
    [write_out(root, first), write_out(root, second)].concat()
}

/// Generated contents in both directions, and where `core.safecrlf` speaks: against `git add` (which stores and warns for all
/// files of one run, by the rule by which it stops at one) and `git checkout-index`, with and without a copy in the index.
#[test]
fn generated_contents_are_converted_as_git_converts_them() {
    let contents = generated(1500);
    let sandbox = common::Sandbox::new("convert_generated");
    let root = sandbox.path(&["repo"]);
    std::fs::create_dir_all(root.join("raw")).unwrap();
    run_git(&root, &["init", "--quiet", "--initial-branch=main"], None);
    let names: Vec<String> = (0..contents.len()).map(|n| format!("f{n:05}")).collect();
    for (name, content) in names.iter().zip(&contents) {
        std::fs::write(root.join("raw").join(name), content).unwrap();
    }
    let listing: String = names.iter().map(|name| format!("raw/{name}\n")).collect();
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    let raw = text(run_git(&root, &["hash-object", "-w", "--no-filters", "--stdin-paths"], Some(listing.as_bytes())));
    let raw: Vec<Oid> = raw.lines().map(|id| Oid::from_str(id).unwrap()).collect();
    let repo = git2::Repository::open(&root).unwrap();
    let (mut compared, mut warned, mut changed) = (0usize, 0usize, 0usize);
    let rules = [
        ("false", "* text=auto\n"),
        ("true", "\n"),
        ("input", "* ident\n"),
        ("false", "* text ident\n"),
        ("false", "* text eol=crlf ident\n"),
        ("true", "* text=auto eol=lf\n"),
        ("false", "* text=auto eol=crlf ident\n"),
        ("true", "* ident\n"),
        ("false", "* -text ident\n"),
    ];
    for (autocrlf, attributes) in rules {
        let mut local = repo.config().unwrap().open_level(git2::ConfigLevel::Local).unwrap();
        local.set_str("core.autocrlf", autocrlf).unwrap();
        local.set_str("core.safecrlf", "warn").unwrap();
        std::fs::write(root.join(".gitattributes"), attributes).unwrap();
        let snapshot = repo.config().unwrap().snapshot().unwrap();
        let mut converter = Converter::from_config(&snapshot).unwrap();
        converter.safecrlf = SafeCrlf::Die;
        let sources = Sources::new(&snapshot, None, None, None, root.clone(), IndexFallback::Use).unwrap();
        let plan = converter.plan(&Attributes::new(sources).resolve("in/f", &NoIndex).unwrap()).unwrap();
        // the index's copy: none, or the contents of the next file
        for with_copy in [false, true] {
            let label = format!("core.autocrlf={autocrlf} attributes {attributes:?} copy in the index {with_copy}");
            run_git(&root, &["read-tree", "--empty"], None);
            let _ = std::fs::remove_dir_all(root.join("in"));
            std::fs::create_dir(root.join("in")).unwrap();
            for (name, content) in names.iter().zip(&contents) {
                std::fs::write(root.join("in").join(name), content).unwrap();
            }
            let copy = |at: usize| (at + 1) % contents.len();
            if with_copy {
                let entries: String = names
                    .iter()
                    .enumerate()
                    .map(|(at, name)| format!("100644 {}\tin/{name}\n", raw[copy(at)]))
                    .collect();
                run_git(&root, &["update-index", "--index-info"], Some(entries.as_bytes()));
            }
            let added = common::command().current_dir(&root).args(["add", "in"]).env("LC_ALL", "C").output().unwrap();
            assert!(added.status.success(), "{label}");
            let warnings = String::from_utf8(added.stderr).unwrap();
            let mut said = std::collections::HashMap::new();
            for line in warnings.lines() {
                let (_, rest) = line.split_once("working copy of 'in/").expect("a warning for a file");
                let (name, what) = rest.split_once("', ").unwrap();
                said.insert(name.to_string(), what.split(" the next").next().unwrap().replace(" will ", " would "));
            }
            let stored = text(run_git(&root, &["ls-files", "-s", "in"], None));
            let stored: Vec<Oid> =
                stored.lines().map(|line| Oid::from_str(line.split(' ').nth(1).unwrap()).unwrap()).collect();
            assert_eq!(stored.len(), contents.len());
            for (at, content) in contents.iter().enumerate() {
                let shown = String::from_utf8_lossy(&content[..content.len().min(90)]).into_owned();
                let path = format!("in/{}", names[at]);
                let mut index = || Ok(with_copy.then(|| contents[copy(at)].clone()));
                let sentence = match converter.to_git(plan, &path, content.clone(), &mut index) {
                    Err(Stopped::Safecrlf(sentence)) => Some(sentence),
                    Ok(_) => None,
                    Err(other) => panic!("{label}: {other:?}"),
                };
                let expected = said.get(&names[at]).map(|what| format!("{what} in {path}"));
                assert_eq!(sentence, expected, "{label}: file {at} {shown:?}");
                warned += usize::from(sentence.is_some());
                let ours = converter.without_safecrlf().to_git(plan, &path, content.clone(), &mut index).unwrap();
                changed += usize::from(ours != *content);
                let id = Oid::hash_object(git2::ObjectType::Blob, &ours).unwrap();
                assert_eq!(id, stored[at], "{label}: file {at} into the repository {shown:?}");
                compared += 1;
            }
        }
        // out to the working folder
        run_git(&root, &["read-tree", "--empty"], None);
        let entries: String = names.iter().zip(&raw).map(|(name, id)| format!("100644 {id}\tin/{name}\n")).collect();
        run_git(&root, &["update-index", "--index-info"], Some(entries.as_bytes()));
        let _ = std::fs::remove_dir_all(root.join("in"));
        let unanswered = write_out(&root, &names);
        assert!(unanswered.len() < 100, "Git gave no answer for {} files", unanswered.len());
        for (at, content) in contents.iter().enumerate() {
            if unanswered.contains(&names[at]) {
                converter.to_worktree(plan, content, raw[at]);
                continue;
            }
            let git = std::fs::read(root.join("in").join(&names[at])).unwrap();
            let ours = converter.to_worktree(plan, content, raw[at]);
            changed += usize::from(ours.as_ref() != content.as_slice());
            assert!(
                ours.as_ref() == git.as_slice(),
                "core.autocrlf={autocrlf} attributes {attributes:?}: file {at} out to the working folder {:?}",
                String::from_utf8_lossy(&content[..content.len().min(90)])
            );
            compared += 1;
        }
    }
    eprintln!(
        "CONVERT GENERATED: {compared} conversions equal to Git's, {changed} changed the content, {warned} warnings"
    );
    assert!(changed > 5000 && warned > 2000, "{changed} {warned}");
}

/// Every word that `text`, `crlf` and `eol` can have here, with each other and with every setting, in both directions; on the
/// way in also over a copy in the index that has CRLF. A system with another line end is asked for by hand: it does what
/// Git does with that end in `core.eol`.
#[test]
fn every_combination_of_rules_is_converted_as_git_converts_it() {
    const WORDS: [&str; 6] = ["", "NAME", "-NAME", "NAME=auto", "NAME=input", "NAME=other"];
    const ENDS: [&str; 5] = ["", "eol=lf", "eol=crlf", "eol=other", "-eol"];
    const CONTENTS: [&[u8]; 6] = [b"a\nb\n", b"a\r\nb\r\n", b"a\r\nb\n", b"a\rb\r\nc\n", b"a\0\r\nb\n", b"a"];

    let sandbox = common::Sandbox::new("convert_rules");
    let root = sandbox.path(&["repo"]);
    std::fs::create_dir_all(&root).expect("create the repository folder");
    run_git(&root, &["init", "--quiet", "--initial-branch=main"], None);
    let (mut names, mut lines) = (Vec::new(), String::new());
    for text in WORDS {
        for crlf in WORDS {
            for eol in ENDS {
                let rule = format!("{} {} {eol}", text.replace("NAME", "text"), crlf.replace("NAME", "crlf"));
                let stem = format!("r{:03}", names.len() / CONTENTS.len());
                lines += &format!("{stem}-* {rule}\n");
                for (number, content) in CONTENTS.iter().enumerate() {
                    let name = format!("{stem}-{number}");
                    std::fs::write(root.join(&name), content).expect("write a file");
                    names.push((name, rule.clone(), *content));
                }
            }
        }
    }
    std::fs::write(root.join(".gitattributes"), lines).expect("write attributes");
    let listing: String = names.iter().map(|(name, ..)| format!("{name}\n")).collect();
    let text_of = |bytes: Vec<u8>| String::from_utf8(bytes).expect("ids");
    let raw =
        text_of(run_git(&root, &["hash-object", "-w", "--no-filters", "--stdin-paths"], Some(listing.as_bytes())));
    let requests: String = names.iter().zip(raw.lines()).map(|((name, ..), id)| format!("{id} {name}\n")).collect();
    let copy: &[u8] = b"old\r\n";
    let copy_id = text_of(run_git(&root, &["hash-object", "-w", "--no-filters", "--stdin"], Some(copy)));
    let copies: String = names.iter().map(|(name, ..)| format!("100644 {}\t{name}\n", copy_id.trim())).collect();

    let repo = git2::Repository::open(&root).expect("open");
    let mut differences = Vec::new();
    let mut compared = 0;
    for autocrlf in ["false", "true", "input"] {
        for (eol, native) in [
            (Some("lf"), End::CrLf),
            (Some("crlf"), End::Lf),
            // the system's own end: Git gets it by name
            (None, End::Lf),
            (None, End::CrLf),
            // a word that says nothing, asked of this system's Git as it stands
            (Some("banana"), if cfg!(windows) { End::CrLf } else { End::Lf }),
        ] {
            let setting = eol.unwrap_or(if native == End::CrLf { "crlf" } else { "lf" });
            let mut local = repo.config().expect("config").open_level(git2::ConfigLevel::Local).expect("local");
            local.set_str("core.autocrlf", autocrlf).expect("set");
            local.set_str("core.safecrlf", "false").expect("set");
            match eol {
                Some(value) => local.set_str("core.eol", value).expect("set"),
                None => local.remove("core.eol").unwrap_or_default(),
            }
            drop(local);
            let snapshot = repo.config().and_then(|mut config| config.snapshot()).expect("snapshot");
            let converter = Converter::on_a_system_with(native, &snapshot).expect("settings");
            let sources = Sources::new(&snapshot, None, None, None, root.clone(), IndexFallback::Use).expect("sources");
            let matcher = Attributes::new(sources);
            let plans: Vec<Plan> = names
                .iter()
                .map(|(name, ..)| {
                    converter.plan(&matcher.resolve(name, &NoIndex).expect("attributes")).expect("a plan")
                })
                .collect();
            let label = format!("core.autocrlf={autocrlf} core.eol={eol:?} on a system with {native:?}");
            let core_eol = format!("core.eol={setting}");

            for with_copy in [false, true] {
                let _ = std::fs::remove_file(root.join(".git/index"));
                if with_copy {
                    run_git(&root, &["update-index", "--index-info"], Some(copies.as_bytes()));
                }
                run_git(&root, &["-c", &core_eol, "add", "--", "r*"], None);
                let stored = text_of(run_git(&root, &["ls-files", "--stage", "--", "r*"], None));
                assert_eq!(stored.lines().count(), names.len());
                for ((line, (name, rule, content)), plan) in stored.lines().zip(&names).zip(&plans) {
                    let ours = converter
                        .to_git(*plan, name, content.to_vec(), &mut || Ok(with_copy.then(|| copy.to_vec())))
                        .expect("converted");
                    let id = Oid::hash_object(git2::ObjectType::Blob, &ours).expect("hash").to_string();
                    assert!(line.ends_with(&format!("\t{name}")), "{line}");
                    compared += 1;
                    if line.split(' ').nth(1) != Some(id.as_str()) {
                        differences
                            .push(format!("{label}, copy {with_copy}: `{rule}` {content:?} in: we say {ours:?}"));
                    }
                }
            }

            let output =
                run_git(&root, &["-c", &core_eol, "cat-file", "--batch", "--filters"], Some(requests.as_bytes()));
            let mut rest: &[u8] = &output;
            for (((_, rule, content), plan), id) in names.iter().zip(&plans).zip(raw.lines()) {
                let id = Oid::from_str(id).expect("an id");
                let ours = converter.to_worktree(*plan, content, id);
                let start = rest.iter().position(|byte| *byte == b'\n').expect("a header") + 1;
                // (the header states the size before the conversion, so the wanted text is looked for instead)
                let same = rest[start..].strip_prefix(ours.as_ref()).and_then(|rest| rest.strip_prefix(b"\n"));
                compared += 1;
                let next = rest[start..].windows(7).position(|part| part.ends_with(b" blob ") || part.is_empty());
                match same.filter(|rest| rest.is_empty() || rest[40..].starts_with(b" blob ")) {
                    Some(behind) => rest = behind,
                    None => {
                        differences.push(format!("{label}: `{rule}` {content:?} out: we say {ours:?}"));
                        let Some(next) = next else { break };
                        rest = &rest[start + next + 1 - 40..];
                    }
                }
            }
        }
    }
    assert_eq!(compared, 3 * 5 * 3 * 6 * 6 * 5 * CONTENTS.len());
    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences[..differences.len().min(40)].join("\n")
    );
}
