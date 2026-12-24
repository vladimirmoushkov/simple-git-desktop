//! A random comparison of the first checkout of a clone with Git's own, byte for byte. For every seed a small repository
//! is made with files of every shape that decides a conversion (empty, LF, CRLF, mixed endings, a lone CR, a NUL at several
//! offsets, an ident keyword, UTF-8 and UTF-16 with a byte order mark) and `.gitattributes` files at two levels with a random
//! choice of `text`, `text=auto`, `eol`, `-text`, `binary`, `!text`, `ident` and `working-tree-encoding` rules; the files are
//! stored as they are (the attributes come in a later commit). Then, for every one of several core.autocrlf and core.eol
//! settings, the installed Git clones it and the engine clones it, and
//!
//! - every working file holds the same bytes (a file with a `filter` or a `working-tree-encoding` is the one thing the engine
//!   does not do: it must hold the stored bytes and be named in the notice);
//! - `ls-files --stage` is the same, the index entries hold the size and the modification time of their files exactly, and
//!   `status --porcelain` and `diff-files` show no file as modified that cleans to its own blob (a false modification).
//!
//! SGD_RANDOM_SEEDS (default 6) is the number of seeds. A violation is printed with its seed and setting.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const NO_SYSTEM: [(&str, &str); 2] = [("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_LFS_SKIP_SMUDGE", "1")];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, count: usize) -> usize {
        (self.next() % count as u64) as usize
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

fn native() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-cloneraw-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn lines(rng: &mut Rng, ending: &str) -> Vec<u8> {
    let count = 1 + rng.below(5);
    let mut out = String::new();
    for number in 0..count {
        out.push_str(&format!("line {number} {}", "w".repeat(rng.below(30))));
        if number + 1 < count || rng.chance(70) {
            out.push_str(ending);
        }
    }
    out.into_bytes()
}

fn content(rng: &mut Rng, name: &str) -> Vec<u8> {
    if name.ends_with(".enc") {
        // UTF-16 with a byte order mark, as a working-tree-encoding file is stored in the working tree encoding's own bytes
        let mut out = vec![0xFF, 0xFE];
        for unit in "enc line\r\nsecond\r\n".encode_utf16() {
            out.extend(unit.to_le_bytes());
        }
        return out;
    }
    let mut bytes = match rng.below(12) {
        0 => Vec::new(),
        1 => lines(rng, "\n"),
        2 => lines(rng, "\r\n"),
        3 => {
            // mixed endings
            let mut out = lines(rng, "\n");
            out.extend(lines(rng, "\r\n"));
            out
        }
        4 => {
            // a lone CR in the middle, and sometimes at the end
            let mut out = lines(rng, "\n");
            out.extend(b"old mac\rline\r");
            if rng.chance(50) {
                out.extend(b"x");
            }
            out
        }
        5 => {
            // a NUL near the start
            let mut out = lines(rng, "\n");
            let at = rng.below(out.len().max(1));
            out.insert(at, 0);
            out
        }
        6 => {
            // a NUL late: beyond the 8000 bytes Git looks at first
            let mut out = Vec::new();
            while out.len() < 9000 {
                let ending = if rng.chance(50) { "\n" } else { "\r\n" };
                out.extend(lines(rng, ending));
            }
            let at = 8100 + rng.below(800);
            out[at] = 0;
            out
        }
        7 => {
            // a NUL as the last byte
            let mut out = lines(rng, "\r\n");
            out.push(0);
            out
        }
        8 => {
            let mut out = vec![0xEF, 0xBB, 0xBF];
            out.extend(lines(rng, "\r\n"));
            out
        }
        9 => b"$Id$\r\nkeyword $Id: stale $ here\n".to_vec(),
        10 => b"\r\n".to_vec(),
        _ => b"\n".to_vec(),
    };
    if rng.chance(8) {
        bytes.extend(b"$Id$");
    }
    bytes
}

