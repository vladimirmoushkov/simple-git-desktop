//! `submodule.active`: which submodules are in use, and what the commands for submodules do and write then, beside Git.
//! `git clone --recurse-submodules` writes the pattern `.` there, into every clone it makes.

mod common;

use common::{Sandbox, command, run};
use sgd_core::{Cancel, Git, RepositoryLocation, pattern_probe};
use std::path::{Path, PathBuf};

/// Git clones a submodule from a folder only when that is allowed for the person.
fn allow_folders() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        common::prepare();
        let config = PathBuf::from(std::env::var_os("HOME").expect("the test home")).join(".gitconfig");
        let mut text = std::fs::read_to_string(&config).unwrap_or_default();
        text.push_str("[protocol \"file\"]\n\tallow = always\n[advice]\n\tdetachedHead = false\n");
        std::fs::write(&config, text).unwrap();
    });
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Whether Git's command ended well, and what it printed.
fn asked(repo: &Path, args: &[&str]) -> (bool, String) {
    let output = command().current_dir(repo).args(args).output().unwrap();
    (output.status.success(), String::from_utf8_lossy(&output.stdout).into_owned())
}

// ---- which ones are in use ------------------------------------------------------------------------------------------

const PATHS: &[&str] = &[
    "sub",
    "deep/other",
    "a/b/c",
    "SUB2",
    "x y",
    "a/bb",
    "abc",
    "a/b.c",
    "deep2",
    "!n",
    ".d",
    "a/B/c2",
    "ab/c/d",
    "ax/c",
    "a/bd/c",
    "a/bd/e/c",
];
/// (Git for Windows takes no such names into an index)
#[cfg(unix)]
const ODD: &[&str] = &["s*r", "[q]", "[d]/e", "d/f", "b\\k", ":c", "caf\u{e9}"];
#[cfg(not(unix))]
const ODD: &[&str] = &[];

/// A repository with a submodule at each path, none of them registered.
struct Many {
    _sandbox: Sandbox,
    repo: PathBuf,
    paths: Vec<&'static str>,
    config: String,
}

impl Many {
    fn new() -> Many {
        let sandbox = Sandbox::new("active_many");
        let repo = sandbox.init("many");
        let paths: Vec<&str> = PATHS.iter().chain(ODD).copied().collect();
        let mut declared = String::new();
        for (at, path) in paths.iter().enumerate() {
            let entry = format!("160000,{},{path}", "1".repeat(common::id_digits()));
            run(&repo, &["update-index", "--add", "--cacheinfo", &entry]);
            declared += &format!("[submodule \"n{at}\"]\n\tpath = {}\n\turl = /nowhere/{at}\n", quoted(path));
        }
        sandbox.write(&repo, ".gitmodules", &declared);
        run(&repo, &["add", ".gitmodules"]);
        let config = std::fs::read_to_string(repo.join(".git/config")).unwrap();
        Many { _sandbox: sandbox, repo, paths, config }
    }

    /// `git submodule init` registers what is in use, where the setting is there: that is Git's answer for each submodule,
    /// or None when it refuses. Ours must be the same; on Windows, a pattern with a `\` may be refused instead. Returns the
    /// paths that Git takes in, or the first line of its refusal.
    fn compare(&self, settings: &str) -> Result<Vec<&str>, String> {
        let config = self.repo.join(".git/config");
        std::fs::write(&config, format!("{}{settings}", self.config)).unwrap();
        let ours = pattern_probe::submodules_in_use(&self.repo, &self.paths);
        let output = command().current_dir(&self.repo).args(["submodule", "init"]).output().unwrap();
        let worked = output.status.success();
        let registered = std::fs::read_to_string(&config).unwrap();
        let is_registered = |at: usize| registered.contains(&format!("/nowhere/{at}\n"));
        let may_be_refused = cfg!(windows) && settings.contains('\\');
        for (at, (path, ours)) in self.paths.iter().zip(ours).enumerate() {
            if may_be_refused && ours.as_ref().is_err_and(|said| said.contains("write '/' in place of it")) {
                continue;
            }
            assert_eq!(ours.clone().ok(), worked.then(|| is_registered(at)), "{settings}\n'{path}': {ours:?}");
        }
        if worked {
            Ok(self.paths.iter().enumerate().filter(|(at, _)| is_registered(*at)).map(|(_, path)| *path).collect())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).lines().next().unwrap_or_default().to_string())
        }
    }
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn patterns(values: &[&str]) -> String {
    values.iter().fold("[submodule]\n".to_string(), |text, value| text + &format!("\tactive = {}\n", quoted(value)))
}

