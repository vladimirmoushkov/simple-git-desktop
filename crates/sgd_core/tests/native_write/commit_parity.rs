//! Task 6: commit creation parity (tree, parents, identity, encoding, message cleanup) and the hooks Git runs that
//! libgit2 does not.

use super::*;
use git2::{Oid, Repository, Signature, Time};
use std::path::Path;

fn signature(time: i64) -> (Signature<'static>, Signature<'static>) {
    let when = Time::new(time, 0);
    (Signature::new(AUTHOR.0, AUTHOR.1, &when).unwrap(), Signature::new(COMMITTER.0, COMMITTER.1, &when).unwrap())
}

/// PROTOTYPE: a commit of the index on top of HEAD, updating HEAD with libgit2's own first-parent check.
fn native_commit(dir: &Path, message: &str, time: i64) -> Result<Oid, git2::Error> {
    let repo = Repository::open(dir)?;
    let (author, committer) = signature(time);
    let tree = repo.find_tree(repo.index()?.write_tree()?)?;
    let parent = repo.head()?.peel_to_commit()?;
    repo.commit(Some("HEAD"), &author, &committer, message, &tree, &[&parent])
}

/// PROTOTYPE: the message libgit2 has to be given for each of Git's cleanup modes (`-m`, no editor).
fn prepare_message(raw: &str, cleanup: &str) -> Result<String, String> {
    let complete = |s: &str| if s.is_empty() || s.ends_with('\n') { s.to_string() } else { format!("{s}\n") };
    match cleanup {
        "verbatim" => Ok(complete(raw)),
        // With -m there is no editor: `scissors` and the default behave like `whitespace`.
        "whitespace" | "scissors" | "default" => git2::message_prettify(complete(raw), None).map_err(|e| describe(&e)),
        "strip" => git2::message_prettify(complete(raw), Some(b'#')).map_err(|e| describe(&e)),
        other => Err(format!("cleanup mode {other} has no native equivalent")),
    }
}

const MESSAGES: &[(&str, &str)] = &[
    ("plain", "subject"),
    ("plain newline", "subject\n"),
    (
        "trailing spaces and blank runs",
        "  subject with trailing spaces   \n\n\nbody line   \n\n\n\nsecond paragraph\n\n\n",
    ),
    ("leading blank lines", "\n\n\nleading blank lines\n"),
    ("comment lines", "# a comment line\nsubject\n#another\nbody\n"),
    ("crlf", "crlf subject\r\nline two\r\n"),
    ("tabs", "tabs\t\n\tindented body\t\n"),
    ("unicode", "unicode \u{fc}n\u{ef}code \u{2713}\n\nbody \u{4e2d}\u{6587}\n"),
    ("only blank", "   \n\n"),
    ("empty", ""),
    ("scissors line", "subject\n\n# ------------------------ >8 ------------------------\nbelow\n"),
];

/// Commit ids must be identical: the id covers tree, parents, author, committer and the exact message bytes.
fn cleanup_case(cleanup: &str) {
    let sb = Sandbox::new(&format!("cleanup_{cleanup}"));
    let pair = Pair::new(&sb);
    let mut notes = Vec::new();
    let mut mismatches = Vec::new();
    for (i, (name, message)) in MESSAGES.iter().enumerate() {
        let time = T0 + 300 + i as i64;
        let flag = format!("--cleanup={cleanup}");
        let mut args = vec!["commit", "-q", "--allow-empty", "-m", message];
        if cleanup != "default" {
            args.push(&flag);
        }
        let git = git_dated(&pair.git, time, &args);
        let prepared = prepare_message(message, cleanup);
        if !git.ok() {
            // Git refused (an empty message): the app has to refuse too, before calling libgit2.
            let empty = prepared.as_ref().map(|m| m.trim().is_empty()).unwrap_or(true);
            notes.push(format!(
                "{name}: git refuses ({}); native message empty after cleanup = {empty}",
                git.stderr.trim().lines().next().unwrap_or("")
            ));
            assert!(empty, "{cleanup}/{name}: git refused but the prepared message is not empty");
            continue;
        }
        let prepared = match prepared {
            Ok(p) => p,
            Err(e) => {
                notes.push(format!("{name}: {e}"));
                continue;
            }
        };
        native_commit(&pair.native, &prepared, time).unwrap();
        let (g, n) = (head_id(&pair.git), head_id(&pair.native));
        if g != n {
            let gm = git_ok(&pair.git, &["cat-file", "commit", "HEAD"]);
            let nm = git_ok(&pair.native, &["cat-file", "commit", "HEAD"]);
            mismatches.push(format!("{name}: git {gm:?} / libgit2 {nm:?}"));
            // re-align the histories so the next case is comparable
            git_ok(&pair.native, &["reset", "-q", "--hard", &g]);
            let _ = n;
        }
    }
    evidence(
        "commit-parity",
        format!("cleanup={cleanup}: {} cases; notes {:?}; MISMATCHES {:?}", MESSAGES.len(), notes, mismatches),
    );
    assert!(mismatches.is_empty(), "cleanup={cleanup}: {mismatches:?}");
}

