//! Where the engine's network operations go: `url.<base>.insteadOf` and `pushInsteadOf` as Git applies them
//! (`git help config`). Twins against the command Git on local bare repositories: the test looks at which one received a
//! push (or was fetched from) and that the others are unchanged. Every address is a folder on this disk.

mod common;

use common::{Sandbox, run, run_with};
use sgd_core::{Cancel, Git, RemoteRewrite};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The global configuration of this binary's engines, written once before the first of them: the clone test's two rules,
/// which match nothing outside its own folder. (libgit2's search paths are process-wide: every engine names this file.)
fn global_rules() -> &'static (PathBuf, PathBuf) {
    static RULES: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    RULES.get_or_init(|| {
        let sandbox = Sandbox::new("push_address_global");
        let root = sandbox.root.parent().expect("the test root").to_path_buf();
        let folder = root.join("clone-rules");
        std::fs::create_dir_all(&folder).unwrap();
        let file = root.join("push-address.gitconfig");
        let (wrong, third) = (text(&folder.join("wrong.git")), text(&folder.join("third.git")));
        let rules =
            format!("[url \"{wrong}\"]\n\tinsteadOf = clonealias:repo\n[url \"{third}\"]\n\tinsteadOf = {wrong}\n");
        std::fs::write(&file, rules).unwrap();
        (folder, file)
    })
}

fn native() -> Git {
    common::git_executable(); // the shared test environment (HOME, XDG_CONFIG_HOME) is in place first
    let (_, file) = global_rules();
    common::native(vec![("GIT_CONFIG_GLOBAL".to_string(), file.to_string_lossy().into_owned())])
}

fn head(path: &Path) -> String {
    run(path, &["rev-parse", "HEAD"]).trim().to_string()
}

const BARE: [&str; 3] = ["right", "wrong", "third"];

/// A clone on `main`, one commit ahead of its upstream `origin/main`, and three bare copies of that upstream.
struct Side {
    sandbox: Sandbox,
    work: PathBuf,
}

/// The repositories every case starts from, made once: `seed.git`, its three copies, and the clone one commit ahead.
fn template() -> &'static Path {
    static TEMPLATE: OnceLock<Sandbox> = OnceLock::new();
    let sandbox = TEMPLATE.get_or_init(|| {
        let sandbox = Sandbox::new("push_address_template");
        let start = sandbox.init("start");
        sandbox.write(&start, "a.txt", "a\n");
        sandbox.commit(&start, "one");
        let seed = sandbox.path(&["seed.git"]);
        run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&start), &text(&seed)]);
        for name in BARE {
            run(&sandbox.root, &["clone", "--quiet", "--bare", &text(&seed), &text(&sandbox.path(&[name]))]);
        }
        let work = sandbox.path(&["work"]);
        run(&sandbox.root, &["clone", "--quiet", &text(&seed), &text(&work)]);
        run(&work, &["config", "core.autocrlf", "false"]);
        sandbox.write(&work, "b.txt", "b\n");
        sandbox.commit(&work, "two");
        sandbox
    });
    &sandbox.root
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

impl Side {
    /// A copy of the template. (The addresses its clone holds are the template's: every case sets its own.)
    fn new() -> Side {
        let sandbox = Sandbox::new("push_address");
        for name in ["seed.git", "right", "wrong", "third", "work"] {
            copy_tree(&template().join(name), &sandbox.path(&[name]));
        }
        let work = sandbox.path(&["work"]);
        Side { sandbox, work }
    }

    /// `{right}`, `{wrong}`, `{third}` are the bare repositories' paths.
    fn expand(&self, value: &str) -> String {
        BARE.iter().fold(value.to_string(), |value, name| {
            value.replace(&format!("{{{name}}}"), &text(&self.sandbox.path(&[name])))
        })
    }