#[test]
fn the_patterns_take_in_what_they_take_in_with_git() {
    let many = Many::new();
    let single = [
        ".",
        "./",
        "*",
        "**",
        ":",
        ":/",
        "sub",
        "./sub",
        "sub/",
        "sub/f",
        "su",
        "/sub",
        "../sub",
        "..",
        "sub/../deep",
        "deep//other",
        "a/./b",
        "*/../sub",
        "deep",
        "deep/",
        "deep/*",
        "*other",
        "s*",
        "s*/",
        "a/*/",
        "s?b",
        "[s]ub",
        "[!s]*",
        "[a-c]*",
        "a",
        "a/b",
        "a/b/",
        "a/b*",
        "a*c",
        "a?b",
        "*/c",
        "**/c",
        "a/**",
        "a/**/c",
        "a[/]b*",
        "[q",
        "[q]",
        "\\[q]",
        "[[]q]",
        "s\\*r",
        "s*r",
        "b\\k",
        "b\\\\k",
        "b\\",
        "[d]",
        "[d]/*",
        "caf?",
        "caf??",
        "x*",
        " sub",
        "sub ",
        "SUB",
        "",
        ":(icase)SUB",
        ":(icase)DEEP/O*",
        ":(icase)A/B",
        ":(icase)[A-C]*",
        ":(icase)S\\UB",
        ":(literal)s*r",
        ":(literal)deep",
        ":(literal)",
        ":()sub",
        ":(top)sub",
        ":(top,icase)sub2",
        ":(icase,)sub2",
        ":(glob)*",
        ":(glob)a/*",
        ":(glob)a/**",
        ":(glob)**/c",
        ":(glob)a",
        ":(glob)deep/",
        ":(glob)a**",
        ":(glob)a**/c",
        ":(glob)a/b**/c",
        ":(glob)**b",
        ":(glob)sub**",
        ":(glob)a/*/",
        ":(glob)[d]",
        ":(glob)a[/]b*",
        ":(glob,icase)A/*",
        ":(exclude)sub",
        ":!sub",
        ":^sub",
        ":!!sub",
        ":/!sub",
        ":!/sub",
        ":!:sub",
        "::sub",
        ":!",
        ":!/",
        ":!(icase)SUB2",
        ":!../sub",
        ":(bad)sub",
        ":( icase)sub",
        ":(ICASE)sub",
        ":(icase",
        ":(literal,glob)sub",
        // from the top: the path is taken as it is written
        ":/.",
        ":/./",
        ":/./sub",
        ":/sub/",
        ":/sub//",
        ":/deep/../sub",
        ":/../sub",
        ":/a//b",
        ":/*/../sub",
        ":(top)",
        ":(top)/",
        ":(top)//sub",
        ":(top,literal).",
        ":(top,glob)./s*",
        ":/!./sub",
        ":!./sub",
        ":./sub",
        ":(literal).",
        ":(icase)deep/../SUB",
        ":(glob)./s*",
        ":(glob)deep/../s*",
    ];
    let mut asked = |settings: String| drop(many.compare(&settings));
    for value in single {
        asked(patterns(&[value]));
    }
    // every sign after the colon
    for sign in ('!'..='~').filter(|sign| !sign.is_ascii_alphanumeric()) {
        asked(patterns(&[&format!(":{sign}sub")]));
    }
    let several: [&[&str]; 13] = [
        &[".", ":(exclude)sub"],
        &[":(exclude)sub", "."],
        &["other", "sub"],
        &["sub", ""],
        &[".", ":!a"],
        &[":!sub", "sub"],
        &[".", ":!a/b", ":!deep*"],
        &[":!sub", ":!deep"],
        &["a", ":!a/b/c"],
        &[":", ":!sub"],
        &[".", ":!sub", "sub"],
        &["sub", ":(bad)x"],
        &[":(icase)sub", ":!SUB2"],
    ];
    for values in several {
        asked(patterns(values));
        asked(patterns(values) + "[core]\n\tignorecase = true\n");
    }
    // the submodule's own word goes first
    for own in ["= true", "= false", "= Yes", "= 2", "=", ""] {
        for values in [&["."][..], &["deep"]] {
            asked(format!("{}[submodule \"n0\"]\n\tactive {own}\n", patterns(values)));
        }
    }
}

