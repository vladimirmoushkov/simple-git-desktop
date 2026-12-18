//! The shared converter against Git, in both directions, on generated files and rules: `git hash-object --stdin-paths`
//! (the content of a working file on its way in) and `git cat-file --batch --filters` (a blob on its way out), for
//! every `core.autocrlf`, `core.eol`, attribute lines (quoted patterns, `!` lines, `text`, `crlf`, `eol`, `ident`) and
//! content (CRLF, lone CR, NUL, no final newline, `$Id$`) below. Inside the crate because the converter is
//! crate-private; it uses the integration tests' harness.

use super::*;
use crate::index_tests::common;
use crate::native_patch::attributes::{Attributes, IndexFallback, NoIndex, Sources};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn run_git(directory: &Path, args: &[&str], input: Option<&[u8]>) -> Vec<u8> {
    use std::io::Write;
    let mut command = Command::new(common::git_executable());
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
        "git {} failed ({:?}): {}",
        args.join(" "),
        output.status.code(),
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

const ATTRIBUTES: [&str; 22] = [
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
                let mut command = Command::new(common::git_executable());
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
