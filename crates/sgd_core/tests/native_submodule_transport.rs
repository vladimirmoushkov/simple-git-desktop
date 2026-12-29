//! Where an update of the submodules may fetch from. As with Git it is not the person's own request: from a folder on this
//! computer only with `protocol.file.allow=always` in the settings of the person or of the submodule. What the person asks for
//! in the submodule itself is their own.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};
use std::path::{Path, PathBuf};

const FILE: [&str; 2] = ["-c", "protocol.file.allow=always"];

fn slashed(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let place = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &place);
        } else {
            std::fs::copy(entry.path(), &place).unwrap();
        }
    }
}

/// A project whose submodule `sub` stands at the library's first commit, while the project records the second one. The library
/// has a third one by now.
fn project(sandbox: &Sandbox) -> PathBuf {
    let library = sandbox.init("library");
    let version = |number: u32| {
        sandbox.write(&library, "text.txt", &format!("version {number}\n"));
        sandbox.commit(&library, &format!("version {number}"));
    };
    version(1);
    let origin = sandbox.init("origin");
    run(&origin, &[&FILE[..], &["submodule", "add", "--quiet", "-b", "main", &slashed(&library), "sub"]].concat());
    sandbox.commit(&origin, "with the library");
    let copy = sandbox.path(&["copy"]);
    let clone = ["clone", "--quiet", "--recurse-submodules", &slashed(&origin), &slashed(&copy)];
    run(&sandbox.root, &[&FILE[..], &clone].concat());
    version(2);
    run(&origin.join("sub"), &["pull", "--quiet"]);
    sandbox.commit(&origin, "the library moved");
    version(3);
    run(&copy, &["pull", "--quiet", "--ff-only", "--no-recurse-submodules"]);
    copy
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Asked {
    /// "Check out the recorded commit": `submodule update`.
    Recorded,
    /// "Check out the latest commit": `submodule update --remote`.
    Latest,
    /// Fetch, in the submodule that is open by itself.
    FetchInside,
}

/// Whose settings.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Of {
    Person,
    Project,
    Submodule,
}

#[test]
fn an_update_of_the_submodules_fetches_from_a_folder_where_git_does() {
    let sandbox = Sandbox::new("submodule_transport");
    let ready = project(&sandbox);
    // (the engine reads one file of the person's settings for as long as the process lives)
    let person = sandbox.path(&["person"]);
    let by_git = |folder: &Path, args: &[&str]| {
        let mut command = common::command();
        command.current_dir(folder).args(args).env("GIT_CONFIG_GLOBAL", &person).env("GIT_CONFIG_NOSYSTEM", "1");
        let done = command.env("LC_ALL", "C").output().unwrap();
        (done.status.success(), String::from_utf8_lossy(&done.stderr).into_owned())
    };
    let engine: Git = common::native(vec![("GIT_CONFIG_GLOBAL".to_string(), slashed(&person))]);
    let mut went = Vec::new();
    for (row, setting) in [
        None,
        Some((Of::Person, "protocol.file.allow", "always")),
        Some((Of::Person, "protocol.allow", "always")),
        Some((Of::Person, "protocol.file.allow", "user")),
        Some((Of::Person, "protocol.file.allow", "never")),
        Some((Of::Project, "protocol.file.allow", "always")),
        Some((Of::Submodule, "protocol.file.allow", "always")),
        Some((Of::Submodule, "protocol.file.allow", "never")),
    ]
    .into_iter()
    .enumerate()
    {
        for asked in [Asked::Recorded, Asked::Latest, Asked::FetchInside] {
            let what = format!("{setting:?}, {asked:?}");
            std::fs::write(&person, "[user]\n\tname = Ada\n\temail = ada@example.com\n").unwrap();
            let sides = ["git", "ours"].map(|side| sandbox.path(&[&format!("{side}-{row}-{asked:?}")]));
            for copy in &sides {
                copy_tree(&ready, copy);
                if let Some((of, name, value)) = setting {
                    let file = match of {
                        Of::Person => person.clone(),
                        Of::Project => copy.join(".git/config"),
                        Of::Submodule => copy.join(".git/modules/sub/config"),
                    };
                    run(&sandbox.root, &["config", "--file", &slashed(&file), name, value]);
                }
            }
            let [theirs, ours] = &sides;
            // what a refused fetch must leave alone, and what a fetch brings
            let state = |copy: &Path| {
                let sub = copy.join("sub");
                let refs = run(&sub, &["for-each-ref", "--format=%(refname) %(objectname)"]);
                let text = std::fs::read_to_string(sub.join("text.txt")).unwrap();
                format!("{}{refs}{text}{}", run(&sub, &["rev-parse", "HEAD"]), run(copy, &["status", "--porcelain"]))
            };
            let before = state(ours);
            assert_eq!(before, state(theirs), "{what}");
            let (fine, said) = match asked {
                Asked::Recorded => by_git(theirs, &["submodule", "update", "--quiet", "--", "sub"]),
                Asked::Latest => by_git(theirs, &["submodule", "update", "--quiet", "--remote", "--", "sub"]),
                Asked::FetchInside => by_git(&theirs.join("sub"), &["fetch", "--quiet"]),
            };
            let (project, never) = (engine.open(ours).unwrap(), Cancel::new());
            let answer = match asked {
                Asked::Recorded => {
                    engine.check_out_recorded_submodules(&project, &["sub".into()], None, &never).map(drop)
                }
                Asked::Latest => engine.check_out_latest_submodule(&project, "sub", None, &never).map(drop),
                Asked::FetchInside => {
                    let inside = engine.open(&ours.join("sub")).unwrap();
                    engine.fetch_noticing(&inside, None, &never, None).map(drop)
                }
            };
            assert_eq!(answer.is_ok(), fine, "{what}: Git {said}, ours {:?}", answer.as_ref().err());
            assert_eq!(state(ours), state(theirs), "{what}");
            assert_eq!(state(ours) != before, fine, "{what}");
            match answer {
                Ok(()) => went.push((row, asked)),
                Err(error) => {
                    assert!(said.contains("transport 'file' not allowed"), "{what}: {said}");
                    let message = format!("{error:#}");
                    assert!(message.contains("transport 'file' not allowed"), "{what}: {message}");
                    let setting = &sgd_core::network_refused(&error).expect("a refusal by name").setting;
                    assert_eq!(setting, "protocol.file.allow", "{what}");
                }
            }
        }
    }
    use Asked::*;
    let all = |row| [Recorded, Latest, FetchInside].map(|asked| (row, asked)).to_vec();
    let own = |row| vec![(row, FetchInside)];
    assert_eq!(went, [own(0), all(1), all(2), own(3), own(5), all(6)].concat());
}