/// Neither counts as "not set": Git asks the submodule's own word first and stops at it, whatever the patterns say.
#[test]
fn a_word_of_its_own_that_cannot_be_read_is_named() {
    let many = Many::new();
    let config = many.repo.join(".git/config");
    for value in [&b"perhaps"[..], b"caf\xe9"] {
        for patterns in [String::new(), patterns(&["."]), patterns(&["other"])] {
            let own = [b"[submodule \"n0\"]\n\tactive = ", value, b"\n[submodule \"n1\"]\n\tactive = true\n"].concat();
            std::fs::write(&config, [many.config.as_bytes(), patterns.as_bytes(), &own].concat()).unwrap();
            assert!(!asked(&many.repo, &["submodule", "init", "--", many.paths[0]]).0);
            assert!(asked(&many.repo, &["submodule", "init", "--", many.paths[1]]).0);
            let ours = pattern_probe::submodules_in_use(&many.repo, &many.paths[..2]);
            assert!(ours[0].as_ref().is_err_and(|said| said.contains("submodule.n0.active")), "{ours:?}");
            assert_eq!(ours[1], Ok(true), "the others are asked for themselves");
        }
    }
}

/// Patterns put together from pieces, alone and in twos.
#[test]
fn made_up_patterns_take_in_what_they_take_in_with_git() {
    const PIECES: &[&str] = &[
        "a", "b", "c", "A", "sub", "deep", "other", "/", "/", "*", "**", "?", "[ab]", "[!a]", "[/]", "\\", ".", "..",
        "x y",
    ];
    const STARTS: &[&str] =
        &["", "", "", "", ":", ":!", ":(glob)", ":(glob)", ":(icase)", ":(glob,icase)", ":(literal)"];
    let many = Many::new();
    let mut state = 0x9e37_79b9_u64;
    let mut below = |limit: usize| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % limit
    };
    let cases = if cfg!(windows) { 60 } else { 400 };
    for _ in 0..cases {
        let values: Vec<String> = (0..1 + below(2))
            .map(|_| {
                let start = STARTS[below(STARTS.len())];
                (0..1 + below(5)).fold(start.to_string(), |text, _| text + PIECES[below(PIECES.len())])
            })
            .collect();
        let _ = many.compare(&patterns(&values.iter().map(String::as_str).collect::<Vec<_>>()));
    }
}

/// Git for Windows and the `\` in a pattern: the engine refuses it there, so that it never takes in what Git leaves out, or
/// the other way round. The lines say what Git does with each.
#[test]
fn a_backslash_in_a_pattern_never_gets_another_answer_than_gits() {
    let many = Many::new();
    let whole = slashed(&many.repo);
    let values = [
        "\\[q]",
        "\\sub",
        "sub\\",
        "sub\\*",
        "s\\ub",
        "deep\\other",
        "deep\\*",
        "deep\\o*",
        "deep/\\other",
        ".\\sub",
        "deep\\..\\sub",
        "..\\sub",
        "a\\b\\c",
        "a/b\\*",
        ":(literal)deep\\other",
        ":(glob)a\\*",
        ":(glob)**\\c",
        ":(icase)DEEP\\OTHER",
        ":(top)deep\\other",
        ":/deep\\other",
        ":!deep\\other",
    ];
    let places = ["/sub", "\\sub", "\\deep\\other"].map(|below| format!("{whole}{below}"));
    for value in values.map(String::from).into_iter().chain(places) {
        let gits = many.compare(&patterns(&[&value]));
        println!("EVIDENCE backslash | {} | {gits:?}", value.replace(&whole, "<repository>"));
        let ours = pattern_probe::submodules_in_use(&many.repo, &many.paths[..1]).remove(0);
        if cfg!(windows) && value.contains('\\') {
            let said = ours.unwrap_err();
            assert!(said.contains("submodule.active") && said.contains("write '/' in place of it"), "{said}");
        }
    }
}

