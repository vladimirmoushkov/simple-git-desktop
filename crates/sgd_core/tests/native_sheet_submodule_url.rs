//! artifacts/nogit/design/behaviour-submodule-url.md: the address a relative address of `.gitmodules` becomes, for each
//! address of the superproject's remote. Seen through `git submodule sync`, which writes it to the configuration and,
//! for a checked out submodule, to the submodule's remote. Every line of the sheet is a case here.

mod common;
mod sheet;

use common::{Sandbox, command, run};
use sheet::shown;
use std::path::{Path, PathBuf};

/// Ids that differ from Git today.
const FAILS: &[&str] = &[];

/// Addresses of the superproject's remote; `""`: it has none.
const REMOTES: &[(&str, &str)] = &[
    ("a", "https://example.com/a/b.git"),
    ("b", "https://example.com/a/b/"),
    ("c", "https://example.com"),
    ("d", "https://example.com/"),
    ("e", "https://user@example.com:8080/x/y"),
    ("f", "ssh://git@example.com/srv/r.git"),
    ("g", "git@example.com:org/repo.git"),
    ("h", "git@example.com:repo.git"),
    ("i", "example.com:/abs/repo"),
    ("j", "/srv/git/super.git"),
    ("k", "/srv/git/super//"),
    ("l", "../super.git"),
    ("m", "./super"),
    ("n", "super"),
    ("o", "up/super"),
    ("p", "file:///srv/super.git"),
    ("q", "host:a/b/"),
    ("r", "[::1]:path/r"),
    ("s", "../../super"),
    ("t", "./a/b"),
    ("u", "/"),
    ("v", ""),
    ("w", ".."),
    ("x", "./../a"),
    ("y", "./c:d"),
];

/// Relative addresses as `.gitmodules` may hold them.
const URLS: &[(&str, &str)] = &[
    ("01", "./x"),
    ("02", "../x"),
    ("03", "../../x"),
    ("04", "../../../x"),
    ("05", "../../../../x"),
    ("06", "./../x"),
    ("07", ".././x"),
    ("08", "../x/"),
    ("09", "./x/"),
    ("10", "../"),
    ("11", "./"),
    ("12", "../x/../y"),
    ("13", "..//x"),
    ("14", "./x.git"),
    ("15", "../../../../../../x"),
];

/// Every remote with a few addresses, every address with a few remotes. The third part says how deep the submodule is.
fn cases() -> Vec<(String, &'static str, &'static str, &'static str)> {
    let mut cases = Vec::new();
    for (remote_id, remote) in REMOTES {
        for (url_id, url) in URLS {
            let wide = ["a", "g", "j", "m", "n"].contains(remote_id);
            let narrow = ["01", "02", "03", "05"].contains(url_id);
            if wide || narrow {
                cases.push((format!("{remote_id}{url_id}"), *remote, *url, "sub"));
            }
            if ["a", "g", "l", "n"].contains(remote_id) && ["01", "02", "04"].contains(url_id) {
                cases.push((format!("{remote_id}{url_id}deep"), *remote, *url, "deep/er/sub"));
            }
        }
    }
    cases
}

struct Side {
    top: PathBuf,
    config: Vec<u8>,
    inner_config: Vec<u8>,
    path: &'static str,
}

fn side(sandbox: &Sandbox, name: &str, path: &'static str) -> Side {
    let top = sandbox.init(name);
    let inner = top.join(path);
    std::fs::create_dir_all(&inner).unwrap();
    run(&inner, &["init", "--quiet", "--initial-branch=main"]);
    sandbox.write(&inner, "f", "f\n");
    let commit = sandbox.commit(&inner, "inner");
    run(&inner, &["remote", "add", "origin", "placeholder"]);
    run(&top, &["update-index", "--add", "--cacheinfo", &format!("160000,{commit},{path}")]);
    run(&top, &["config", "submodule.lib.url", "placeholder"]);
    Side {
        config: std::fs::read(top.join(".git/config")).unwrap(),
        inner_config: std::fs::read(inner.join(".git/config")).unwrap(),
        top,
        path,
    }
}

impl Side {
    fn prepare(&self, sandbox: &Sandbox, remote: &str, url: &str) {
        std::fs::write(self.top.join(".git/config"), &self.config).unwrap();
        std::fs::write(self.top.join(self.path).join(".git/config"), &self.inner_config).unwrap();
        if !remote.is_empty() {
            run(&self.top, &["config", "remote.origin.url", remote]);
        }
        let modules = format!("[submodule \"lib\"]\n\tpath = {}\n\turl = {url}\n", self.path);
        sandbox.write(&self.top, ".gitmodules", &modules);
    }

