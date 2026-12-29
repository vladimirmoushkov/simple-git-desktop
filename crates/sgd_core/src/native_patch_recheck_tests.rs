//! The fixes of the G2 recheck, each against real Git. Included from the parity tests, whose `Repo` and `judge` it uses.
//!
//! 1. One matcher for every attributes file (`native_attributes`), compared with `git check-attr -a` on generated files.
//! 2. Commit and staged diffs in a linked worktree read the attributes of that worktree.
//! 3. A link and a submodule get no diff attributes.
//! 4. A multi-pack index whose double counting would change the abbreviation's length refuses an export.
//! 5. Needless refusals: `* text=auto` in the user's file, `diff.submodule=log`, a moved submodule.

use super::attributes::{Attributes, IndexFallback, NoIndex, Setting, Sources, global_file};
use super::*;
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------------------------------------------
// 1. The matcher against `git check-attr -a`

/// xorshift64*: the same numbers for the same seed on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, count: usize) -> usize {
        (self.next() % count as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const PATTERNS: &[&str] = &[
    "*",
    "*.txt",
    "*.TXT",
    "a",
    "A",
    "b.txt",
    "foo*",
    "*bar",
    "f?o*",
    "[a-c]*",
    "[!a-c]*",
    "[^a-c]*",
    "[[:alpha:]]*",
    "[[:upper:]]*",
    "[[:digit:]]?",
    "[a-",
    "[]a]*",
    "[[:bogus:]]*",
    "x/**",
    "**/x",
    "**/y/z.txt",
    "a/**/b",
    "a/**/**/b",
    "/a",
    "/sub/*.c",
    "sub/*.c",
    "sub/",
    "sub",
    "*/",
    "dir/",
    "d?r/*",
    "\\*",
    "a\\*b",
    "\\#a",
    "\\!a",
    "\\ a",
    "a\\ b",
    "\"my file.txt\"",
    "\"a\\tb\"",
    "\"\\\"q\\\".txt\"",
    "\"\\101b\"",
    "\"sub dir/*.txt\"",
    "\"unterminated",
    "\"bad\\q\"",
    "\"/sub/a.c\"",
    "\"*.c\"",
    "#comment",
    "!neg",
    "*.c",
    "**",
    "**/",
    "a**b",
    "***",
    "sub/**/*.c",
    "sub/*",
    "*/y",
    "?",
    "??",
    "*.[ch]",
    "/*",
    "/a/b",
    "a/b",
    "*.t*t",
    "?.txt",
    "7*",
    "z*",
    "Z*",
    "[Z]*",
    "[z]*",
    "[A-Z]*",
    "[a-z]*",
    "sub/deep/*",
    "deep/*.c",
    "/deep/*.c",
    "*deep*",
    "x/*",
    "q/**/f.c",
    "*.c ",
];

const STATES: &[&str] = &[
    "diff",
    "-diff",
    "!diff",
    "diff=cpp",
    "diff=custom",
    "text",
    "-text",
    "!text",
    "text=auto",
    "eol=lf",
    "eol=crlf",
    "crlf",
    "-crlf",
    "filter=lfs",
    "-filter",
    "ident",
    "working-tree-encoding=UTF-16",
    "binary",
    "-binary",
    "merge",
    "merge=union",
    "custom",
    "-custom",
    "custom=1",
    "mymacro",
    "other",
    "rec",
    "rec2",
    "-",
    "!",
    "=x",
    "builtin_x",
    "a=b=c",
    "x#y",
    "foo=",
    "@bad",
    "#note",
    "-diff=x",
    "!diff=x",
    "diff=a=b",
    "text=",
    "nested.name-1_x",
];

const MACROS: &[&str] = &[
    "[attr]mymacro -diff text=auto custom",
    "[attr]other binary",
    "[attr]rec rec2",
    "[attr]rec2 rec -text",
    "[attr]binary diff",
    "[attr]custom2 mymacro eol=lf",
    "[attr]",
    "[attr] spaced -diff",
    "\"[attr]quoted\" -diff",
    "[attr]bad@name diff",
];

const PATHS: &[&str] = &[
    "a",
    "A",
    "b.txt",
    "B.TXT",
    "foo.txt",
    "foobar",
    "fxo",
    "fxo.c",
    "x",
    "y/x",
    "y/z.txt",
    "x/y/z.txt",
    "a/b",
    "a/x/b",
    "a/x/y/b",
    "sub/a.c",
    "sub/deep/a.c",
    "sub/deep/b.h",
    "sub/x/y/z.txt",
    "sub/dir/q.txt",
    "my file.txt",
    "a\tb",
    "\"q\".txt",
    "Ab",
    "7up",
    "7a",
    "dir/f",
    "dir",
    "d1r/x",
    "d_r/file",
    "*",
    "a*b",
    "#a",
    "!a",
    "a b",
    "sub dir/a.txt",
    "sub dir/a.c",
    "1a",
    "Zed",
    "zed",
    "sub",
    "sub/f",
    "sub/deep",
    "sub/deep/deep/f.c",
    "q/sub/f.c",
    "a.c",
    "a.h",
    "a.cc",
    "x/a.c",
    "long/path/with/many/parts/file.txt",
    "sub/deep/x/y/f.c",
    "a/b/c.txt",
    "deep/a.c",
    "b.TXT",
    "bar",
    "xbar",
    "ab",
    "abc",
    "a1",
    "A1",
    "[z]",
    "z",
    "Z",
    "q/x/f.c",
    "q/f.c",
];

/// One generated attributes file: its lines and how often it says something.
fn generated_file(rng: &mut Rng, macros: bool) -> String {
    let mut text = String::new();
    if rng.chance(5) {
        text.push('\u{feff}');
    }
    let lines = 4 + rng.below(24);
    for _ in 0..lines {
        match rng.below(20) {
            0 => text.push_str("# a comment\n"),
            1 => text.push('\n'),
            2 if macros => {
                text.push_str(rng.pick(MACROS));
                text.push_str(" -diff\n");
            }
            3 if macros => {
                text.push_str(rng.pick(MACROS));
                text.push('\n');
            }
            _ => {
                text.push_str(rng.pick(PATTERNS));
                for _ in 0..1 + rng.below(3) {
                    text.push_str(if rng.chance(10) { "\t" } else { " " });
                    text.push_str(rng.pick(STATES));
                }
                if rng.chance(5) {
                    text.push('\r');
                }
                text.push('\n');
            }
        }
    }
    text
}

fn command_environment(command: &mut Command, xdg: &Path) {
    command.env("GIT_ATTR_NOSYSTEM", "1").env("XDG_CONFIG_HOME", xdg).env("LC_ALL", "C");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
}

fn setting_text(setting: &Setting) -> String {
    match setting {
        Setting::Set => "set".into(),
        Setting::Unset => "unset".into(),
        Setting::Value(value) => value.clone(),
        Setting::Unspecified => "unspecified".into(),
    }
}

/// `git check-attr -a -z --stdin`: path -> name -> value, for the names that are set, unset or have a value.
fn git_check_attr(repo: &Repo, xdg: &Path, paths: &[&str]) -> BTreeMap<String, BTreeMap<String, String>> {
    use std::io::Write;
    let mut command = common::command();
    command.current_dir(&repo.root).args(["check-attr", "-a", "-z", "--stdin"]);
    command_environment(&mut command, xdg);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().expect("start git check-attr");
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    child.stdin.take().expect("stdin").write_all(&input).expect("write the paths");
    let output = child.wait_with_output().expect("wait for git check-attr");
    assert!(output.status.success(), "git check-attr failed: {}", String::from_utf8_lossy(&output.stderr));
    let mut fields = output.stdout.split(|byte| *byte == 0);
    let mut answers: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for path in paths {
        answers.entry((*path).to_string()).or_default();
    }
    while let (Some(path), Some(name), Some(value)) = (fields.next(), fields.next(), fields.next()) {
        answers
            .entry(String::from_utf8_lossy(path).into_owned())
            .or_default()
            .insert(String::from_utf8_lossy(name).into_owned(), String::from_utf8_lossy(value).into_owned());
    }
    answers
}

/// The generated files of one round, and the Git configuration that makes them the stack of files.
struct Round {
    files: Vec<(String, String)>,
    lines: usize,
}

fn write_round(repo: &Repo, rng: &mut Rng, global: &Path, xdg_file: &Path, use_xdg: bool) -> Round {
    let mut files = Vec::new();
    let mut lines = 0;
    let mut add = |name: String, path: PathBuf, text: String, files: &mut Vec<(String, String)>| {
        lines += text.lines().count();
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).expect("create the folder");
        }
        std::fs::write(&path, text.as_bytes()).expect("write the attributes file");
        files.push((name, text));
    };
    for (name, relative, macros) in [
        (".gitattributes", ".gitattributes", true),
        ("sub/.gitattributes", "sub/.gitattributes", false),
        ("sub/deep/.gitattributes", "sub/deep/.gitattributes", false),
        ("info/attributes", ".git/info/attributes", true),
    ] {
        if rng.chance(80) {
            let text = generated_file(rng, macros);
            add(name.to_string(), repo.root.join(relative), text, &mut files);
        } else {
            let _ = std::fs::remove_file(repo.root.join(relative));
        }
    }
    let user = generated_file(rng, true);
    if use_xdg {
        add("xdg".into(), xdg_file.to_path_buf(), user, &mut files);
        let _ = std::fs::remove_file(global);
    } else {
        add("core.attributesFile".into(), global.to_path_buf(), user, &mut files);
        // A file that Git must not read when core.attributesFile is set.
        let decoy = generated_file(rng, true);
        add("xdg (ignored)".into(), xdg_file.to_path_buf(), decoy, &mut files);
    }
    Round { files, lines }
}