#[test]
fn message_cleanup_whitespace_matches_git() {
    cleanup_case("whitespace");
}

#[test]
fn message_cleanup_strip_matches_git() {
    cleanup_case("strip");
}

#[test]
fn message_cleanup_verbatim_matches_git() {
    cleanup_case("verbatim");
}

#[test]
fn message_cleanup_default_matches_git() {
    cleanup_case("default");
}

#[test]
fn message_cleanup_scissors_without_an_editor_matches_git() {
    cleanup_case("scissors");
}

/// `scissors` only truncates a message that is edited: with `-m` (the app has no editor) it equals `whitespace`.
#[test]
fn message_cleanup_scissors_keeps_text_below_the_scissors_line_without_an_editor() {
    let sb = Sandbox::new("cleanup_scissors");
    let pair = Pair::new(&sb);
    let message = "subject\n\n# ------------------------ >8 ------------------------\nkept\n";
    git_dated_ok(&pair.git, T0 + 300, &["commit", "-q", "--allow-empty", "--cleanup=scissors", "-m", message]);
    let body = git_ok(&pair.git, &["log", "-1", "--format=%B"]);
    evidence(
        "commit-parity",
        format!("scissors with -m: git keeps {:?} (no editor, so no truncation)", body.trim_end()),
    );
    assert!(body.contains("kept"));
}

/// `commit.cleanup` in the configuration changes the default for `-m` too: the app must read it.
#[test]
fn commit_cleanup_config_changes_the_default() {
    let sb = Sandbox::new("cleanup_config");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["config", "commit.cleanup", "strip"]);
    let message = "subject\n# comment\nbody\n";
    git_dated_ok(&pair.git, T0 + 300, &["commit", "-q", "--allow-empty", "-m", message]);
    let configured = Repository::open(&pair.git).unwrap().config().unwrap().get_string("commit.cleanup").unwrap();
    assert_eq!(configured, "strip");
    native_commit(&pair.native, &prepare_message(message, &configured).unwrap(), T0 + 300).unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native));
    evidence(
        "commit-parity",
        "commit.cleanup=strip is honoured by -m; reading the key and mapping it reproduces Git's commit id",
    );
}

#[test]
fn parents_and_merge_commits_match_git() {
    let sb = Sandbox::new("parents");
    let pair = Pair::new(&sb);
    let a = ref_id(&pair.git, "main").unwrap();
    let b = ref_id(&pair.git, "other").unwrap();
    let c = git_ok(&pair.git, &["rev-parse", "main~1"]).trim().to_string();
    let tree = git_ok(&pair.git, &["rev-parse", "main^{tree}"]).trim().to_string();
    let git_id =
        git_dated_ok(&pair.git, T0 + 300, &["commit-tree", &tree, "-p", &a, "-p", &b, "-p", &c, "-m", "octopus"]);
    let repo = Repository::open(&pair.native).unwrap();
    let (author, committer) = signature(T0 + 300);
    let parents: Vec<git2::Commit> =
        [&a, &b, &c].iter().map(|id| repo.find_commit(Oid::from_str(id).unwrap()).unwrap()).collect();
    let refs: Vec<&git2::Commit> = parents.iter().collect();
    let native_id = repo
        .commit(None, &author, &committer, "octopus\n", &repo.find_tree(Oid::from_str(&tree).unwrap()).unwrap(), &refs)
        .unwrap();
    assert_eq!(git_id.trim(), native_id.to_string(), "parent order or encoding of a three-parent commit differs");
}

// ------------------------------------------------------------- identity

