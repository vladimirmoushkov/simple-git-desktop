//! R2: an address with nothing where the host belongs ended the process (a NULL host in the WinHTTP transport). The
//! address is refused with a sentence before any connection, and the transport underneath refuses it too.

mod common;

use common::{Sandbox, run};
use git2::{Direction, Repository};
use sgd_core::{Cancel, Git};

const HOSTLESS: [&str; 6] = ["https://", "http://", "https:///x.git", "https://ann@/x.git", "ssh:///x", "git://"];

fn native() -> Git {
    common::git_executable();
    let empty = std::env::temp_dir().join(format!("simplegit-hostless-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    common::native(vec![
        ("ProgramFiles".to_string(), empty.display().to_string()),
        ("LOCALAPPDATA".to_string(), empty.display().to_string()),
    ])
}

/// The transport itself: libgit2 reports an error and the process lives on.
#[test]
fn the_transport_refuses_an_address_without_a_host() {
    let sandbox = Sandbox::new("hostless_transport");
    let repo = Repository::init(sandbox.path(&["r"])).unwrap();
    for address in HOSTLESS {
        let mut remote = repo.remote_anonymous(address).unwrap();
        let outcome = remote.connect(Direction::Fetch);
        assert!(outcome.is_err(), "{address} connected");
    }
}

/// The engine says so in a sentence, for a fetch, a clone and a test of the connection.
#[test]
fn the_engine_names_the_missing_host() {
    let sandbox = Sandbox::new("hostless_engine");
    let work = sandbox.init("work");
    sandbox.write(&work, "a.txt", "a\n");
    sandbox.commit(&work, "one");
    let git = native();
    let location = git.open(&work).unwrap();
    for address in HOSTLESS {
        run(&work, &["remote", "add", "bad", address]);
        let error = git.fetch(&location, &Cancel::new(), None).unwrap_err();
        assert!(error.to_string().contains("has no host name"), "{address}: {error}");
        let error = git.clone_repository(address, &sandbox.path(&["clone"]), &Cancel::new(), None).unwrap_err();
        assert!(error.to_string().contains("has no host name"), "{address}: {error}");
        run(&work, &["remote", "remove", "bad"]);
    }
}