#[test]
fn the_attribute_matcher_equals_git_check_attr() {
    let seed: u64 = std::env::var("SGD_ATTRIBUTE_SEED").ok().and_then(|text| text.parse().ok()).unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1
    });
    println!("ATTRIBUTE SEED {seed} (SGD_ATTRIBUTE_SEED={seed} repeats this run)");
    let repo = Repo::new("attribute-matcher");
    let global = repo.root.parent().expect("a parent").join("user-attributes");
    let xdg_home = repo.root.parent().expect("a parent").join("xdg");
    let xdg_file = xdg_home.join("git").join("attributes");
    let mut rng = Rng(seed);
    let (mut pairs, mut checked, mut with_attributes, mut differences) = (0usize, 0usize, 0usize, Vec::new());
    for round in 0..60 {
        let ignore_case = round % 2 == 1;
        let use_xdg = round % 3 == 2;
        repo.config("core.ignorecase", if ignore_case { "true" } else { "false" });
        let global_text = global.to_string_lossy().replace('\\', "/");
        if use_xdg {
            run_git(&repo.root, &["config", "--unset-all", "core.attributesFile"], None).clear();
        } else {
            repo.config("core.attributesFile", &global_text);
        }
        let written = write_round(&repo, &mut rng, &global, &xdg_file, use_xdg);
        let paths: Vec<&str> = PATHS.to_vec();
        let expected = git_check_attr(&repo, &xdg_home, &paths);
        let opened = git2::Repository::open(&repo.root).expect("open");
        let config = opened.config().expect("config").snapshot().expect("snapshot");
        let attributes = Attributes::new(
            Sources::new(
                &config,
                None,
                Some(xdg_file.clone()),
                Some(repo.root.join(".git").join("info").join("attributes")),
                repo.root.clone(),
                IndexFallback::Use,
            )
            .expect("the sources"),
        );
        pairs += written.lines * paths.len();
        for path in &paths {
            let resolved = match attributes.resolve(path, &NoIndex) {
                Ok(resolved) => resolved,
                Err(decline) => {
                    differences.push(format!("round {round} {path:?}: declined: {decline}"));
                    continue;
                }
            };
            let ours: BTreeMap<String, String> =
                resolved.all().into_iter().map(|(name, setting)| (name, setting_text(&setting))).collect();
            checked += 1;
            with_attributes += usize::from(!ours.is_empty());
            if Some(&ours) != expected.get(*path) {
                differences.push(format!(
                    "round {round} (ignorecase {ignore_case}, xdg {use_xdg}) {path:?}\n  ours:  {ours:?}\n  git:   {:?}",
                    expected.get(*path)
                ));
                if differences.len() == 1 {
                    for (name, text) in &written.files {
                        differences.push(format!("--- {name}\n{text}"));
                    }
                }
            }
        }
        if differences.len() > 6 {
            break;
        }
    }
    println!("ATTRIBUTE PAIRS {pairs} pattern/path pairs, {checked} paths compared, {with_attributes} with attributes");
    assert!(
        with_attributes * 3 > checked,
        "the generated files say something about most paths: {with_attributes} of {checked}"
    );
    assert!(differences.is_empty(), "seed {seed}:\n{}", differences.join("\n"));
    assert!(pairs >= 1000, "{pairs} pairs");
}