/// `git submodule add` asks another question: what it does with a `\` then, and that the engine adds the same or nothing.
#[test]
fn a_submodule_is_added_as_with_git_or_not_at_all_when_a_pattern_has_a_backslash() {
    let scene = Scene::new("active_backslash_add");
    let there = scene.clone("there", &[]);
    let git = common::native([]);
    let library = slashed(&scene.library);
    for (at, value) in ["deep\\new", "deep\\*", "deep/n\\ew", "\\deep", "deep\\\\new"].iter().enumerate() {
        let [gits, engine] = ["git", "ours"].map(|who| scene.sandbox.path(&[&format!("{at}-{who}")]));
        copy_into(&there, &gits);
        run(&gits, &["config", "submodule.active", value]);
        copy_into(&gits, &engine);
        let before = (looks(&engine), folder_names(&engine.join(".git")));
        let output = command().current_dir(&gits).args(["submodule", "add", &library, "deep/new"]).output().unwrap();
        let word = asked(&gits, &["config", "submodule.deep/new.active"]).1;
        println!(
            "EVIDENCE backslash add | {value} | ended well: {} | active: {:?} | {:?}",
            output.status.success(),
            word.trim(),
            String::from_utf8_lossy(&output.stderr).lines().last()
        );
        let said = git.add_submodule(&git.open(&engine).unwrap(), &library, "deep/new", None, None, &Cancel::new());
        if cfg!(windows) {
            let said = format!("{:#}", said.unwrap_err());
            assert!(said.contains("write '/' in place of it"), "{said}");
            assert_eq!((looks(&engine), folder_names(&engine.join(".git"))), before, "{value}");
        } else {
            assert_eq!(said.is_ok(), output.status.success(), "{value}: {said:?}");
            assert_eq!(looks(&engine), looks(&gits), "{value}");
        }
    }
}

fn folder_names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(folder).unwrap().map(|entry| slashed(&entry.unwrap().path())).collect();
    names.sort();
    names
}

// ---- the commands ---------------------------------------------------------------------------------------------------

/// `library` and `second`, and `origin` with them as its submodules `sub` and `named` (at `deep/other`).
struct Scene {
    sandbox: Sandbox,
    library: PathBuf,
    origin: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Scene {
        allow_folders();
        let sandbox = Sandbox::new(name);
        let [library, second] = ["library", "second"].map(|name| {
            let repo = sandbox.init(name);
            sandbox.write(&repo, "f", "one\n");
            sandbox.commit(&repo, "one");
            repo
        });
        let origin = sandbox.init("origin");
        sandbox.write(&origin, "x", "x\n");
        run(&origin, &["submodule", "--quiet", "add", &slashed(&library), "sub"]);
        run(&origin, &["submodule", "--quiet", "add", "--name", "named", &slashed(&second), "deep/other"]);
        sandbox.commit(&origin, "submodules");
        Scene { sandbox, library, origin }
    }

    fn clone(&self, name: &str, option: &[&str]) -> PathBuf {
        let to = self.sandbox.path(&[name]);
        let (from, folder) = (slashed(&self.origin), slashed(&to));
        run(&self.sandbox.root, &[&["clone", "--quiet"], option, &[&from, &folder]].concat());
        run(&to, &["config", "user.name", "A"]);
        run(&to, &["config", "user.email", "a@example.invalid"]);
        to
    }