/// Git takes the identity from `GIT_AUTHOR_*`, `author.name`/`committer.name` and `user.*`; libgit2's
/// `Repository::signature` reads `user.name` and `user.email` only. The app must resolve the identity itself.
#[test]
fn identity_resolution_differs() {
    let sb = Sandbox::new("identity");
    let pair = Pair::new(&sb);
    git_ok(&pair.native, &["config", "author.name", "Configured Author"]);
    git_ok(&pair.native, &["config", "author.email", "configured@example.com"]);
    git_ok(&pair.native, &["config", "committer.name", "Configured Committer"]);
    git_ok(&pair.native, &["config", "committer.email", "configured-c@example.com"]);
    git_ok(&pair.native, &["commit", "-q", "--allow-empty", "-m", "by config"]);
    let by_git = git_ok(&pair.native, &["log", "-1", "--format=%an <%ae> / %cn <%ce>"]);
    let repo = Repository::open(&pair.native).unwrap();
    let sig = repo.signature().unwrap();
    evidence(
        "commit-parity",
        format!(
            "identity: git used {:?}; Repository::signature gives {} <{}>",
            by_git.trim(),
            sig.name().unwrap(),
            sig.email().unwrap()
        ),
    );
    assert!(by_git.contains("Configured Author"));
    assert_eq!(sig.name().ok(), Some("Fixture Committer"), "libgit2 ignores author.* and committer.* keys");

    // Without any identity both refuse; with user.useConfigOnly and no config, Git refuses where it would guess.
    let sb2 = Sandbox::new("identity2");
    let dir = sb2.init("r");
    git_ok(&dir, &["config", "user.name", ""]);
    let git = git_try_env(
        &dir,
        &[("GIT_CONFIG_GLOBAL", "NUL"), ("GIT_CONFIG_NOSYSTEM", "1")],
        &["commit", "-q", "--allow-empty", "-m", "x"],
    );
    evidence("commit-parity", format!("no identity: git -> {}", git.text().lines().next().unwrap_or("")));
    assert!(!git.ok());
}

// ------------------------------------------------------------- encoding

/// `i18n.commitEncoding`: Git writes an `encoding` header and re-encodes the message. `Repository::commit` has no
/// encoding parameter, but a raw commit object written through the object database reproduces Git's id.
#[test]
fn commit_encoding_needs_a_raw_commit_object() {
    let sb = Sandbox::new("encoding");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["config", "i18n.commitEncoding", "ISO-8859-1"]);
    let message = "caf\u{e9} au lait";
    git_dated_ok(&pair.git, T0 + 300, &["commit", "-q", "--allow-empty", "-m", message]);
    let raw_git = {
        let out = std::process::Command::new(crate::common::git_executable())
            .current_dir(&pair.git)
            .args(["cat-file", "commit", "HEAD"])
            .output()
            .unwrap();
        out.stdout
    };
    assert!(raw_git.windows(20).any(|w| w == b"encoding ISO-8859-1\n"), "Git writes an encoding header");
    // Git does not transcode: the (UTF-8) message bytes are stored as given, under a header that claims Latin-1.
    assert!(raw_git.windows(2).any(|w| w == [0xC3, 0xA9]), "the message bytes are stored unchanged");

    // libgit2 through Repository::commit: UTF-8 bytes, no header: a different commit.
    git_ok(&pair.native, &["config", "i18n.commitEncoding", "ISO-8859-1"]);
    let plain = native_commit(&pair.native, &format!("{message}\n"), T0 + 300).unwrap();
    assert_ne!(plain.to_string(), head_id(&pair.git), "Repository::commit cannot express a non-UTF-8 encoding");
    git_ok(&pair.native, &["reset", "-q", "--hard", "HEAD~1"]);

    // A raw commit object: the same id as Git's.
    let repo = Repository::open(&pair.native).unwrap();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    let mut buffer: Vec<u8> = Vec::new();
    buffer.extend_from_slice(format!("tree {}\nparent {}\n", head.tree_id(), head.id()).as_bytes());
    buffer.extend_from_slice(format!("author {} <{}> {} +0000\n", AUTHOR.0, AUTHOR.1, T0 + 300).as_bytes());
    buffer.extend_from_slice(format!("committer {} <{}> {} +0000\n", COMMITTER.0, COMMITTER.1, T0 + 300).as_bytes());
    buffer.extend_from_slice(b"encoding ISO-8859-1\n\n");
    buffer.extend_from_slice(message.as_bytes());
    buffer.push(b'\n');
    let id = repo.odb().unwrap().write(git2::ObjectType::Commit, &buffer).unwrap();
    evidence("commit-parity", format!("encoding: raw commit object id {id} vs git {}", head_id(&pair.git)));
    assert_eq!(id.to_string(), head_id(&pair.git));
}