#[test]
fn the_user_file_is_core_attributes_file_or_else_the_xdg_file() {
    let temporary = std::env::temp_dir().join(format!("sgd-global-{}", std::process::id()));
    std::fs::create_dir_all(&temporary).expect("folder");
    let config_path = temporary.join("config");
    let xdg = Some(PathBuf::from("/xdg/git/attributes"));
    let read = |text: &str| {
        std::fs::write(&config_path, text).expect("write");
        let config = git2::Config::open(&config_path).expect("open");
        global_file(&config, xdg.clone())
    };
    assert_eq!(read("[user]\n\tname = x\n").expect("no setting"), xdg);
    let absolute = if cfg!(windows) { "C:/attributes" } else { "/attributes" };
    assert_eq!(
        read(&format!("[core]\n\tattributesFile = {absolute}\n")).expect("a path"),
        Some(PathBuf::from(absolute)),
        "the XDG file is not read when the setting exists"
    );
    assert_eq!(read("[core]\n\tattributesFile =\n").expect("empty"), None);
    assert!(read("[core]\n\tattributesFile = relative/attributes\n").is_err());
    assert!(read("[core]\n\tattributesFile = ~someone/attributes\n").is_err());
    assert!(read("[core]\n\tattributesFile\n").is_err());
    let _ = std::fs::remove_dir_all(&temporary);
}