const RULES: [&str; 22] = [
    "*.txt text",
    "*.txt text eol=crlf",
    "*.txt text eol=lf",
    "*.dat text=auto",
    "*.dat text=auto eol=crlf",
    "* text=auto",
    "* text=auto eol=lf",
    "*.bin -text",
    "*.bin binary",
    "*.crlf eol=crlf",
    "*.lf eol=lf",
    "*.md text=auto eol=lf",
    "*.auto text=auto",
    "*.sh text eol=lf",
    "*.txt -text",
    "*.dat !text",
    "*.enc working-tree-encoding=UTF-16",
    "*.md ident",
    "*.dat ident",
    "f1*.txt text eol=crlf",
    "*.txt crlf",
    "*.lf -text eol=crlf",
];

const EXTENSIONS: [&str; 9] = ["txt", "dat", "bin", "crlf", "lf", "auto", "enc", "md", "sh"];
const FOLDERS: [&str; 3] = ["", "sub/", "sub/deep/"];

struct Case {
    remote: PathBuf,
    paths: Vec<String>,
}

fn make(sandbox: &Sandbox, seed: u64) -> Case {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let remote = sandbox.path(&[&format!("remote{seed}.git")]);
    run(&sandbox.root, &["init", "--quiet", "--bare", "--initial-branch=main", &text(&remote)]);
    let work = sandbox.init(&format!("seed{seed}"));
    run(&work, &["config", "core.autocrlf", "false"]);
    let mut paths = Vec::new();
    for number in 0..(18 + rng.below(10)) {
        let extension = EXTENSIONS[rng.below(EXTENSIONS.len())];
        let folder = FOLDERS[rng.below(FOLDERS.len())];
        let path = format!("{folder}f{number}.{extension}");
        let bytes = content(&mut rng, &path);
        sandbox.write_bytes(&work, &path, &bytes);
        paths.push(path);
    }
    // a link to the first file where links can be made (not on this Windows machine: the code is for the other systems)
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&paths[0], work.join("link0")).unwrap();
        paths.push("link0".to_string());
    }
    sandbox.commit(&work, "files");
    // executable bits on every third file, in the commit (`update-index` after the add, so that a file system that keeps
    // modes does not undo them): the clone must write what Git writes, and `ls-files --stage` is compared
    for path in paths.iter().step_by(3).filter(|path| *path != "link0") {
        run(&work, &["update-index", "--chmod=+x", "--", path]);
    }
    run(&work, &["commit", "--quiet", "--amend", "--no-edit"]);
    for (file, count) in [(".gitattributes", 2 + rng.below(4)), ("sub/.gitattributes", rng.below(3))] {
        if count == 0 {
            continue;
        }
        let mut body = String::new();
        for _ in 0..count {
            body.push_str(RULES[rng.below(RULES.len())]);
            body.push('\n');
        }
        sandbox.write(&work, file, &body);
        run(&work, &["add", file]);
    }
    run(&work, &["commit", "--quiet", "--allow-empty", "-m", "attributes"]);
    run(&work, &["remote", "add", "origin", &text(&remote)]);
    run(&work, &["push", "--quiet", "origin", "main"]);
    Case { remote, paths }
}

const SETTINGS: [(&str, &str); 8] = [
    ("none", ""),
    ("autocrlf=true", "[core]\n\tautocrlf = true\n"),
    ("autocrlf=input", "[core]\n\tautocrlf = input\n"),
    ("autocrlf=false", "[core]\n\tautocrlf = false\n"),
    ("eol=crlf", "[core]\n\teol = crlf\n"),
    ("eol=lf", "[core]\n\teol = lf\n"),
    ("autocrlf=true eol=lf", "[core]\n\tautocrlf = true\n\teol = lf\n"),
    ("autocrlf=input eol=crlf", "[core]\n\tautocrlf = input\n\teol = crlf\n"),
];