    /// The submodule `sub` gets the commit "two" at its own remote, and `origin` records it.
    fn moves_on(&self) {
        self.sandbox.write(&self.library, "f", "two\n");
        let two = self.sandbox.commit(&self.library, "two");
        run(&self.origin.join("sub"), &["fetch", "--quiet"]);
        run(&self.origin.join("sub"), &["checkout", "--quiet", two.trim()]);
        self.sandbox.commit(&self.origin, "moves sub");
    }
}

fn copy_into(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_into(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

/// The settings of a clone: the patterns, `submodule.sub.active`, and whether the submodules have addresses.
type Settings = (&'static [&'static str], Option<&'static str>, bool);

const SETTINGS: &[Settings] = &[
    (&["."], None, false),
    (&["."], None, true),
    (&["."], Some("false"), true),
    (&["sub"], None, false),
    (&[".", ":(exclude)sub"], None, true),
    (&[".", ":(exclude)sub"], Some("true"), false),
    (&["s*"], None, false),
    (&["other"], None, true),
    (&["other", "sub"], None, true),
    (&[""], None, true),
    (&[], None, true),
    // (no value that says yes or no)
    (&[], Some("perhaps"), true),
    (&["."], Some("perhaps"), true),
];

fn set(repo: &Path, scene: &Scene, (patterns, own, address): Settings) {
    for (name, folder) in [("sub", "library"), ("named", "second")] {
        asked(repo, &["config", "--remove-section", &format!("submodule.{name}")]);
        if address {
            run(repo, &["config", &format!("submodule.{name}.url"), &slashed(&scene.sandbox.path(&[folder]))]);
        }
    }
    if let Some(own) = own {
        run(repo, &["config", "submodule.sub.active", own]);
    }
    for pattern in patterns {
        run(repo, &["config", "--add", "submodule.active", pattern]);
    }
}

/// Everything a command can have changed: the settings byte for byte, the submodules, and Git's word on both.
fn looks(repo: &Path) -> Vec<(String, String)> {
    let file = |path: &str| (path.to_string(), std::fs::read_to_string(repo.join(path)).unwrap_or("not there".into()));
    let mut looks = vec![file(".git/config"), file(".gitmodules")];
    for (name, path) in [("sub", "sub"), ("named", "deep/other"), ("sub2", "sub2"), ("later", "later")] {
        // (the order of the lines in there is nobody's business)
        let (path_of_it, settings) = file(&format!(".git/modules/{name}/config"));
        let mut settings: Vec<&str> = settings.lines().collect();
        settings.sort_unstable();
        looks.push((path_of_it, settings.join("\n")));
        looks.push(file(&format!("{path}/f")));
        if repo.join(path).join(".git").exists() {
            looks.push((path.to_string(), run(&repo.join(path), &["log", "-1", "--format=%s %D"])));
        }
    }
    for args in [&["submodule", "status", "--recursive"][..], &["status", "--porcelain", "--untracked-files=all"]] {
        looks.push((args.join(" "), format!("{:?}", asked(repo, args))));
    }
    looks
}

type Ours = fn(&Git, &RepositoryLocation, &str) -> anyhow::Result<Vec<String>>;

/// The command in two copies of `start` under every one of [`SETTINGS`], by Git and by the engine.
fn beside_git(scene: &Scene, start: &Path, args: &[&str], ours: Ours) {
    let git = common::native([]);
    for (at, settings) in SETTINGS.iter().enumerate() {
        let [gits, engine] = ["git", "ours"].map(|who| scene.sandbox.path(&[&format!("{at}-{who}")]));
        copy_into(start, &gits);
        set(&gits, scene, *settings);
        copy_into(&gits, &engine);
        let before = looks(&engine);
        let (worked, _) = asked(&gits, args);
        let said = ours(&git, &git.open(&engine).unwrap(), &slashed(&scene.library));
        assert_eq!(looks(&engine), looks(&gits), "{args:?} with {settings:?}: {said:?}");
        assert_eq!(said.is_ok(), worked, "{args:?} with {settings:?}: {said:?}");
        match said {
            Ok(notes) => {
                // (Git says "not initialized" of one it was asked for)
                let is_left = args.contains(&"update") && looks(&engine) == before;
                let named = notes
                    .iter()
                    .filter(|note| note.starts_with("sub was left as it was, because it is not in use"))
                    .count();
                assert_eq!(
                    (named, notes.len()),
                    (usize::from(is_left), usize::from(is_left)),
                    "{settings:?}: {notes:?}"
                );
            }
            Err(error) => {
                let named = if settings.1.is_some() { "submodule.sub.active" } else { "submodule.active" };
                assert!(format!("{error:#}").contains(named), "{args:?} with {settings:?}: {error:#}");
                assert_eq!(looks(&engine), before, "{args:?} with {settings:?}");
            }
        }
    }
}

const ONE: [&str; 1] = ["sub"];

fn one() -> Vec<String> {
    ONE.map(String::from).to_vec()
}

#[test]
fn initialize_of_all_writes_the_same_settings() {
    let scene = Scene::new("active_init");
    let plain = scene.clone("plain", &[]);
    let args = ["submodule", "update", "--init", "--recursive", "--", "sub", "deep/other"];
    beside_git(&scene, &plain, &args, |git, here, _| {
        git.initialize_submodules(here, &["sub", "deep/other"].map(String::from), None, &Cancel::new())
    });
}

#[test]
fn initialize_of_one_writes_the_same_settings() {
    let scene = Scene::new("active_init_one");
    let plain = scene.clone("plain", &[]);
    beside_git(&scene, &plain, &["submodule", "update", "--init", "--recursive", "--", "sub"], |git, here, _| {
        git.initialize_submodules(here, &one(), None, &Cancel::new())
    });
}

/// Inside a submodule nobody names the ones to take: where its repository has the setting, only what is in use is taken.
#[test]
fn a_submodule_inside_another_is_taken_when_it_is_in_use_there() {
    let scene = Scene::new("active_inside");
    let inner = scene.sandbox.path(&["second"]);
    run(&scene.library, &["submodule", "--quiet", "add", &slashed(&inner), "later"]);
    scene.moves_on();
    let plain = scene.clone("plain", &[]);
    run(&plain, &["submodule", "--quiet", "update", "--init", "sub"]);
    let git = common::native([]);
    for (at, (pattern, comes)) in [(".", true), ("later", true), ("other", false), ("", false)].into_iter().enumerate()
    {
        let [gits, ours] = ["git", "ours"].map(|who| scene.sandbox.path(&[&format!("{at}-{who}")]));
        copy_into(&plain, &gits);
        run(&gits.join("sub"), &["config", "submodule.active", pattern]);
        copy_into(&gits, &ours);
        let (worked, _) = asked(&gits, &["submodule", "update", "--init", "--recursive", "--", "sub"]);
        let said = git.initialize_submodules(&git.open(&ours).unwrap(), &one(), None, &Cancel::new());
        assert_eq!(looks(&ours), looks(&gits), "'{pattern}': {said:?}");
        assert_eq!((said.is_ok(), ours.join("sub/later/f").exists()), (worked, comes), "'{pattern}': {said:?}");
    }
}

#[test]
fn the_recorded_commit_is_fetched_and_checked_out_where_git_does_it() {
    let scene = Scene::new("active_recorded");
    let there = scene.clone("there", &["--recurse-submodules"]);
    scene.moves_on();
    run(&there, &["-c", "fetch.recurseSubmodules=false", "pull", "--quiet", "--ff-only"]);
    beside_git(&scene, &there, &["submodule", "update", "--recursive", "--", "sub"], |git, here, _| {
        git.check_out_recorded_submodules(here, &one(), None, &Cancel::new())
    });
}

#[test]
fn the_latest_commit_is_checked_out_where_git_does_it() {
    let scene = Scene::new("active_latest");
    let there = scene.clone("there", &["--recurse-submodules"]);
    scene.moves_on();
    beside_git(&scene, &there, &["submodule", "update", "--remote", "--", "sub"], |git, here, _| {
        git.check_out_latest_submodule(here, "sub", None, &Cancel::new())
    });
}

#[test]
fn a_new_address_is_taken_over_where_git_does_it() {
    let scene = Scene::new("active_sync");
    let there = scene.clone("there", &["--recurse-submodules"]);
    run(&there, &["config", "--file", ".gitmodules", "submodule.sub.url", "https://moved.example.invalid/library.git"]);
    beside_git(&scene, &there, &["submodule", "sync", "--recursive", "--", "sub"], |git, here, _| {
        git.sync_submodule_url(here, "sub").map(|()| Vec::new())
    });
}

/// `git submodule add` holds the patterns against the new path as they are written: `.` does not count, `s*` does.
#[test]
fn an_added_submodule_gets_the_settings_that_git_gives_it() {
    let scene = Scene::new("active_add");
    let there = scene.clone("there", &["--recurse-submodules"]);
    let library = slashed(&scene.library);
    beside_git(&scene, &there, &["submodule", "add", &library, "sub2"], |git, here, library| {
        git.add_submodule(here, library, "sub2", None, None, &Cancel::new())
    });
}

/// The ordinary case from start to end, each step by Git in one clone and by the engine in the other.
#[test]
fn a_clone_made_with_its_submodules_is_kept_up_to_date_as_with_git() {
    let scene = Scene::new("active_story");
    let [gits, ours] = ["git", "ours"].map(|name| scene.clone(name, &["--recurse-submodules"]));
    assert_eq!(
        run(&ours, &["config", "--get-all", "submodule.active"]).trim(),
        ".",
        "what Git writes into such a clone"
    );
    let git = common::native([]);
    let here = git.open(&ours).unwrap();
    let same = |step: &str| assert_eq!(looks(&ours), looks(&gits), "{step}");
    let pull = || {
        // (Git's pull also fetches in the submodules by itself; ours leaves that to the update)
        run(&gits, &["-c", "fetch.recurseSubmodules=false", "pull", "--quiet", "--ff-only", "--no-rebase"]);
        git.pull_noticing(&here, None, &Cancel::new(), None).unwrap();
    };

    scene.moves_on();
    pull();
    same("the submodule stays where it was");
    run(&gits, &["submodule", "--quiet", "update", "--recursive"]);
    git.check_out_recorded_submodules(&here, &one(), None, &Cancel::new()).unwrap();
    same("the recorded commit");
    assert_eq!(std::fs::read_to_string(ours.join("sub/f")).unwrap(), "two\n");

    // one that comes later is in use from the start: an update without `--init` takes it
    run(&scene.origin, &["submodule", "--quiet", "add", &slashed(&scene.library), "later"]);
    scene.sandbox.commit(&scene.origin, "a new one");
    pull();
    run(&gits, &["submodule", "--quiet", "update", "--recursive"]);
    git.check_out_recorded_submodules(&here, &[], None, &Cancel::new()).unwrap();
    same("a submodule that came later");
    assert_eq!(std::fs::read_to_string(ours.join("later/f")).unwrap(), "two\n");

    let library = slashed(&scene.library);
    run(&gits, &["submodule", "--quiet", "add", &library, "sub2"]);
    git.add_submodule(&here, &library, "sub2", None, None, &Cancel::new()).unwrap();
    same("an added one");
    let listed = git.list_submodules(&here).unwrap();
    let there: Vec<(&str, bool)> = listed.iter().map(|entry| (entry.path.as_str(), entry.is_initialized())).collect();
    assert_eq!(there, [("deep/other", true), ("later", true), ("sub", true), ("sub2", true)]);
    let gits_word = run(&ours, &["submodule", "status"]);
    assert!(gits_word.lines().all(|line| line.starts_with(' ')), "all at their recorded commits: {gits_word}");
}