// ---------------------------------------------------------------------------------------------------------------
// The files end to end, against `git diff`

/// A tracked file taken through the unstaged, staged and commit routes, each compared with Git.
fn every_route(repo: &Repo, label: &str, path: &str, before: &[u8], after: &[u8], expect: Expect) {
    repo.write(path, before);
    repo.commit_all();
    repo.write(path, after);
    unstaged(repo, &format!("{label}, unstaged"), &repo.request(DiffKind::Worktree, path), expect);
    repo.run(&["add", path]);
    staged(repo, &format!("{label}, staged"), &repo.request(DiffKind::Index, path), expect);
    repo.run(&["commit", "--quiet", "-m", "change"]);
    let mut request = repo.request(DiffKind::Commit, path);
    request.commit = Some(repo.run(&["rev-parse", "HEAD"]).trim().to_string());
    committed(repo, &format!("{label}, committed"), &request, expect);
}

const OLD: &[u8] = b"one\ntwo\nthree\n";
const NEW: &[u8] = b"one\nTWO\nthree\n";

/// libgit2 does not parse quoted patterns, and applies lines Git ignores.
#[test]
fn quoted_patterns_and_lines_git_ignores_follow_git() {
    let repo = Repo::new("attributes-quoted");
    repo.keep_line_endings();
    repo.write(
        ".gitattributes",
        b"\"my file.txt\" -diff\n!negative.txt -diff\n*.dat diff # a note\n\"tab\\there.txt\" -diff\n\"oct\\101.txt\" -diff\n",
    );
    repo.commit_all();
    // Git reads the quoted names: these are binary to it.
    every_route(&repo, "quoted name", "my file.txt", OLD, NEW, Expect::Match);
    every_route(&repo, "quoted escape", "oct\u{41}.txt", OLD, NEW, Expect::Match);
    // Git ignores these lines: the files are text (a NUL makes `x.dat` binary by content, as `diff` set would not).
    every_route(&repo, "negative pattern line", "negative.txt", OLD, NEW, Expect::Match);
    every_route(&repo, "a note after the attributes", "x.dat", b"a\0b\n", b"a\0c\n", Expect::Match);
}