fn set_global(original: &str, extra: &str) {
    let home = PathBuf::from(std::env::var_os("HOME").expect("the test home"));
    std::fs::write(home.join(".gitconfig"), format!("{original}{extra}")).unwrap();
}

/// The paths that have a `filter` or a `working-tree-encoding` in `clone` (what the engine leaves as stored).
fn stored_only(clone: &Path, paths: &[String]) -> Vec<String> {
    let mut args = vec!["check-attr", "filter", "working-tree-encoding", "--"];
    args.extend(paths.iter().map(String::as_str));
    run(clone, &args)
        .lines()
        .filter(|line| !line.ends_with(": unspecified"))
        .filter_map(|line| line.split(": ").next().map(str::to_string))
        .collect()
}

fn try_git(directory: &Path, args: &[&str]) -> Option<String> {
    let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    let output = common::command()
        .arg("-C")
        .arg(directory)
        .current_dir(directory)
        .args(args)
        .env("LC_ALL", "C")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_CEILING_DIRECTORIES", temp.parent().unwrap_or(&temp))
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn stat_of(path: &Path) -> (u64, i64, u32) {
    let meta = std::fs::metadata(path).unwrap();
    let since = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap();
    (meta.len(), since.as_secs() as i64, since.subsec_nanos())
}

/// Whether Git's own clone shows `path` as changed once its entry no longer vouches for it (the content then decides).
fn git_shows_a_change(oracle: &Path, path: &str) -> bool {
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
    std::fs::File::options().write(true).open(oracle.join(path)).unwrap().set_modified(old).unwrap();
    !run(oracle, &["status", "--porcelain", "--", path]).trim().is_empty()
}

fn compare(label: &str, case: &Case, oracle: &Path, ours: &Path, notes: &str, violations: &mut Vec<String>) {
    let tracked: Vec<String> = run(oracle, &["ls-files"]).lines().map(str::to_string).collect();
    if tracked != run(ours, &["ls-files"]).lines().map(str::to_string).collect::<Vec<_>>() {
        violations.push(format!("{label}: the tracked files differ"));
    }
    let stored = stored_only(oracle, &case.paths);
    if !stored.is_empty() && !notes.contains("working-tree-encoding") && !notes.contains("filter") {
        violations.push(format!("{label}: {stored:?} are left as stored, and the notice says nothing: {notes:?}"));
    }
    for path in &tracked {
        let (theirs, mine) = (std::fs::read(oracle.join(path)), std::fs::read(ours.join(path)));
        if stored.contains(path) {
            // as stored: the blob's own bytes
            let blob = run(ours, &["hash-object", "--no-filters", path]);
            let id = run(ours, &["ls-files", "--stage", "--", path]);
            if !id.contains(blob.trim()) {
                violations.push(format!("{label}: {path} is not the stored bytes"));
            }
        } else if theirs.as_ref().ok() != mine.as_ref().ok() {
            violations.push(format!(
                "{label}: {path} differs: git {:?}, engine {:?}",
                theirs.as_ref().map(|b| String::from_utf8_lossy(b).into_owned()),
                mine.as_ref().map(|b| String::from_utf8_lossy(b).into_owned())
            ));
        }
    }
    if run(oracle, &["ls-files", "--stage"]) != run(ours, &["ls-files", "--stage"]) {
        violations.push(format!("{label}: ls-files --stage differs"));
    }
    // the index entries hold the size and time of the file as it is
    let repo = git2::Repository::open(ours).unwrap();
    let index = repo.index().unwrap();
    for entry in index.iter() {
        let path = String::from_utf8_lossy(&entry.path).into_owned();
        if entry.mode & 0o170000 != 0o100000 {
            continue;
        }
        let (size, seconds, nanos) = stat_of(&ours.join(&path));
        // Git writes size 0 for an entry as new as the index whose file does not clean to its blob, so that the file is
        // read again (`ce_smudge_racily_clean_entry`); so does the engine
        let smudged = entry.file_size == 0 && size != 0 && git_shows_a_change(oracle, &path);
        let size = if smudged { 0 } else { size };
        if u64::from(entry.file_size) != size
            || i64::from(entry.mtime.seconds()) != seconds
            || entry.mtime.nanoseconds() != nanos
        {
            violations.push(format!(
                "{label}: the index entry of {path} says size {} mtime {}.{}, the file has {size} {seconds}.{nanos}",
                entry.file_size,
                entry.mtime.seconds(),
                entry.mtime.nanoseconds()
            ));
        }
        // and its change time, as Git records it (`st_ctime`, not the time of birth, which some file systems do not have)
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::metadata(ours.join(&path)).unwrap();
            let recorded = (i64::from(entry.ctime.seconds()), i64::from(entry.ctime.nanoseconds()));
            if recorded != (meta.ctime(), meta.ctime_nsec()) {
                violations.push(format!(
                    "{label}: the index entry of {path} says ctime {recorded:?}, the file has {}.{}",
                    meta.ctime(),
                    meta.ctime_nsec()
                ));
            }
        }
    }
    // A file may show as modified only where Git would see a change too: when cleaning the working file again does not give the
    // blob of the index (a conversion that does not round-trip: mixed endings under autocrlf, a stored UTF-16 file with an
    // encoding) - which Git's own clone shows as soon as its entry is read again, and Git's entry is racy or not by the clock.
    // A file whose cleaned bytes are the blob is a false modification, unless Git shows the same file of its own clone
    // (`hash-object` does not look at the index, where a blob with CR LF stops the conversion of `text=auto`).
    for command in [&["status", "--porcelain"][..], &["diff-files", "--name-only"][..]] {
        for line in run(ours, command).lines() {
            let path = if command[0] == "status" { line.get(3..).unwrap_or("") } else { line };
            let staged = run(ours, &["ls-files", "--stage", "--", path]);
            let id = staged.split_whitespace().nth(1).unwrap_or("");
            if try_git(ours, &["hash-object", "--path", path, "--", path]).is_some_and(|cleaned| cleaned.trim() == id)
                && !git_shows_a_change(oracle, path)
            {
                violations.push(format!(
                    "{label}: `git {}` says {line:?}, and the file cleans to its blob",
                    command.join(" ")
                ));
            }
        }
    }
}