/// PROTOTYPE: settings that change what Git would do on commit and that libgit2 ignores. The app must report each
/// one before writing (never skip it silently).
pub fn unsupported_commit_settings(repo: &Repository) -> Vec<String> {
    let config = repo.config().unwrap();
    let mut found = Vec::new();
    if config.get_bool("commit.gpgsign").unwrap_or(false) {
        found.push("commit.gpgsign (signing is not performed by libgit2)".to_string());
    }
    if let Ok(encoding) = config.get_string("i18n.commitencoding")
        && !encoding.eq_ignore_ascii_case("utf-8")
        && !encoding.eq_ignore_ascii_case("utf8")
    {
        found.push(format!("i18n.commitEncoding={encoding}"));
    }
    if let Ok(cleanup) = config.get_string("commit.cleanup")
        && cleanup == "scissors"
    {
        found.push("commit.cleanup=scissors".to_string());
    }
    if let Some(setting) = comment_setting(&config)
        && let Err(reason) = comment_char_of(&setting)
    {
        found.push(format!("core.commentChar/commentString={setting:?} ({reason})"));
    }
    found
}

/// `core.commentString` (Git 2.45 and later) wins over `core.commentChar`.
fn comment_setting(config: &git2::Config) -> Option<String> {
    config.get_string("core.commentstring").or_else(|_| config.get_string("core.commentchar")).ok()
}

/// The one byte libgit2's `message_prettify` can strip lines by. `auto` (Git picks a character that the message
/// does not start a line with) and multi-character strings have no equivalent.
fn comment_char_of(setting: &str) -> Result<u8, &'static str> {
    match setting.as_bytes() {
        [byte] if byte.is_ascii() && !byte.is_ascii_whitespace() => Ok(*byte),
        _ if setting == "auto" => Err("auto cannot be reproduced"),
        _ => Err("only a single ASCII character can be reproduced"),
    }
}

/// The comment character for `--cleanup=strip`: `#` unless configured otherwise.
pub fn comment_char(repo: &Repository) -> Result<u8, String> {
    let config = repo.config().map_err(|e| describe(&e))?;
    match comment_setting(&config) {
        None => Ok(b'#'),
        Some(setting) => comment_char_of(&setting).map_err(|r| format!("{setting:?}: {r}")),
    }
}

#[test]
fn comment_char_is_read_from_the_configuration_and_unsupported_forms_are_reported() {
    let sb = Sandbox::new("comment_char");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.commentChar", ";"]);
    });
    let message = "subject\n; a comment line\n# not a comment here\nbody\n";
    git_dated_ok(&pair.git, T0 + 300, &["commit", "-q", "--allow-empty", "--cleanup=strip", "-m", message]);
    let repo = Repository::open(&pair.native).unwrap();
    assert_eq!(comment_char(&repo).unwrap(), b';');
    assert!(unsupported_commit_settings(&repo).is_empty(), "a single character is supported");
    let prepared = git2::message_prettify(message, Some(comment_char(&repo).unwrap())).unwrap();
    native_commit(&pair.native, &prepared, T0 + 300).unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native), "stripping with the configured comment character");
    // with the hard-coded `#` the ids would differ: the old behaviour was wrong for this configuration
    let wrong = git2::message_prettify(message, Some(b'#')).unwrap();
    assert_ne!(wrong, prepared);
    // forms that cannot be reproduced are reported, not ignored
    for (key, value) in [("core.commentChar", "auto"), ("core.commentString", "//")] {
        git_ok(&pair.native, &["config", key, value]);
        let repo = Repository::open(&pair.native).unwrap();
        let found = unsupported_commit_settings(&repo);
        assert!(found.iter().any(|f| f.contains("core.commentChar/commentString")), "{key}={value}: {found:?}");
        assert!(comment_char(&repo).is_err());
    }
    evidence("commit-parity", "core.commentChar is honoured by strip; auto and multi-character strings are reported");
}

