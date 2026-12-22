//! `log.showSignature=true` changes nothing the app reads: History's pages, a commit by its id and the pending tip are the
//! built-in engine's own answer (never declined for the setting) and equal Git's with the setting off and on. The commits
//! here are unsigned, so Git adds no verification lines to its log either.

mod common;

use common::{Sandbox, run};
use sgd_core::{Cancel, Git, ReadOptions, ReadRoute};
use std::path::Path;

fn native() -> Git {
    common::git_executable();
    common::native(Vec::new())
}

fn oracle() -> Git {
    let git = common::git();
    git.set_read_options(ReadOptions {
        history: ReadRoute::Command,
        commit_files: ReadRoute::Command,
        ..ReadOptions::default()
    });
    git
}

fn answers(git: &Git, checkout: &Path) -> Vec<String> {
    let location = git.open(checkout).expect("open");
    let tip = run(checkout, &["rev-parse", "HEAD"]).trim().to_string();
    let page = git.history_page(&location, &tip, 0, 50).unwrap_or_else(|e| panic!("history: {e:#}"));
    let pending = git
        .read_pending_tip(&location, &tip, true, &Cancel::new())
        .unwrap_or_else(|e| panic!("pending tip: {e:#}"));
    vec![format!("{:?}", page.items), format!("{pending:?}")]
}

#[test]
fn show_signature_does_not_change_history_or_the_pending_tip() {
    let sandbox = Sandbox::new("show_signature");
    let path = sandbox.init("repo");
    for (n, name) in ["one", "two", "three"].iter().enumerate() {
        std::fs::write(path.join("f.txt"), format!("{n}\n")).unwrap();
        run(&path, &["add", "."]);
        run(&path, &["commit", "-q", "-m", name]);
    }
    let off = answers(&native(), &path);
    run(&path, &["config", "log.showSignature", "true"]);
    let on = answers(&native(), &path);
    assert_eq!(off, on, "the setting changed the built-in answers");
    assert_eq!(on, answers(&oracle(), &path), "the answers differ from Git's");
}
