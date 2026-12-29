//! Times "Find in files" of the built-in engine against `git grep`, one sample of each in turn, over two sample
//! repositories that it makes itself: one with many small files and one with one large file, packed. Each is searched
//! in its files on the disk and in its commit. Prints one line per question with the number of matching lines and the
//! median and the 95th percentile (nearest rank) of both, in milliseconds.
//!
//! `grep_timing [--files N] [--megabytes N] [--samples N] [--dir NEW_FOLDER] [--keep]`
//!
//! The defaults are 100,000 files and 200 MB, 7 samples; the folder (a new one in the temporary folder) is removed at
//! the end unless `--keep`. The Git program is the one `SIMPLE_GIT_DESKTOP_TEST_GIT` names, else `git` on `PATH`; it
//! and the engine run without the system's and the user's settings. Git is timed as `git grep -n --column
//! --color=never`, so it says where the first match of a line is, while the engine tells every match.

use sgd_core::{Cancel, Git, GrepContent, GrepLimits, GrepPlace, GrepRequest, PatternKind, RepositoryLocation};
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

const WORDS: [&str; 24] = [
    "alpha", "beta", "gamma", "delta", "value", "result", "index", "total", "count", "buffer", "string", "number",
    "impl", "struct", "match", "error", "while", "return", "file", "name", "path", "list", "data", "key",
];
const RARE: &str = "needle_rare_word";
/// The questions: fixed or extended, ignoring case, whole words, the pattern.
const QUESTIONS: [(bool, bool, bool, &str); 9] = [
    (false, false, false, "value"),
    (false, true, false, "value"),
    (false, false, true, "value"),
    (false, false, false, RARE),
    (false, false, false, "nowhere_to_be_found"),
    (false, true, false, "nowhere_to_be_found"),
    // (every match as long as the others, then matches of any length)
    (true, false, false, "val(ue|id)"),
    (true, false, false, "val[a-z]*e"),
    (true, false, false, "needle_[a-z]+_word"),
];

/// The same numbers on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    fn line(&mut self, out: &mut String) {
        out.clear();
        out.push_str("    ");
        for at in 0..3 + self.below(10) {
            if at > 0 {
                out.push(' ');
            }
            out.push_str(WORDS[self.below(WORDS.len() as u64) as usize]);
        }
        out.push_str(";\n");
    }
}

struct Settings {
    program: PathBuf,
    /// An empty file in place of the user's settings.
    empty: PathBuf,
}

impl Settings {
    fn git(&self, folder: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command.arg("-C").arg(folder).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", &self.empty);
        command
    }

