//! A configuration file that could not be read, or was none, is read again by the next question to the same open repository
//! (libgit2 patch 110).
#![cfg(unix)]

mod common;

use common::{Sandbox, run};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Whether nobody can read the file now (an account that may read every file still can).
fn lock_away(file: &Path) -> bool {
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::read(file).is_err()
}

fn give_back(file: &Path) {
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn settings_that_could_not_be_read_do_not_stay_the_old_ones() {
    let sandbox = Sandbox::new("read_again_config");
    let folder = sandbox.init("r");
    let (config, included) = (folder.join(".git/config"), folder.join(".git/more"));
    std::fs::write(&included, "[more]\n\tvalue = old\n").unwrap();
    run(&folder, &["config", "include.path", "more"]);
    run(&folder, &["config", "own.value", "old"]);
    let open = git2::Repository::open(&folder).unwrap().config().unwrap();
    let ask = |name: &str| open.get_string(name).map_err(|error| error.message().to_string());
    assert_eq!((ask("own.value"), ask("more.value")), (Ok("old".into()), Ok("old".into())));

    run(&folder, &["config", "own.value", "newer"]);
    if !lock_away(&config) {
        return;
    }
    for question in 0..3 {
        // (as Git does it, a file that may not be read counts as none: only the old value would be wrong)
        assert_ne!(ask("own.value"), Ok("old".into()), "question {question}");
    }
    give_back(&config);
    assert_eq!((ask("own.value"), ask("more.value")), (Ok("newer".into()), Ok("old".into())));
    // the included file is still looked at
    std::fs::write(&included, "[more]\n\tvalue = newest\n").unwrap();
    assert_eq!(ask("more.value"), Ok("newest".into()));

    // a file that is no configuration for a while
    let good = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{good}[broken\n")).unwrap();
    for question in 0..3 {
        assert!(ask("own.value").is_err(), "question {question}: {:?}", ask("own.value"));
    }
    std::fs::write(&config, &good).unwrap();
    assert_eq!((ask("own.value"), ask("more.value")), (Ok("newer".into()), Ok("newest".into())));
    std::fs::write(&included, "[more]\n\tvalue = last one\n").unwrap();
    assert_eq!(ask("more.value"), Ok("last one".into()));
}