/// The attributes of the request's worktree apply to a commit diff, not those of the main checkout.
#[test]
fn a_linked_worktree_reads_its_own_attributes() {
    let main = Repo::new("attributes-linked");
    main.keep_line_endings();
    main.write("a.png", OLD);
    main.commit_all();
    main.write("a.png", NEW);
    main.run(&["commit", "--quiet", "-am", "change"]);
    let main_root = main.root.clone();
    let linked_root = main.root.parent().expect("a parent").join("linked");
    run_git(&main_root, &["worktree", "add", "--quiet", &linked_root.to_string_lossy(), "-b", "linked"], None);
    let linked = Repo { root: linked_root, git: crate::config_context::unit_test_git(), _sandbox: main._sandbox };
    let commit = linked.run(&["rev-parse", "HEAD"]).trim().to_string();
    let request = |kind: DiffKind| {
        let mut request = linked.request(kind, "a.png");
        if kind == DiffKind::Commit {
            request.commit = Some(commit.clone());
        }
        request
    };
    // The rule is in the main checkout only: Git, run in the linked worktree, does not see it.
    std::fs::write(main_root.join(".gitattributes"), "*.png -diff\n").expect("write");
    committed(&linked, "a rule in the main checkout only", &request(DiffKind::Commit), Expect::Match);
    // The rule is in the linked worktree only.
    std::fs::remove_file(main_root.join(".gitattributes")).expect("remove");
    std::fs::write(linked.root.join(".gitattributes"), "*.png -diff\n").expect("write");
    committed(&linked, "a rule in the linked worktree only", &request(DiffKind::Commit), Expect::Match);
    // info/attributes belongs to the common folder: both see it.
    std::fs::remove_file(linked.root.join(".gitattributes")).expect("remove");
    std::fs::create_dir_all(main_root.join(".git").join("info")).expect("folder");
    std::fs::write(main_root.join(".git").join("info").join("attributes"), "*.png -diff\n").expect("write");
    committed(&linked, "info/attributes of the common folder", &request(DiffKind::Commit), Expect::Match);
    std::fs::remove_file(main_root.join(".git").join("info").join("attributes")).expect("remove");
    // A file that exists only in the index: Git reads it for `git diff` and `diff --cached`, and for a comparison of
    // two trees it depends on the command (and the version): the in-process route declines that one.
    std::fs::write(linked.root.join(".gitattributes"), "*.png -diff\n").expect("write");
    linked.run(&["add", ".gitattributes"]);
    std::fs::remove_file(linked.root.join(".gitattributes")).expect("remove");
    linked.write("a.png", b"one\nTWO\nthree\nfour\n");
    unstaged(&linked, "a rule only in the index, unstaged", &request(DiffKind::Worktree), Expect::Match);
    linked.run(&["add", "a.png"]);
    staged(&linked, "a rule only in the index, staged", &request(DiffKind::Index), Expect::Match);
    committed(&linked, "a rule only in the index, committed", &request(DiffKind::Commit), Expect::NotHandled(true));
}

/// `core.attributesFile` is read by the one matcher: `!diff` in the repository stops the user's `diff`, and
/// `* text=auto` there does not refuse a preview.
#[test]
fn the_users_attributes_file_takes_its_place_in_the_order() {
    let repo = Repo::new("attributes-user");
    repo.keep_line_endings();
    let user = repo.root.parent().expect("a parent").join("user-attributes");
    std::fs::write(&user, "*.png -diff\n").expect("write");
    repo.config("core.attributesFile", &user.to_string_lossy().replace('\\', "/"));
    repo.write(".gitattributes", b"*.png !diff\n");
    repo.commit_all();
    every_route(&repo, "the repository says !diff over the user's -diff", "a.png", OLD, NEW, Expect::Match);
    // The user's file alone applies where the repository says nothing.
    every_route(&repo, "the user's -diff", "b.png.keep", OLD, NEW, Expect::Same);
    std::fs::write(&user, "*.keep -diff\n").expect("write");
    every_route(&repo, "the user's -diff on another name", "c.keep", OLD, NEW, Expect::Match);
    // `* text=auto` in the user's file: CRLF content is converted by Git, and the preview does it too.
    std::fs::write(&user, "* text=auto\n").expect("write");
    repo.write("crlf.txt", b"one\ntwo\n");
    repo.commit_all();
    repo.write("crlf.txt", b"one\r\nTWO\r\n");
    unstaged(&repo, "text=auto in the user's file", &repo.request(DiffKind::Worktree, "crlf.txt"), Expect::Match);
    repo.write("fresh.txt", b"x\r\ny\r\n");
    untracked(&repo, "text=auto in the user's file", &repo.request(DiffKind::Untracked, "fresh.txt"), Expect::Match);
    // A repository that sets -text over the user's text=auto.
    repo.write(".gitattributes", b"*.bin -text\n");
    repo.write("crlf.bin", b"one\ntwo\n");
    repo.commit_all();
    repo.write("crlf.bin", b"one\r\nTWO\r\n");
    unstaged(&repo, "-text over text=auto", &repo.request(DiffKind::Worktree, "crlf.bin"), Expect::Match);
}

