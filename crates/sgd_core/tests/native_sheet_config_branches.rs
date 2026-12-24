//! artifacts/nogit/design/behaviour-config.md, the lines about a branch that is deleted or renamed: what Git leaves of
//! the settings. The case's id is the line's.

mod common;
mod sheet;

use common::{Sandbox, command, run};
use sgd_core::Cancel;
use sgd_core::native_write::{delete_branch, rename_branch};
use sheet::shown;

/// Ids that differ from Git today.
const DELETE_FAILS: &[&str] = &[];
const RENAME_FAILS: &[&str] = &[];

/// (id, what follows the repository's own settings) for a branch `topic` that is deleted or renamed.
const BRANCHES: &[(&str, &str)] = &[
    ("b01", "[branch \"topic\"]\n\tremote = origin\n\tmerge = refs/heads/topic\n"),
    ("b02", "[branch \"topic\"] # said\n\tremote = origin\n"),
    ("b03", "# about topic\n[branch \"topic\"]\n\tremote = origin\n"),
    ("b04", "[branch \"topic\"]\n\tremote = origin\n# about other\n[other]\n\tx = 1\n"),
    ("b05", "[branch \"topic\"]\n\tremote = origin\n\t# inside\n\n[other]\n\tx = 1\n"),
    ("b06", "[branch \"topic\"]\n\tremote = a\n[other]\n\tx = 1\n[branch \"topic\"]\n\tmerge = b\n"),
    ("b07", "[branch.topic]\n\tremote = origin\n"),
    ("b08", "[Branch \"topic\"]\n\tremote = origin\n"),
    ("b09", "[branch \"Topic\"]\n\tremote = origin\n"),
    ("b10", "[branch \"topic\"] remote = origin\n[other]\n\tx = 1\n"),
    ("b11", "[branch \"topic\"]\n\tdescription = a\\\nb\n[other]\n\tx = 1\n"),
    ("b12", "[branch \"topic\"]\r\n\tremote = origin\r\n[other]\r\n\tx = 1\r\n"),
    ("b13", "[branch \"topic\"]\n\tremote = origin"),
    ("b14", "[branch \"topic\"]\n"),
    ("b15", "[branch \"topic\"]"),
    ("b16", "[branch \"topic.x\"]\n\tremote = origin\n"),
    ("b17", "[branch \"topic\"]\n\tremote = o\n[branch \"new\"]\n\tremote = p\n"),
    ("b18", "[branch  \"topic\"]\n\tremote = origin\n"),
    ("b19", "[branch \"to\\pic\"]\n\tremote = origin\n"),
    ("b20", "[other]\n\tx = 1\n\n[branch \"topic\"]\n\tremote = origin\n\n\n"),
    ("b21", "[branch \"topic\"]\n\tremote = origin\n\n# at the end\n"),
    ("b22", "[branch \"topic\"]\n\tremote = origin\n[branch \"topic\"]\n\tremote = again\n"),
    ("b23", "[branch \"topic/sub\"]\n\tremote = origin\n"),
    ("b24", "[branch.Topic]\n\tremote = origin\n"),
];

fn over_branches(rename: bool, failing: &[&str], want_failing: bool) {
    let built_in = common::native(Vec::new());
    let sandbox = Sandbox::new("sheet_config_branch");
    let (mut lines, mut differences) = (Vec::new(), Vec::new());
    for (id, shape) in BRANCHES {
        let id = format!("{}{}", if rename { "r" } else { "x" }, &id[1..]);
        if !sheet::takes(&id, failing, want_failing) {
            continue;
        }
        let mut after = Vec::new();
        let (mut code, mut got) = (0, String::new());
        let mut plain = 0;
        for side in ["theirs", "ours"] {
            let repository = sandbox.init(&format!("{side}-{id}"));
            sandbox.write(&repository, "a.txt", "a\n");
            sandbox.commit(&repository, "one");
            run(&repository, &["branch", "topic"]);
            let file = repository.join(".git/config");
            let base = std::fs::read(&file).unwrap();
            plain = base.len();
            std::fs::write(&file, [base.as_slice(), shape.as_bytes()].concat()).unwrap();
            if side == "theirs" {
                let arguments: &[&str] =
                    if rename { &["branch", "-m", "topic", "new"] } else { &["branch", "-D", "topic"] };
                let output = command().current_dir(&repository).args(arguments).output().expect("git branch");
                code = output.status.code().expect("an exit code");
            } else {
                let location = built_in.open(&repository).unwrap();
                let result = if rename {
                    rename_branch(&built_in, &location, "topic", "new", &Cancel::new())
                } else {
                    delete_branch(&built_in, &location, "topic", true, &Cancel::new()).map(drop)
                };
                got = match result {
                    Ok(()) => "done".to_string(),
                    Err(error) => format!("error: {error:#}"),
                };
            }
            after.push(std::fs::read(&file).unwrap());
        }
        let tail = |bytes: &[u8]| shown(&bytes[plain.min(bytes.len())..]);
        lines.push(format!("| {id} | {} | exit {code}, {} |", shown(shape.as_bytes()), tail(&after[0])));
        if (code == 0) != (got == "done") || after[0] != after[1] {
            differences.push(format!(
                "{id}: Git exit {code}, {}\n    built in {got}, {}",
                tail(&after[0]),
                tail(&after[1])
            ));
        }
    }
    sheet::record(if rename { "config-rename" } else { "config-delete" }, &lines);
    sheet::verdict(differences);
}

#[test]
fn deleting_a_branch_leaves_the_settings_git_leaves() {
    over_branches(false, DELETE_FAILS, false);
}

#[test]
fn renaming_a_branch_leaves_the_settings_git_leaves() {
    over_branches(true, RENAME_FAILS, false);
}
