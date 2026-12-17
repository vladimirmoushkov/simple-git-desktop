//! While the built-in submodule writes are not reviewed (T7b), Initialize, Check out recorded, Check out latest, Sync URL and Add refuse in
//! native mode by name, before anything is looked at or written. This binary never turns the switch on
//! (`allow_unreviewed_submodule_writes`); the tests of the engine itself are in `native_submodules.rs` and
//! `native_submodule_net.rs`, which do.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git};

fn native() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-switch-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

fn errors_latest(git: &Git, location: &sgd_core::RepositoryLocation, cancel: &Cancel) -> anyhow::Error {
    git.check_out_latest_submodule(location, "libs/lib", None, cancel).unwrap_err()
}

#[test]
fn the_five_submodule_writes_refuse_by_name_in_native_mode_and_change_nothing() {
    let sandbox = Sandbox::new("submodule_switch");
    let lib = sandbox.init("lib");
    sandbox.write(&lib, "l.txt", "l\n");
    sandbox.commit(&lib, "one");
    let sup = sandbox.init("sup");
    sandbox.write(&sup, "s.txt", "s\n");
    sandbox.commit(&sup, "one");
    let git = native();
    let location = git.open(&sup).unwrap();
    let before = (std::fs::read(sup.join(".git/config")).unwrap(), run(&sup, &["ls-files", "--stage"]));
    let paths = ["libs/lib".to_string()];
    let cancel = Cancel::new();
    let address = lib.to_string_lossy().replace('\\', "/");
    let errors = [
        git.initialize_submodules(&location, &paths, None, &cancel).unwrap_err(),
        git.check_out_recorded_submodules(&location, &paths, None, &cancel).unwrap_err(),
        git.sync_submodule_url(&location, "libs/lib").unwrap_err(),
        git.check_out_latest_submodule(&location, "libs/lib", None, &cancel).unwrap_err(),
        git.add_submodule(&location, &address, "libs/lib", None, None, &cancel).unwrap_err(),
    ];
    for error in errors {
        let text = format!("{error:#}");
        assert!(text.contains("is not built into Simple Git Desktop yet"), "{text}");

        assert!(sgd_core::unsupported(&error).is_some(), "not the typed refusal: {text}");
    }
    // Check out latest is refused by the switch, by the name of its operation, not by a command route that happens to refuse
    assert!(
        format!("{:#}", errors_latest(&git, &location, &cancel)).contains("check out the latest commit of a submodule")
    );
    assert_eq!(git.processes_started(), 0);
    assert_eq!(before, (std::fs::read(sup.join(".git/config")).unwrap(), run(&sup, &["ls-files", "--stage"])));
    assert!(!sup.join("libs").exists() && !sup.join(".gitmodules").exists());
}