/// Git gives diff attributes to regular files only.
#[test]
fn links_and_submodules_get_no_diff_attributes() {
    let repo = Repo::new("attributes-links");
    repo.keep_line_endings();
    repo.write(".gitattributes", b"link -diff\nvendor/lib -diff\nsm -diff\n");
    repo.write("target.txt", b"x\n");
    repo.commit_all();
    repo.stage_symlink("link", "target-one");
    repo.run(&["update-index", "--add", "--cacheinfo", "160000,1111111111111111111111111111111111111111,vendor/lib"]);
    repo.run(&["commit", "--quiet", "-m", "link and submodule"]);
    repo.stage_symlink("link", "target-two");
    repo.run(&["update-index", "--cacheinfo", "160000,2222222222222222222222222222222222222222,vendor/lib"]);
    staged(&repo, "a link with -diff", &repo.request(DiffKind::Index, "link"), Expect::Match);
    staged(&repo, "a submodule with -diff", &repo.request(DiffKind::Index, "vendor/lib"), Expect::Match);
    repo.run(&["commit", "--quiet", "-m", "moved both"]);
    let mut request = repo.request(DiffKind::Commit, "vendor/lib");
    request.commit = Some(repo.run(&["rev-parse", "HEAD"]).trim().to_string());
    committed(&repo, "a submodule with -diff, committed", &request, Expect::Match);
    let mut request = repo.request(DiffKind::Commit, "link");
    request.commit = Some(repo.run(&["rev-parse", "HEAD"]).trim().to_string());
    committed(&repo, "a link with -diff, committed", &request, Expect::Match);
}

/// `--submodule=short` of every request overrides `diff.submodule`.
#[test]
fn diff_submodule_log_does_not_refuse() {
    let repo = Repo::new("attributes-submodule-log");
    repo.write("a.txt", b"a\n");
    repo.commit_all();
    repo.run(&["update-index", "--add", "--cacheinfo", "160000,1111111111111111111111111111111111111111,vendor/lib"]);
    repo.run(&["commit", "--quiet", "-m", "with a submodule"]);
    repo.config("diff.submodule", "log");
    repo.run(&["update-index", "--cacheinfo", "160000,2222222222222222222222222222222222222222,vendor/lib"]);
    staged(&repo, "diff.submodule=log", &repo.request(DiffKind::Index, "vendor/lib"), Expect::Match);
}

/// A submodule that moved without changing is a 100 % rename; one that moved and changed is a deletion and an addition.
#[test]
fn a_moved_submodule_is_a_rename() {
    let repo = Repo::new("attributes-submodule-moved");
    repo.write("a.txt", b"a\n");
    repo.commit_all();
    repo.run(&["update-index", "--add", "--cacheinfo", "160000,1111111111111111111111111111111111111111,old/lib"]);
    repo.run(&["commit", "--quiet", "-m", "with a submodule"]);
    repo.run(&["update-index", "--force-remove", "old/lib"]);
    repo.run(&["update-index", "--add", "--cacheinfo", "160000,1111111111111111111111111111111111111111,new/lib"]);
    let mut pair = repo.request(DiffKind::Index, "new/lib");
    pair.old_path = Some("old/lib".into());
    staged(&repo, "moved", &pair, Expect::Match);
    repo.run(&["commit", "--quiet", "-m", "moved"]);
    repo.run(&["update-index", "--force-remove", "new/lib"]);
    repo.run(&["update-index", "--add", "--cacheinfo", "160000,3333333333333333333333333333333333333333,other/lib"]);
    let mut pair = repo.request(DiffKind::Index, "other/lib");
    pair.old_path = Some("new/lib".into());
    staged(&repo, "moved and changed", &pair, Expect::Match);
}

// ---------------------------------------------------------------------------------------------------------------
// 4. The multi-pack index