    /// Replaces `remote.origin.url` with the settings, added in order.
    fn configure(&self, directory: &Path, settings: &[(&str, &str)]) {
        run(directory, &["config", "--unset-all", "remote.origin.url"]);
        for (key, value) in settings {
            run(directory, &["config", "--add", &self.expand(key), &self.expand(value)]);
        }
    }

    /// The bare repositories whose `branch` is `commit`.
    fn holding(&self, branch: &str, commit: &str) -> Vec<&'static str> {
        let reference = format!("refs/heads/{branch}");
        BARE.iter()
            .filter(|name| {
                run(&self.sandbox.path(&[name]), &["for-each-ref", "--format=%(objectname)", &reference]).trim()
                    == commit
            })
            .copied()
            .collect()
    }

    /// Every reference of every bare repository.
    fn references(&self) -> Vec<String> {
        BARE.iter().map(|name| run(&self.sandbox.path(&[name]), &["for-each-ref"])).collect()
    }
}

/// What the engine does where Git pushes somewhere.
enum Engine {
    Same,
    /// A refusal that names this, with every repository unchanged.
    Refuses(&'static str),
}

struct Case {
    name: &'static str,
    settings: &'static [(&'static str, &'static str)],
    git: &'static [&'static str],
    engine: Engine,
}

const ALIAS: &[(&str, &str)] = &[
    ("url.{wrong}.insteadOf", "alias:repo"),
    ("url.{right}.pushInsteadOf", "alias:repo"),
    ("remote.origin.url", "alias:repo"),
];

const PUSH_CASES: &[Case] = &[
    Case { name: "one alias for both directions", settings: ALIAS, git: &["right"], engine: Engine::Same },
    Case {
        name: "a pushInsteadOf rule that matches the fetch address is not used",
        settings: &[
            ("url.{wrong}.insteadOf", "alias:repo"),
            ("url.{right}.pushInsteadOf", "alias:repo"),
            ("url.{third}.pushInsteadOf", "{wrong}"),
            ("remote.origin.url", "alias:repo"),
        ],
        git: &["right"],
        engine: Engine::Same,
    },
    Case {
        name: "a pushurl gets insteadOf and never pushInsteadOf",
        settings: &[
            ("url.{wrong}.insteadOf", "alias:repo"),
            ("url.{third}.pushInsteadOf", "push:repo"),
            ("url.{right}.insteadOf", "push:repo"),
            ("remote.origin.url", "alias:repo"),
            ("remote.origin.pushurl", "push:repo"),
        ],
        git: &["right"],
        engine: Engine::Same,
    },
    Case {
        name: "of several addresses only those a pushInsteadOf rule matches are pushed to",
        settings: &[
            ("url.{wrong}.insteadOf", "alias:repo"),
            ("url.{right}.pushInsteadOf", "alias:repo"),
            ("remote.origin.url", "alias:repo"),
            ("remote.origin.url", "{third}"),
        ],
        git: &["right"],
        engine: Engine::Same,
    },
    Case {
        name: "the longest prefix wins",
        settings: &[
            ("url.{third}/no/.pushInsteadOf", "alias:"),
            ("url.{right}.pushInsteadOf", "alias:team/repo"),
            ("url.{wrong}.insteadOf", "alias:team/repo"),
            ("remote.origin.url", "alias:team/repo"),
        ],
        git: &["right"],
        engine: Engine::Same,
    },
    Case {
        name: "of two equally long prefixes the base named first wins",
        settings: &[
            ("url.{right}.pushInsteadOf", "unused:"),
            ("url.{wrong}.pushInsteadOf", "alias:repo"),
            ("url.{right}.pushInsteadOf", "alias:repo"),
            ("remote.origin.url", "alias:repo"),
        ],
        git: &["right"],
        engine: Engine::Same,
    },
    Case {
        name: "rules that match nothing",
        settings: &[
            ("url.{wrong}.insteadOf", "other:"),
            ("url.{third}.pushInsteadOf", "other:"),
            ("remote.origin.url", "{right}"),
        ],
        git: &["right"],
        engine: Engine::Same,
    },
    Case {
        name: "an empty url empties the list before it",
        settings: &[
            ("url.{right}.insteadOf", "alias:repo"),
            ("remote.origin.url", "{wrong}"),
            ("remote.origin.url", ""),
            ("remote.origin.url", "alias:repo"),
        ],
        git: &["right"],
        engine: Engine::Same,
    },
    Case {
        name: "two addresses of its own to push to",
        settings: &[
            ("remote.origin.url", "{wrong}"),
            ("remote.origin.pushurl", "{right}"),
            ("remote.origin.pushurl", "{third}"),
        ],
        git: &["right", "third"],
        engine: Engine::Refuses("push addresses"),
    },
    Case {
        name: "a rule that would move the address a second time",
        settings: &[
            ("url.{right}.pushInsteadOf", "alias:repo"),
            ("url.{third}.insteadOf", "{right}"),
            ("remote.origin.url", "alias:repo"),
        ],
        git: &["right"],
        engine: Engine::Same,
    },
];

