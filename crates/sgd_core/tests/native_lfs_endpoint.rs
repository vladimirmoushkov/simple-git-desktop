//! Which server git-lfs asks for the large files, beside the table that the engine's own test has
//! (`lfs/endpoint.rs`): the real git-lfs says it in `git lfs env`.

mod common;

use common::{Sandbox, run};

/// The remote's address, the settings, the `.lfsconfig`, and the address that git-lfs names.
type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str, &'a str);

#[test]
fn git_lfs_takes_the_addresses_the_engine_takes() {
    let remote = "https://h.example/o/r";
    let general = "[lfs]\nurl = https://c.example/x\n";
    let special = "[remote \"origin\"]\nlfsurl = https://cr.example/x\n";
    let (all, own) = (("lfs.url", "https://l.example/x"), ("remote.origin.lfsurl", "https://rl.example/x"));
    let made = "https://h.example/o/r.git/info/lfs";
    let cases: &[Case] = &[
        (remote, &[], "", made),
        ("https://h.example/o/r.git/", &[], "", made),
        ("https://h.example:8443/o/r", &[], "", "https://h.example:8443/o/r.git/info/lfs"),
        ("git@h.example:o/r.git", &[], "", made),
        ("ssh://git@h.example:2222/o/r.git", &[], "", made),
        ("git://h.example/o/r", &[], "", made),
        // (another server; the engine refuses this remote)
        ("https://h.example", &[], "", "https://h.example.git/info/lfs"),
        (remote, &[all], "", all.1),
        (remote, &[own], "", own.1),
        (remote, &[all, own], "", all.1),
        (remote, &[], general, "https://c.example/x"),
        (remote, &[all], general, all.1),
        (remote, &[], special, "https://cr.example/x"),
        (remote, &[all], special, all.1),
        (remote, &[own], general, "https://c.example/x"),
        (remote, &[("url.https://l.example/.insteadOf", "gh:")], "[lfs]\nurl = gh:x\n", all.1),
    ];
    for (at, (remote, settings, lfsconfig, wanted)) in cases.iter().enumerate() {
        let sandbox = Sandbox::new("lfs_endpoint");
        let folder = sandbox.init("repo");
        run(&folder, &["remote", "add", "origin", remote]);
        for (key, value) in *settings {
            run(&folder, &["config", key, value]);
        }
        if !lfsconfig.is_empty() {
            sandbox.write(&folder, ".lfsconfig", lfsconfig);
        }
        let said = run(&folder, &["lfs", "env"]);
        let found = said.lines().find_map(|line| line.strip_prefix("Endpoint=")).unwrap_or_default();
        assert_eq!(found.split(" (auth").next(), Some(*wanted), "case {at}: {remote} {settings:?} {lfsconfig}");
    }
}
