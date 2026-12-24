//! What the built-in engine declines (answers `Unsupported`) for inputs a user can bring to the app, read by read. A probe,
//! not a check: `cargo test -p sgd_core --test native_declines_probe -- --ignored --nocapture` prints one `DECLINE|case|read|answer`
//! line per cell (`ok` or the first words of the `Unsupported` message). It writes only in disposable repositories.

#[path = "common/mod.rs"]
mod common;
#[path = "native_local_writes/support.rs"]
mod support;

use sgd_core::{Cancel, DiffKind, DiffRequest, Git, RepositoryLocation, unsupported};
use std::path::Path;
use support::*;

fn base(sb: &Sandbox, name: &str, extra_init: &[&str]) -> std::path::PathBuf {
    let dir = sb.path(name);
    std::fs::create_dir_all(&dir).unwrap();
    let mut init = vec!["init", "-q", "--initial-branch=main"];
    init.extend_from_slice(extra_init);
    git_ok(&dir, &init);
    git_ok(&dir, &["config", "user.name", COMMITTER.0]);
    git_ok(&dir, &["config", "user.email", COMMITTER.1]);
    git_ok(&dir, &["config", "core.autocrlf", "false"]);
    write(&dir, "f.txt", "one\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0, &["commit", "-q", "-m", "first"]);
    write(&dir, "f.txt", "two\n");
    git_ok(&dir, &["add", "."]);
    git_dated_ok(&dir, T0 + 60, &["commit", "-q", "-m", "second"]);
    write(&dir, "f.txt", "three\n");
    git_ok(&dir, &["stash", "push", "-q", "-m", "stashed"]);
    dir
}

fn answer<T>(result: anyhow::Result<T>) -> String {
    match result {
        Ok(_) => "ok".to_string(),
        Err(error) => match unsupported(&error) {
            Some(u) => format!("UNSUPPORTED {}", u.requirement.chars().take(70).collect::<String>()),
            None => format!("error {}", format!("{error:#}").chars().take(60).collect::<String>()),
        },
    }
}

fn reads(case: &str, dir: &Path) {
    let git: Git = native();
    let location: RepositoryLocation = match git.open(dir) {
        Ok(location) => location,
        Err(error) => {
            println!("DECLINE|{case}|open|{}", answer::<()>(Err(error)));
            return;
        }
    };
    let tip = git2::Repository::open(dir).ok().and_then(|r| r.head().ok()?.target()).map(|id| id.to_string());
    let Some(tip) = tip else {
        println!("DECLINE|{case}|(libgit2 cannot read HEAD)|n/a");
        return;
    };
    let say = |read: &str, text: String| println!("DECLINE|{case}|{read}|{text}");
    say("history_page", answer(git.history_page(&location, &tip, 0, 50)));
    say("commit_files", answer(git.commit_files(&location, &tip, None)));
    let request = DiffRequest {
        directory: dir.to_path_buf(),
        path: "f.txt".into(),
        old_path: None,
        kind: DiffKind::Commit,
        commit: Some(tip.clone()),
        parent: None,
        ignore_whitespace: false,
        full_context: false,
    };
    say("patch_of_commit", answer(git.patch(&location, &request)));
    say("count_commits", answer(git.count_commits(&location, &tip)));
    say("pending_tip", answer(git.read_pending_tip(&location, &tip, true, &Cancel::new())));
    say("sync_tips", answer(git.read_sync_tips(&location)));
    say("branch_tips", answer(git.list_branch_tips(&location)));
    say("stash_list", answer(git.stashes(&location)));
}

#[test]
#[ignore = "a probe, not a check"]
fn what_the_engine_declines() {
    let sb = Sandbox::new("declines");
    reads("plain", &base(&sb, "plain", &[]));
    // a shallow clone (made by Git, as another tool would)
    let source = base(&sb, "source", &[]);
    let shallow = sb.path("shallow");
    git_ok(
        &sb.path(""),
        &[
            "clone",
            "-q",
            "--depth",
            "1",
            &format!("file://{}", source.display().to_string().replace('\\', "/")),
            &shallow.display().to_string(),
        ],
    );
    reads("shallow", &shallow);
    // grafts
    let grafts = base(&sb, "grafts", &[]);
    let first = git_ok(&grafts, &["rev-list", "--max-parents=0", "HEAD"]).trim().to_string();
    let head = git_ok(&grafts, &["rev-parse", "HEAD"]).trim().to_string();
    write(&grafts, ".git/info/grafts", &format!("{head} {first}\n"));
    reads("grafts", &grafts);
    // a replace ref
    let replaced = base(&sb, "replaced", &[]);
    let first = git_ok(&replaced, &["rev-list", "--max-parents=0", "HEAD"]).trim().to_string();
    let head = git_ok(&replaced, &["rev-parse", "HEAD"]).trim().to_string();
    git_ok(&replaced, &["replace", &first, &head]);
    reads("replace-ref", &replaced);
    // SHA-256 and reftable repositories
    reads("sha256", &base(&sb, "sha256", &["--object-format=sha256"]));
    reads("reftable", &base(&sb, "reftable", &["--ref-format=reftable"]));
    // a commit message in another character set
    let latin = sb.path("latin1");
    std::fs::create_dir_all(&latin).unwrap();
    git_ok(&latin, &["init", "-q", "--initial-branch=main"]);
    git_ok(&latin, &["config", "i18n.commitEncoding", "ISO-8859-1"]);
    git_ok(&latin, &["config", "user.name", COMMITTER.0]);
    git_ok(&latin, &["config", "user.email", COMMITTER.1]);
    write(&latin, "f.txt", "one\n");
    git_ok(&latin, &["add", "."]);
    git_dated_ok(&latin, T0, &["commit", "-q", "-m", "caf\u{e9}"]);
    reads("message-in-latin1", &latin);
    // settings that change what Git shows
    let signature = base(&sb, "signature", &[]);
    git_ok(&signature, &["config", "log.showSignature", "true"]);
    reads("log.showSignature", &signature);
    // an included configuration file that is not there; a remotes folder; a symbolic branch
    let include = base(&sb, "include", &[]);
    git_ok(&include, &["config", "include.path", "missing.cfg"]);
    reads("config-include-missing", &include);
    let remotes = base(&sb, "remotes", &[]);
    write(&remotes, ".git/remotes/origin", "URL: https://example.com/x.git\n");
    reads("remotes-folder", &remotes);
    let symbolic = base(&sb, "symbolic", &[]);
    git_ok(&symbolic, &["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
    reads("symbolic-branch", &symbolic);
}
