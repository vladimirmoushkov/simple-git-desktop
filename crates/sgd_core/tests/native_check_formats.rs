//! "Test connection" with a remote of the other object format. Git's `ls-remote` lists it, but no fetch from it can work, so the
//! check says what Git's fetch says: a difference from `ls-remote`, on purpose. How the server keeps its references does not
//! matter, as it never shows.

mod common;
#[path = "common/formats.rs"]
mod formats;

use formats::Kind;
use sgd_core::Cancel;

#[test]
fn test_connection_says_what_a_fetch_would_say() {
    let sandbox = common::Sandbox::new("check_formats");
    let here = sandbox.init("here");
    sandbox.write(&here, "a.txt", "a\n");
    sandbox.commit(&here, "one");
    let git = common::native(Vec::new());
    let location = git.open(&here).unwrap();
    let mut refused = 0;
    for kind in Kind::ALL {
        let there = formats::make(kind, &format!("check_{kind:?}"));
        let address = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, there.repo.display());
        for address in [address.replace('\\', "/"), there.repo.display().to_string()] {
            let _ = std::fs::remove_file(here.join(".git").join("FETCH_HEAD"));
            common::run(&here, &["config", "remote.origin.url", &address]);
            common::run(&here, &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
            let before = formats::snapshot(&here.join(".git"));
            let outcome = git.check_remote(&location, "origin", &Cancel::new(), None);
            assert_eq!(formats::snapshot(&here.join(".git")), before, "{kind:?}: the check changed something");

            let output = common::command().current_dir(&here).args(["fetch", "--dry-run", "origin"]).output().unwrap();
            assert_eq!(output.status.success(), !kind.is_sha256(), "{kind:?}: Git's fetch");
            if kind.is_sha256() {
                let gits = String::from_utf8_lossy(&output.stderr).trim().to_string();
                assert_eq!(format!("{:#}", outcome.unwrap_err()), gits, "{kind:?} {address}");
                refused += 1;
            } else if kind == Kind::FilesSha1 {
                outcome.unwrap();
            }
        }
    }
    assert_eq!(refused, 4);
}