    fn run(&self, folder: &Path, arguments: &[&str]) -> String {
        let output = self.git(folder).args(arguments).output().expect("start Git");
        assert!(output.status.success(), "git {arguments:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A commit of what is in `folder`, packed; its id.
    fn commit(&self, folder: &Path) -> String {
        self.run(folder, &["add", "-A"]);
        let identity = ["-c", "user.name=Timing", "-c", "user.email=timing@example.invalid"];
        self.run(folder, &[&identity[..], &["commit", "-q", "-m", "scene"]].concat());
        self.run(folder, &["repack", "-adq"]);
        self.run(folder, &["rev-parse", "HEAD"])
    }
}

/// `count` files of some thirty lines in a hundred folders; every 400th holds the rare word once.
fn many_files(folder: &Path, count: usize) {
    let mut random = Random(0x5eed);
    let mut line = String::new();
    for number in 0..count {
        let inner = folder.join(format!("d{:03}", number % 100));
        if number < 100 {
            std::fs::create_dir(&inner).expect("make a folder");
        }
        let mut file = BufWriter::new(File::create(inner.join(format!("f{number:06}.rs"))).expect("make a file"));
        for at in 0..20 + random.below(20) {
            random.line(&mut line);
            if number % 400 == 0 && at == 7 {
                line = format!("    {RARE};\n");
            }
            file.write_all(line.as_bytes()).expect("write");
        }
    }
}

/// One file of `megabytes`, with the rare word every 80,000 lines.
fn one_file(folder: &Path, megabytes: usize) {
    let mut random = Random(0xf00d);
    let mut line = String::new();
    let mut file = BufWriter::new(File::create(folder.join("big.txt")).expect("make the file"));
    let (mut written, mut number) = (0, 0usize);
    while written < megabytes << 20 {
        random.line(&mut line);
        number += 1;
        if number % 80_000 == 0 {
            line = format!("    {RARE};\n");
        }
        file.write_all(line.as_bytes()).expect("write");
        written += line.len();
    }
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let rank = ((fraction * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

/// The matching lines the engine tells, with no limit on their number.
fn ours(git: &Git, location: &RepositoryLocation, request: &GrepRequest) -> usize {
    let mut lines = 0;
    git.grep(location, request, &Cancel::new(), &mut |file| {
        lines += match file.content {
            GrepContent::Lines(found) => found.len(),
            GrepContent::Binary => 1,
        };
    })
    .expect("search");
    lines
}

/// Git's search; the number of lines it prints where `count`, else its answer goes nowhere.
fn theirs(settings: &Settings, folder: &Path, request: &GrepRequest, count: bool) -> usize {
    let mut command = settings.git(folder);
    command.args(["grep", "-n", "--column", "--color=never"]);
    command.arg(if request.kind == PatternKind::Extended { "-E" } else { "-F" });
    if request.ignore_case {
        command.arg("-i");
    }
    if request.whole_words {
        command.arg("-w");
    }
    command.args(["-e", &request.pattern]);
    if let GrepPlace::Commit(id) = &request.place {
        command.arg(id);
    }
    if count {
        let output = command.output().expect("start Git");
        assert!(matches!(output.status.code(), Some(0 | 1)), "git grep failed");
        return output.stdout.iter().filter(|&&byte| byte == b'\n').count();
    }
    let status = command.stdout(Stdio::null()).status().expect("start Git");
    assert!(matches!(status.code(), Some(0 | 1)), "git grep failed");
    0
}

fn search(settings: &Settings, scene: &str, folder: &Path, head: &str, samples: usize) {
    let environment = vec![
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ("GIT_CONFIG_GLOBAL".to_string(), settings.empty.display().to_string()),
    ];
    let git = Git::native(environment);
    let location = git.open(folder).expect("open");
    let places = [("disk", GrepPlace::Checkout { new_files: false }), ("commit", GrepPlace::Commit(head.to_string()))];
    for (name, place) in places {
        for (extended, ignore_case, whole_words, pattern) in QUESTIONS {
            let request = GrepRequest {
                pattern: pattern.to_string(),
                kind: if extended { PatternKind::Extended } else { PatternKind::Plain },
                ignore_case,
                whole_words,
                place: place.clone(),
                paths: Vec::new(),
                limits: GrepLimits { lines: usize::MAX, lines_per_file: usize::MAX, line_bytes: usize::MAX },
            };
            // (both once before the clock runs: the files are in the system's cache, and the answers agree)
            let found = ours(&git, &location, &request);
            assert_eq!(found, theirs(settings, folder, &request, true), "{scene} {name} {pattern}: lines");
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for _ in 0..samples {
                let started = Instant::now();
                ours(&git, &location, &request);
                a.push(started.elapsed().as_secs_f64() * 1000.0);
                let started = Instant::now();
                theirs(settings, folder, &request, false);
                b.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            a.sort_by(f64::total_cmp);
            b.sort_by(f64::total_cmp);
            let flags = format!(
                "{}{}{}",
                if extended { "E" } else { "F" },
                if ignore_case { "i" } else { "" },
                if whole_words { "w" } else { "" }
            );
            println!(
                "{scene:4} {name:6} {flags:3} {pattern:20} lines {found:8}  ours {:8.1} p95 {:8.1}  git {:8.1} p95 {:8.1}  \
                 ratio {:.2}",
                percentile(&a, 0.5),
                percentile(&a, 0.95),
                percentile(&b, 0.5),
                percentile(&b, 0.95),
                percentile(&a, 0.5) / percentile(&b, 0.5),
            );
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let number = |name: &str, or: usize| value(name).and_then(|v| v.parse().ok()).unwrap_or(or).max(1);
    let (files, megabytes, samples) = (number("--files", 100_000), number("--megabytes", 200), number("--samples", 7));
    let folder = value("--dir")
        .map_or_else(|| std::env::temp_dir().join(format!("grep_timing-{}", std::process::id())), PathBuf::from);
    // (only a folder made here is removed at the end)
    std::fs::create_dir(&folder).expect("make a new folder for the sample repositories");
    let program = std::env::var_os("SIMPLE_GIT_DESKTOP_TEST_GIT").map_or_else(|| PathBuf::from("git"), PathBuf::from);
    let settings = Settings { program, empty: folder.join("gitconfig") };
    File::create(&settings.empty).expect("make the empty settings");
    println!("{}", settings.run(&folder, &["--version"]));

    for scene in ["many", "one"] {
        let repository = folder.join(scene);
        std::fs::create_dir(&repository).expect("make the repository's folder");
        settings.run(&repository, &["init", "-q"]);
        settings.run(&repository, &["config", "core.autocrlf", "false"]);
        match scene {
            "many" => many_files(&repository, files),
            _ => one_file(&repository, megabytes),
        }
        let head = settings.commit(&repository);
        search(&settings, scene, &repository, &head, samples);
    }
    if args.iter().any(|a| a == "--keep") {
        println!("kept: {}", folder.display());
    } else {
        std::fs::remove_dir_all(&folder).expect("remove the sample repositories");
    }
}