#[test]
fn signing_is_not_done_by_libgit2_and_must_be_reported() {
    let sb = Sandbox::new("gpgsign");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "commit.gpgsign", "true"]);
        git_ok(d, &["config", "gpg.program", "definitely-not-a-gpg-program"]);
    });
    let git = git_dated(&pair.git, T0 + 300, &["commit", "-q", "--allow-empty", "-m", "signed?"]);
    let before = head_id(&pair.native);
    let native = native_commit(&pair.native, "signed?\n", T0 + 300);
    let raw = git_ok(&pair.native, &["cat-file", "commit", "HEAD"]);
    evidence(
        "commit-parity",
        format!(
            "commit.gpgsign=true: git -> {}; libgit2 commit succeeded unsigned: {} (gpgsig header present: {})",
            git.text().lines().last().unwrap_or(""),
            native.is_ok(),
            raw.contains("gpgsig")
        ),
    );
    assert!(!git.ok(), "Git must fail when signing fails");
    assert!(native.is_ok() && !raw.contains("gpgsig"), "libgit2 silently creates an unsigned commit");
    assert_ne!(head_id(&pair.native), before);
    let repo = Repository::open(&pair.native).unwrap();
    assert!(!unsupported_commit_settings(&repo).is_empty(), "the guard must see commit.gpgsign");
}

// ---------------------------------------------------------------- hooks

const HOOKS: &[&str] = &[
    "applypatch-msg",
    "pre-applypatch",
    "post-applypatch",
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-push",
    "pre-receive",
    "update",
    "proc-receive",
    "post-receive",
    "post-update",
    "reference-transaction",
    "push-to-checkout",
    "pre-auto-gc",
    "post-rewrite",
    "sendemail-validate",
    "post-index-change",
];

fn forward(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn install_hooks(dir: &Path, hooks_dir: &Path, log: &Path) {
    std::fs::create_dir_all(hooks_dir).unwrap();
    for name in HOOKS {
        let script = format!("#!/bin/sh\necho \"{name}\" >> \"{}\"\ncat > /dev/null 2>&1\nexit 0\n", forward(log));
        let path = hooks_dir.join(name);
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let _ = dir;
}

fn fired(log: &Path) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for line in std::fs::read_to_string(log).unwrap_or_default().lines() {
        if !seen.iter().any(|s| s == line) {
            seen.push(line.to_string());
        }
    }
    let _ = std::fs::remove_file(log);
    seen
}

/// PROTOTYPE: the hooks that would run for this repository: executable (Unix) or present (Windows) files named as a
/// hook in `core.hooksPath` or `<common dir>/hooks`; `.sample` files never run.
pub fn active_hooks(repo: &Repository) -> Vec<String> {
    let config = repo.config().unwrap();
    let dir = match config.get_path("core.hooksPath") {
        Ok(path) if path.is_absolute() => path,
        Ok(path) => repo.workdir().unwrap_or(repo.path()).join(path),
        Err(_) => repo.commondir().join("hooks"),
    };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| HOOKS.contains(&name.as_str()) || name == "fsmonitor-watchman")
        .collect();
    found.sort();
    found
}