    /// The submodule's address in the superproject and in the submodule, with this side's own folder written `<top>` (and `<n above>` for those above).
    fn addresses(&self) -> (String, String) {
        let read = |folder: &Path, key: &str| {
            let output = command().current_dir(folder).args(["config", "--get", key]).output().expect("git config");
            let text = String::from_utf8_lossy(&output.stdout).trim_end_matches('\n').to_string();
            // (no folder of this machine goes into the sheet: the checkout and the folders above it are named by how far up)
            let mut text = text;
            for (up, folder) in self.top.ancestors().enumerate() {
                let Some(folder) = folder.to_str().filter(|folder| folder.len() > 1) else { continue };
                let name = if up == 0 { "<top>".to_string() } else { format!("<{up} above>") };
                // (Git writes them with slashes, also on Windows)
                text = text.replace(folder, &name).replace(&folder.replace('\\', "/"), &name);
            }
            text
        };
        (read(&self.top, "submodule.lib.url"), read(&self.top.join(self.path), "remote.origin.url"))
    }
}

fn check(want_failing: bool) {
    let built_in = common::native(Vec::new());
    let sandbox = Sandbox::new("sheet_submodule_url");
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    let mut sides = std::collections::HashMap::new();
    for (id, remote, url, path) in cases() {
        if !sheet::takes(&id, FAILS, want_failing) {
            continue;
        }
        let (theirs, ours) = sides.entry(path).or_insert_with(|| {
            let depth = path.matches('/').count();
            // (two folders of the same length of name, so that no address differs by it)
            (side(&sandbox, &format!("theirs{depth}"), path), side(&sandbox, &format!("ourown{depth}"), path))
        });
        theirs.prepare(&sandbox, remote, url);
        ours.prepare(&sandbox, remote, url);
        let output =
            command().current_dir(&theirs.top).args(["submodule", "sync", "--", path]).output().expect("git sync");
        let code = output.status.code().expect("an exit code");
        let want = theirs.addresses();
        let location = built_in.open(&ours.top).unwrap();
        let result = built_in.sync_submodule_url(&location, path);
        let got = ours.addresses();
        let cell = |text: &str| shown(text.as_bytes());
        let said = format!("exit {code}, {}, {}", cell(&want.0), cell(&want.1));
        let remote_cell = if remote.is_empty() { "(no remote)".to_string() } else { cell(remote) };
        lines.push(format!("| {id} | {remote_cell} | {} | `{path}` | {said} |", cell(url)));
        if result.is_ok() != (code == 0) || got != want {
            let error = result.err().map(|error| format!(" ({error:#})")).unwrap_or_default();
            differences.push(format!(
                "{id}: remote {remote:?}, url {url:?}: Git {said}\n    built in {}, {}{error}",
                cell(&got.0),
                cell(&got.1)
            ));
        }
    }
    sheet::record("submodule-url", &lines);
    sheet::verdict(differences);
}

#[test]
fn a_relative_address_becomes_what_git_makes_of_it() {
    check(false);
}

/// Remotes and addresses put together by chance from the pieces that count: separators, colons, dots and names.
#[test]
fn generated_addresses_become_what_git_makes_of_them() {
    const FRONTS: &[&str] =
        &["https://h.example/", "ssh://u@h:22/", "h:", "h:/", "/", "", "./", "../", "../../", "[::1]:"];
    const NAMES: &[&str] = &["a", "b.git", "..", ".", "", "c:d", ".h", "b"];
    const STEPS: &[&str] = &["./", "../", "../", "/"];
    const ENDS: &[&str] = &["x", "x/", "x//", "", "/", "..", ".", ".x/y", "x/../y", "a:b"];
    let mut state = 20261223_u64;
    let mut below = |limit: usize| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 33) as usize % limit
    };
    let built_in = common::native(Vec::new());
    let sandbox = Sandbox::new("generated_submodule_url");
    let (theirs, ours) = (side(&sandbox, "theirs", "sub"), side(&sandbox, "ourown", "sub"));
    let (mut differences, mut refused) = (Vec::new(), 0);
    for _ in 0..200 {
        let names: Vec<&str> = (0..below(4)).map(|_| NAMES[below(NAMES.len())]).collect();
        let end = ["", "", "/", "//"][below(4)];
        let remote = format!("{}{}{end}", FRONTS[below(FRONTS.len())], names.join("/"));
        let steps: String = (0..below(6)).map(|_| STEPS[below(STEPS.len())]).collect();
        let url = format!("{}{steps}{}", ["./", "../"][below(2)], ENDS[below(ENDS.len())]);
        theirs.prepare(&sandbox, &remote, &url);
        ours.prepare(&sandbox, &remote, &url);
        let output =
            command().current_dir(&theirs.top).args(["submodule", "sync", "--", "sub"]).output().expect("git sync");
        let location = built_in.open(&ours.top).unwrap();
        let result = built_in.sync_submodule_url(&location, "sub");
        refused += usize::from(!output.status.success());
        let (want, got) = (theirs.addresses(), ours.addresses());
        let said = String::from_utf8_lossy(&output.stderr);
        let same_words = result.as_ref().err().is_none_or(|error| error.to_string().contains(said.trim()));
        if result.is_ok() != output.status.success() || got != want || !same_words {
            differences.push(format!("{remote:?} + {url:?}: Git {want:?} {said}, built in {got:?} {:?}", result.err()));
        }
    }
    sheet::verdict(differences);
    assert!((5..100).contains(&refused), "{refused} of 200 refused: the generator no longer reaches both kinds");
}