/// A repository with `count` loose-turned-packed objects covered by a multi-pack index.
fn repository_with_multi_pack_index(name: &str, count: usize) -> Repo {
    let repo = Repo::new(name);
    repo.keep_line_endings();
    let mut stream = Vec::new();
    for n in 0..count {
        let body = format!("object {n}\n");
        stream.extend_from_slice(format!("blob\nmark :{}\ndata {}\n{body}\n", n + 1, body.len()).as_bytes());
    }
    stream.extend_from_slice(
        b"reset refs/heads/main\ncommit refs/heads/main\ncommitter T <t@example.com> 1 +0000\ndata 3\nmid\n",
    );
    for n in 0..count {
        stream.extend_from_slice(format!("M 100644 :{} f{n}.txt\n", n + 1).as_bytes());
    }
    stream.extend_from_slice(b"\n");
    run_git(&repo.root, &["fast-import", "--quiet"], Some(&stream));
    // The index only: the files are not written (the commit route reads objects).
    repo.run(&["read-tree", "HEAD"]);
    repo.run(&["repack", "-a", "-d", "--quiet"]);
    repo.run(&["multi-pack-index", "write"]);
    repo
}

#[test]
fn a_multi_pack_index_that_changes_the_length_refuses_an_export() {
    // Between 8,192 and 16,383 objects the length is 7; counted twice it is 8.
    let repo = repository_with_multi_pack_index("midx-doubling", 8400);
    let cache = crate::patchformat::AbbreviationCache::default();
    let (info, doubling) = cache.cached_with_doubling(&repo.root.join(".git"), crate::object_id::Format::Sha1);
    assert_eq!(info.expect("readable").0, 7);
    assert!(doubling, "counting the covered pack twice moves the length to 8");
    repo.write("f0.txt", b"changed\n");
    repo.run(&["add", "f0.txt"]);
    repo.run(&["commit", "--quiet", "-m", "change"]);
    let mut request = repo.request(DiffKind::Commit, "f0.txt");
    request.commit = Some(repo.run(&["rev-parse", "HEAD"]).trim().to_string());
    let location = repo.location();
    let preview = try_small_commit_patch(&repo.git, &location, &request, &Purpose::display(&repo.git));
    assert!(preview.is_ok(), "a preview may answer: {preview:?}");
    let export = try_small_commit_patch(&repo.git, &location, &request, &Purpose::export(&repo.git));
    assert!(matches!(&export, Err(Stop::Unsupported(reason)) if reason.contains("multi-pack")), "{export:?}");
    // core.abbrev names the length: nothing is uncertain.
    repo.config("core.abbrev", "9");
    let export = try_small_commit_patch(&repo.git, &repo.location(), &request, &Purpose::export(&repo.git));
    assert!(export.is_ok(), "{export:?}");
}

#[test]
fn a_small_multi_pack_index_does_not() {
    let repo = repository_with_multi_pack_index("midx-small", 300);
    let cache = crate::patchformat::AbbreviationCache::default();
    let (info, doubling) = cache.cached_with_doubling(&repo.root.join(".git"), crate::object_id::Format::Sha1);
    assert_eq!(info.expect("readable").0, 7);
    assert!(!doubling);
}

// ---------------------------------------------------------------------------------------------------------------
// 6. A file below a symbolic link above it is not read through it

/// A folder `s` with a tracked file replaced by a link to a folder outside the checkout that holds a file of the same name:
/// `git diff` reads nothing through the link and shows the tracked file as deleted, in every route that reads the working
/// file (the unstaged diff, the conflict route, an untracked file below a link).
#[test]
fn a_file_below_a_symbolic_link_is_shown_as_deleted_like_git_does() {
    let repo = Repo::new("link-above");
    repo.write("s/x.txt", b"tracked\n");
    repo.commit_all();
    let outside = repo.root.parent().unwrap().join("outside-link-above");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("x.txt"), b"outside content that must not be shown\n").unwrap();
    std::fs::remove_dir_all(repo.root.join("s")).unwrap();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside, repo.root.join("s")).is_ok();
    #[cfg(not(windows))]
    let made = std::os::unix::fs::symlink(&outside, repo.root.join("s")).is_ok();
    if !made {
        println!("this machine cannot make a symbolic link; the case was not run");
        return;
    }
    let request = repo.request(DiffKind::Worktree, "s/x.txt");
    unstaged(&repo, "a file below a symbolic link", &request, Expect::Match);
    let git_text = String::from_utf8_lossy(&repo.command_route(&request)).into_owned();
    assert!(git_text.contains("deleted file") && !git_text.contains("outside content"), "{git_text}");
    // the text of the new side for syntax colouring reads nothing through the link either
    assert!(repo.git.side_text(&repo.location(), &request, true).unwrap().is_none());
}