#[test]
fn hooks_git_runs_and_libgit2_never_runs() {
    let sb = Sandbox::new("hooks");
    let pair = Pair::new(&sb);
    let log_git = sb.path(&["hook-git.log"]);
    let log_native = sb.path(&["hook-native.log"]);
    // a side branch for merge and cherry-pick, built before the hooks exist
    pair.both(|d| {
        git_dated_ok(d, T0 + 250, &["checkout", "-q", "-b", "side", "main~1"]);
        write(d, "side.txt", "side\n");
        git_dated_ok(d, T0 + 250, &["add", "side.txt"]);
        git_dated_ok(d, T0 + 250, &["commit", "-q", "-m", "side"]);
        git_dated_ok(d, T0 + 250, &["checkout", "-q", "main"]);
    });
    install_hooks(&pair.git, &git_dir(&pair.git).join("hooks"), &log_git);
    install_hooks(&pair.native, &git_dir(&pair.native).join("hooks"), &log_native);
    assert_eq!(
        active_hooks(&Repository::open(&pair.native).unwrap()).len(),
        HOOKS.len(),
        "the guard must see every installed hook"
    );

    let mut matrix: Vec<(String, Vec<String>)> = Vec::new();
    let mut run = |name: &str, args: &[&str]| {
        let out = git_dated(&pair.git, T0 + 400 + matrix.len() as i64, args);
        assert!(out.ok(), "{name}: git {args:?} failed: {}", out.text());
        let hooks = fired(&log_git);
        evidence("hooks", format!("git {name}: runs {hooks:?}"));
        matrix.push((name.to_string(), hooks));
    };
    write(&pair.git, "h.txt", "h\n");
    run("add", &["add", "h.txt"]);
    run("commit -m", &["commit", "-q", "-m", "hook commit"]);
    run("commit --amend", &["commit", "-q", "--amend", "-m", "hook commit amended"]);
    run("branch <name>", &["branch", "feature", "other"]);
    run("switch <branch>", &["switch", "-q", "other"]);
    run("switch back", &["switch", "-q", "main"]);
    run("merge --no-ff (clean)", &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
    run("reset --hard HEAD~1", &["reset", "-q", "--hard", "HEAD~1"]);
    run("cherry-pick", &["cherry-pick", "side"]);
    run("tag <name>", &["tag", "v1"]);
    run("branch -D", &["branch", "-D", "feature"]);

    // The same kinds of writes with libgit2: no hook runs, whatever is installed.
    let repo = Repository::open(&pair.native).unwrap();
    write(&pair.native, "h.txt", "h\n");
    super::index_ops::native_stage(&pair.native, "h.txt").unwrap();
    native_commit(&pair.native, "hook commit\n", T0 + 500).unwrap();
    let other = repo.find_reference("refs/heads/other").unwrap().peel_to_commit().unwrap();
    repo.branch("feature", &other, false).unwrap();
    let mut options = git2::build::CheckoutBuilder::new();
    options.safe();
    repo.checkout_tree(other.as_object(), Some(&mut options)).unwrap();
    repo.set_head("refs/heads/other").unwrap();
    let head = repo.find_reference("refs/heads/main").unwrap().peel_to_commit().unwrap();
    repo.reset(head.parent(0).unwrap().as_object(), git2::ResetType::Hard, None).ok();
    repo.find_branch("feature", git2::BranchType::Local).unwrap().delete().unwrap();
    let native_fired = fired(&log_native);
    evidence(
        "hooks",
        format!(
            "libgit2: add, commit, branch, switch, reset, branch delete with all hooks installed: runs {native_fired:?}"
        ),
    );
    assert!(native_fired.is_empty(), "libgit2 ran a hook: {native_fired:?}");

    // The guard must have predicted everything that ran.
    let predicted = active_hooks(&Repository::open(&pair.git).unwrap());
    let all: std::collections::BTreeSet<&String> = matrix.iter().flat_map(|(_, h)| h.iter()).collect();
    for hook in &all {
        assert!(predicted.contains(hook), "{hook} ran but the scan does not list it");
    }
    let summary: Vec<String> = matrix.iter().map(|(op, hooks)| format!("{op}: {}", hooks.join(", "))).collect();
    evidence("hooks", format!("MATRIX (git operation: hooks it ran) | {}", summary.join(" | ")));
    let never: Vec<&&str> = HOOKS.iter().filter(|h| !all.iter().any(|a| a.as_str() == **h)).collect();
    evidence(
        "hooks",
        format!("hooks not triggered by any local write above (server, mail, push and gc side): {never:?}"),
    );
    assert!(matrix.iter().any(|(_, h)| h.iter().any(|x| x == "pre-commit")));
    assert!(matrix.iter().any(|(_, h)| h.iter().any(|x| x == "post-checkout")));
}

#[test]
fn hooks_path_config_is_followed_by_the_scan() {
    let sb = Sandbox::new("hooks_path");
    let pair = Pair::new(&sb);
    let custom = sb.path(&["shared-hooks"]);
    let log = sb.path(&["shared.log"]);
    install_hooks(&pair.git, &custom, &log);
    git_ok(&pair.git, &["config", "core.hooksPath", &forward(&custom)]);
    git_dated_ok(&pair.git, T0 + 300, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let ran = fired(&log);
    let scanned = active_hooks(&Repository::open(&pair.git).unwrap());
    evidence(
        "hooks",
        format!("core.hooksPath: git ran {ran:?}; the scan lists {} hooks from that folder", scanned.len()),
    );
    assert!(ran.contains(&"pre-commit".to_string()));
    assert!(ran.iter().all(|h| scanned.contains(h)));
    // .sample files do not count
    let sb2 = Sandbox::new("hooks_none");
    let plain = Pair::new(&sb2);
    std::fs::create_dir_all(git_dir(&plain.git).join("hooks")).unwrap();
    std::fs::write(git_dir(&plain.git).join("hooks/pre-commit.sample"), "#!/bin/sh\n").unwrap();
    assert!(active_hooks(&Repository::open(&plain.git).unwrap()).is_empty());
}