#[test]
fn the_first_checkout_holds_git_s_bytes_for_random_attributes_and_settings() {
    let seeds: u64 = std::env::var("SGD_RANDOM_SEEDS").ok().and_then(|text| text.parse().ok()).unwrap_or(6);
    let sandbox = Sandbox::new("clone_random");
    let home = PathBuf::from(std::env::var_os("HOME").expect("the test home"));
    let original = std::fs::read_to_string(home.join(".gitconfig")).unwrap();
    let git = native();
    let mut violations = Vec::new();
    let mut clones = 0;
    for seed in 1..=seeds {
        let case = make(&sandbox, seed);
        for (name, extra) in SETTINGS {
            set_global(&original, extra);
            let label = format!("seed {seed}, {name}");
            let oracle = sandbox.path(&[&format!("oracle{seed}-{clones}")]);
            run_with(
                &NO_SYSTEM,
                &sandbox.root,
                &["clone", "--quiet", "--no-hardlinks", &text(&case.remote), &text(&oracle)],
            );
            let ours = sandbox.path(&[&format!("ours{seed}-{clones}")]);
            let outcome = git.clone_repository_noticing(&text(&case.remote), &ours, None, &Cancel::new(), None);
            clones += 1;
            match outcome {
                Ok((_, notes)) => compare(&label, &case, &oracle, &ours, &notes.join("\n"), &mut violations),
                Err(error) => violations.push(format!("{label}: the clone failed: {error:#}")),
            }
        }
    }
    set_global(&original, "");
    println!("RANDOM {clones} clone pairs, {} violations", violations.len());
    assert!(violations.is_empty(), "{} violations:\n{}", violations.len(), violations.join("\n"));
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}