#[test]
fn a_push_goes_where_gits_goes() {
    let built_in = native();
    let mut failures = Vec::new();
    for case in PUSH_CASES {
        let theirs = Side::new();
        theirs.configure(&theirs.work, case.settings);
        run(&theirs.work, &["push", "--quiet", "origin", "main"]);
        assert_eq!(theirs.holding("main", &head(&theirs.work)), case.git, "{}: what Git does", case.name);

        let ours = Side::new();
        ours.configure(&ours.work, case.settings);
        let before = ours.references();
        let result = built_in.push(&built_in.open(&ours.work).unwrap(), "main", None, None);
        let found = ours.holding("main", &head(&ours.work));
        let unchanged = ours.references() == before;
        match (&case.engine, result) {
            (Engine::Same, Ok(())) if found == case.git => {}
            (Engine::Refuses(words), Err(error)) if unchanged && format!("{error:#}").contains(words) => {}
            (_, result) => failures.push(format!(
                "{}: Git pushed to {:?}, the engine to {found:?} (unchanged: {unchanged}): {result:?}",
                case.name, case.git
            )),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(built_in.cli_attempts().is_empty(), "{:?}", built_in.cli_attempts());
}

#[test]
fn publishing_a_branch_goes_where_gits_goes_and_sets_the_same_upstream() {
    let built_in = native();
    let theirs = Side::new();
    let ours = Side::new();
    for side in [&theirs, &ours] {
        side.configure(&side.work, ALIAS);
        run(&side.work, &["checkout", "--quiet", "-b", "topic"]);
    }
    run(&theirs.work, &["push", "--quiet", "--set-upstream", "origin", "topic"]);
    built_in.push(&built_in.open(&ours.work).unwrap(), "topic", Some("origin"), None).unwrap();
    assert_eq!(theirs.holding("topic", &head(&theirs.work)), ["right"]);
    assert_eq!(ours.holding("topic", &head(&ours.work)), ["right"]);
    for key in ["branch.topic.remote", "branch.topic.merge"] {
        assert_eq!(run(&ours.work, &["config", key]), run(&theirs.work, &["config", key]), "{key}");
    }
}

#[test]
fn a_remote_rewrite_replaces_the_branch_where_gits_push_put_it() {
    let built_in = native();
    let side = Side::new();
    side.configure(&side.work, ALIAS);
    // Git publishes the commit; the engine replaces it.
    run(&side.work, &["push", "--quiet", "origin", "main"]);
    let pushed = head(&side.work);
    run(&side.work, &["commit", "--quiet", "--amend", "-m", "two, said again"]);
    let local = head(&side.work);
    let rewrite = RemoteRewrite {
        branch: "main".to_string(),
        local_commit: local.clone(),
        remote: "origin".to_string(),
        remote_ref: "refs/heads/main".to_string(),
        expected_remote_commit: pushed,
        push_url: run(&side.work, &["remote", "get-url", "--push", "origin"]).trim().to_string(),
    };
    built_in.rewrite_remote(&built_in.open(&side.work).unwrap(), &rewrite, None, &Cancel::new(), None).unwrap();
    assert_eq!(side.holding("main", &local), ["right"]);
}

#[test]
fn a_push_from_a_submodule_goes_where_gits_goes() {
    let built_in = native();
    let mut found = Vec::new();
    for engine in [false, true] {
        let side = Side::new();
        let outer = side.sandbox.init("outer");
        let seed = text(&side.sandbox.path(&["seed.git"]));
        run(&outer, &["-c", "protocol.file.allow=always", "submodule", "add", "--quiet", &seed, "lib"]);
        side.sandbox.commit(&outer, "the submodule");
        let inner = outer.join("lib");
        run(&inner, &["config", "core.autocrlf", "false"]);
        side.configure(&inner, ALIAS);
        side.sandbox.write(&inner, "c.txt", "c\n");
        let commit = side.sandbox.commit(&inner, "inside");
        if engine {
            built_in.push(&built_in.open(&inner).unwrap(), "main", None, None).unwrap();
        } else {
            run(&inner, &["push", "--quiet", "origin", "main"]);
        }
        found.push(side.holding("main", &commit));
    }
    assert_eq!(found, [["right"], ["right"]]);
}

/// Git rewrites a fetch address once, and libgit2 is told not to rewrite the result again.
#[test]
fn a_fetch_goes_to_the_repository_git_asks() {
    let built_in = native();
    let side = Side::new();
    side.configure(
        &side.work,
        &[
            ("url.{wrong}.insteadOf", "alias:repo"),
            ("url.{third}.insteadOf", "{wrong}"),
            ("remote.origin.url", "alias:repo"),
        ],
    );
    // `third` holds a commit that `wrong`, the repository Git fetches from, does not.
    run(&side.work, &["push", "--quiet", &side.expand("{third}"), "main:refs/heads/main"]);
    run(&side.work, &["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
    let asked = run(&side.sandbox.path(&["wrong"]), &["rev-parse", "main"]);
    built_in.fetch(&built_in.open(&side.work).unwrap(), &Cancel::new(), None).unwrap();
    assert_eq!(run(&side.work, &["rev-parse", "origin/main"]), asked);
}

#[test]
fn the_web_page_of_a_rewritten_remote_is_gits() {
    let built_in = native();
    let side = Side::new();
    side.configure(
        &side.work,
        &[
            ("url.https://fetch.example.com/.insteadOf", "a:"),
            ("url.https://push.example.com/.pushInsteadOf", "a:"),
            ("remote.origin.url", "a:one.git"),
            ("remote.origin.url", "https://plain.example.com/two.git"),
        ],
    );
    let page = |git: &Git| git.get_remote_page_for(&git.open(&side.work).unwrap(), "origin").unwrap();
    // The app's rule (Git has no such command): the web page is of the first fetch address, `insteadOf` applied.
    assert_eq!(page(&built_in), Some("https://fetch.example.com/one".to_string()));
}

#[test]
fn a_clone_goes_to_the_repository_git_asks() {
    let built_in = native();
    let side = Side::new();
    let (folder, file) = global_rules();
    for name in ["wrong.git", "third.git"] {
        run(&side.sandbox.root, &["clone", "--quiet", "--bare", &side.expand("{right}"), &text(&folder.join(name))]);
    }
    // `third` holds a commit `wrong` does not: what arrives says which of the two was asked.
    run(&side.work, &["push", "--quiet", &text(&folder.join("third.git")), "main:refs/heads/main"]);
    let asked = run(&folder.join("wrong.git"), &["rev-parse", "main"]);
    let theirs = side.sandbox.path(&["theirs"]);
    let global = file.to_string_lossy().into_owned();
    run_with(
        &[("GIT_CONFIG_GLOBAL", global.as_str())],
        &side.sandbox.root,
        &["clone", "--quiet", "clonealias:repo", &text(&theirs)],
    );
    assert_eq!(run(&theirs, &["rev-parse", "HEAD"]), asked, "Git asks `wrong`");
    let ours = side.sandbox.path(&["ours"]);
    built_in.clone_repository("clonealias:repo", &ours, &Cancel::new(), None).unwrap();
    assert_eq!(run(&ours, &["rev-parse", "HEAD"]), asked);
}

#[test]
fn the_prepared_rewrite_names_the_address_git_names() {
    let built_in = native();
    let mut failures = Vec::new();
    let mut prepared = 0;
    for case in PUSH_CASES {
        let side = Side::new();
        side.configure(&side.work, case.settings);
        let local = head(&side.work);
        let rewrite = |git: &Git| {
            git.prepare_remote_rewrite(&git.open(&side.work).unwrap(), "main", &local, &Cancel::new())
                .map_err(|error| format!("{error:#}"))
        };
        let (want, got) = (common::oracle::rewrite(&side.work, "main", &local), rewrite(&built_in));
        prepared += usize::from(want.is_some());
        let refused = |said: &String| said.contains("Remote rewrite requires a single push URL.");
        if want.as_ref() != got.as_ref().ok() || got.as_ref().is_err_and(|said| !refused(said)) {
            failures.push(format!("{}: Git {want:?}, built in {got:?}", case.name));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(prepared > 0, "no case prepares a rewrite");
}

/// The same with SHA-256 names.
#[test]
fn with_sha256_names() {
    common::again_with_sha256_names(&[]);
}

/// A branch is published while another program holds the configuration: the commits are with the remote, the upstream is not
/// saved, and both are said, as by Git. The next try saves it.
#[test]
fn a_branch_that_is_published_but_whose_upstream_is_not_saved_says_both() {
    let (ours, theirs) = (Side::new(), Side::new());
    let tried = |side: &Side| {
        let output =
            common::command().current_dir(&side.work).args(["push", "-u", "origin", "topic"]).output().unwrap();
        (output.status.success(), String::from_utf8_lossy(&output.stderr).into_owned())
    };
    for side in [&ours, &theirs] {
        side.configure(&side.work, &[("remote.origin.url", "{right}")]);
        run(&side.work, &["branch", "--no-track", "topic"]);
        std::fs::write(side.work.join(".git/config.lock"), "somebody else's").unwrap();
    }
    let commit = head(&ours.work);
    let before = std::fs::read(ours.work.join(".git/config")).unwrap();
    let git = native();
    let location = git.open(&ours.work).unwrap();
    let publish = || git.push_noticing(&location, "topic", Some("origin"), None, &Cancel::new(), None);
    let said = publish().expect("the commits arrived").join("\n");
    assert!(said.contains("topic was pushed, but its upstream was not saved: "), "{said}");
    assert!(said.contains("config.lock exists") && !said.contains("nothing was changed"), "{said}");
    let (is_done, by_git) = tried(&theirs);
    assert!(is_done && by_git.contains("[new branch]"), "{by_git}");
    assert!(by_git.contains("could not lock config file"), "{by_git}");
    for side in [&ours, &theirs] {
        assert_eq!(side.holding("topic", &commit), ["right"]);
        assert_eq!(std::fs::read(side.work.join(".git/config.lock")).unwrap(), b"somebody else's");
        std::fs::remove_file(side.work.join(".git/config.lock")).unwrap();
    }
    assert_eq!(std::fs::read(ours.work.join(".git/config")).unwrap(), before);
    assert_eq!(publish().expect("the next try"), Vec::<String>::new());
    let (is_done, by_git) = tried(&theirs);
    assert!(is_done, "{by_git}");
    for side in [&ours, &theirs] {
        let upstream = run(&side.work, &["config", "--get-regexp", r"^branch\.topic\."]);
        assert_eq!(upstream, "branch.topic.remote origin\nbranch.topic.merge refs/heads/topic\n");
        assert_eq!(run(&side.work, &["rev-parse", "origin/topic"]).trim(), commit);
    }
}
