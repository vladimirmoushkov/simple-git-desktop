//! Task 5: libgit2's reflog entries against Git's for commit, branch create, switch and reset.

use super::*;
use git2::{BranchType, Repository, ResetType, Signature, Time};
use std::collections::BTreeMap;
use std::path::Path;

fn logs(dir: &Path) -> BTreeMap<String, Vec<String>> {
    fn walk(base: &Path, at: &Path, out: &mut BTreeMap<String, Vec<String>>) {
        let Ok(entries) = std::fs::read_dir(at) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let name = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                let lines = std::fs::read_to_string(&path).unwrap().lines().map(str::to_string).collect();
                out.insert(name, lines);
            }
        }
    }
    let base = git_dir(dir).join("logs");
    let mut out = BTreeMap::new();
    walk(&base, &base, &mut out);
    out
}

/// `(old new identity, timestamp, zone, message)`
fn split(line: &str) -> (String, String, String, String) {
    let (head, message) = line.split_once('\t').unwrap_or((line, ""));
    let end = head.rfind('>').map(|i| i + 1).unwrap_or(head.len());
    let tail: Vec<&str> = head[end..].split_whitespace().collect();
    (
        head[..end].to_string(),
        tail.first().unwrap_or(&"").to_string(),
        tail.get(1).unwrap_or(&"").to_string(),
        message.to_string(),
    )
}

/// Compares the two repositories' reflogs entry by entry and returns the differences (as text) in the message,
/// the timestamp and the zone. Ids and identity must match, and so must the set of logs and their lengths.
fn compare(what: &str, pair: &Pair, same_time: bool) -> Vec<String> {
    let (g, n) = (logs(&pair.git), logs(&pair.native));
    assert_eq!(g.keys().collect::<Vec<_>>(), n.keys().collect::<Vec<_>>(), "{what}: different set of reflogs");
    let mut diffs = Vec::new();
    for (name, git_lines) in &g {
        let native_lines = &n[name];
        assert_eq!(
            git_lines.len(),
            native_lines.len(),
            "{what}: {name} has a different number of entries:\n{git_lines:?}\n{native_lines:?}"
        );
        for (a, b) in git_lines.iter().zip(native_lines) {
            let (ha, ta, za, ma) = split(a);
            let (hb, tb, zb, mb) = split(b);
            assert_eq!(ha, hb, "{what}: {name}: ids or identity differ\n git    {a}\n libgit2 {b}");
            if ma != mb {
                diffs.push(format!("{name}: message git `{ma}` / libgit2 `{mb}`"));
            }
            if za != zb {
                diffs.push(format!("{name}: zone git {za} / libgit2 {zb}"));
            }
            if same_time && ta != tb {
                diffs.push(format!("{name}: timestamp git {ta} / libgit2 {tb}"));
            }
        }
    }
    for d in &diffs {
        evidence("reflog", format!("{what}: DIFF {d}"));
    }
    if diffs.is_empty() {
        evidence("reflog", format!("{what}: identical (ids, identity, messages, zones)"));
    }
    diffs
}

fn signatures() -> (Signature<'static>, Signature<'static>) {
    let time = Time::new(T0 + 300, 0);
    (Signature::new(AUTHOR.0, AUTHOR.1, &time).unwrap(), Signature::new(COMMITTER.0, COMMITTER.1, &time).unwrap())
}

fn native_commit(dir: &Path, message: &str) -> git2::Oid {
    let repo = Repository::open(dir).unwrap();
    let (author, committer) = signatures();
    let tree = repo.find_tree(repo.index().unwrap().write_tree().unwrap()).unwrap();
    let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    repo.commit(Some("HEAD"), &author, &committer, message, &tree, &parents).unwrap()
}

#[test]
fn reflog_of_a_commit() {
    let sb = Sandbox::new("reflog_commit");
    let pair = Pair::new(&sb);
    pair.both(|d| write(d, "c.txt", "c\n"));
    git_ok(&pair.git, &["add", "c.txt"]);
    git_ok(&pair.native, &["add", "c.txt"]);
    git_dated_ok(&pair.git, T0 + 300, &["commit", "-q", "-m", "a commit\n\nwith a body"]);
    native_commit(&pair.native, "a commit\n\nwith a body\n");
    assert_eq!(head_id(&pair.git), head_id(&pair.native), "the commit objects must be identical");
    let diffs = compare("commit", &pair, true);
    assert!(diffs.is_empty(), "{diffs:?}");
}

#[test]
fn reflog_of_the_first_commit() {
    let sb = Sandbox::new("reflog_initial");
    let git = sb.init("g");
    let native = sb.init("n");
    for d in [&git, &native] {
        git_ok(d, &["config", "user.name", "Fixture Committer"]);
        git_ok(d, &["config", "user.email", "committer@example.com"]);
        write(d, "a.txt", "a\n");
        git_ok(d, &["add", "a.txt"]);
    }
    git_dated_ok(&git, T0 + 300, &["commit", "-q", "-m", "root"]);
    native_commit(&native, "root\n");
    assert_eq!(head_id(&git), head_id(&native));
    let pair = Pair { git, native };
    let diffs = compare("initial commit", &pair, true);
    assert!(diffs.is_empty(), "{diffs:?}");
}

/// Amend: the commit object is made without touching refs, then the branch is moved with an expected old value and
/// Git's own message, `commit (amend): <subject>` (libgit2 would write `commit: <subject>`).
#[test]
fn reflog_of_an_amend() {
    let sb = Sandbox::new("reflog_amend");
    let pair = Pair::new(&sb);
    git_dated_ok(&pair.git, T0 + 300, &["commit", "-q", "--amend", "-m", "amended", "--reset-author"]);
    let repo = Repository::open(&pair.native).unwrap();
    let _identity = super::checkout::use_committer_identity(&repo).unwrap();
    let (author, committer) = signatures();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    let branch = repo.head().unwrap().name().unwrap().to_string();
    // the author of an amended commit is kept by Git unless --reset-author; compare with that flag
    let amended = head.amend(None, Some(&author), Some(&committer), None, Some("amended\n"), None).unwrap();
    matching(&repo, &branch, amended, true, head.id(), "commit (amend): amended").unwrap();
    assert_eq!(head_id(&pair.git), head_id(&pair.native), "the amended commit objects must be identical");
    // the entry is written by a reference update, which stamps the real clock (Git: the faked date): compare the rest
    let diffs: Vec<String> = compare("amend", &pair, false)
        .into_iter()
        .filter(|d| !d.contains(": zone ") && !d.contains(": timestamp "))
        .collect();
    assert!(diffs.is_empty(), "the reflog differs from Git's: {diffs:?}");
}

/// Branch create: `reference(name, id, false, "branch: Created from <start-point>")` (not `Repository::branch`, whose
/// message is `branch: Created from <commit id>`).
#[test]
fn reflog_of_a_branch_create() {
    let sb = Sandbox::new("reflog_branch");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["branch", "feature", "other"]);
    let repo = Repository::open(&pair.native).unwrap();
    let _identity = super::checkout::use_committer_identity(&repo).unwrap();
    let target = repo.revparse_single("other").unwrap().peel_to_commit().unwrap();
    create_ref(&repo, "refs/heads/feature", target.id(), false, "branch: Created from other").unwrap();
    let diffs = compare("branch create from a branch", &pair, false);
    assert!(diffs.is_empty(), "the reflog differs from Git's: {diffs:?}");
    // Branch creation must not write HEAD's log.
    assert_eq!(logs(&pair.git).get("HEAD").map(Vec::len), logs(&pair.native).get("HEAD").map(Vec::len));
    // an existing name is refused by the same call
    let again = create_ref(&repo, "refs/heads/feature", target.id(), false, "branch: Created from other");
    assert!(again.is_err(), "creating over an existing branch must fail");
}

#[test]
fn reflog_of_a_switch() {
    let sb = Sandbox::new("reflog_switch");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["switch", "-q", "other"]);
    super::checkout::native_switch(&pair.native, "other").unwrap();
    let diffs = compare("switch", &pair, false);
    assert!(diffs.is_empty(), "the reflog differs from Git's: {diffs:?}");
    assert_eq!(status(&pair.git), status(&pair.native));
}

#[test]
fn reflog_of_a_reset() {
    for (name, kind) in [("hard", ResetType::Hard), ("mixed", ResetType::Mixed), ("soft", ResetType::Soft)] {
        let sb = Sandbox::new(&format!("reflog_reset_{name}"));
        let pair = Pair::new(&sb);
        git_ok(&pair.git, &["reset", "-q", &format!("--{name}"), "HEAD~1"]);
        super::checkout::native_reset(&pair.native, "HEAD~1", kind).unwrap();
        let diffs = compare(&format!("reset --{name}"), &pair, false);
        assert!(diffs.is_empty(), "reset --{name}: the reflog differs from Git's: {diffs:?}");
        assert_eq!(head_id(&pair.git), head_id(&pair.native));
        assert_eq!(status(&pair.git), status(&pair.native), "reset --{name}: status differs");
        assert_eq!(ls_stage(&pair.git), ls_stage(&pair.native), "reset --{name}: index differs");
        assert_eq!(
            git_ok(&pair.git, &["rev-parse", "ORIG_HEAD"]),
            git_ok(&pair.native, &["rev-parse", "ORIG_HEAD"]),
            "reset --{name}: ORIG_HEAD differs"
        );
        assert!(lock_files(&pair.native).is_empty());
        git_accepts(&pair.native);
    }
}

/// What libgit2's own helpers write when the app does not pass a message: kept as evidence of why the app does.
#[test]
fn libgit2_default_messages_differ_from_gits() {
    let sb = Sandbox::new("reflog_defaults");
    let pair = Pair::new(&sb);
    git_ok(&pair.git, &["branch", "feature", "other"]);
    git_ok(&pair.git, &["reset", "-q", "--soft", "HEAD~1"]);
    let repo = Repository::open(&pair.native).unwrap();
    let target = repo.find_branch("other", BranchType::Local).unwrap().get().peel_to_commit().unwrap();
    repo.branch("feature", &target, false).unwrap();
    let back = repo.revparse_single("HEAD~1").unwrap();
    repo.reset(&back, ResetType::Soft, None).unwrap();
    let diffs = compare("libgit2 default messages", &pair, false);
    assert!(
        diffs.iter().any(|d| d.contains("Created from") && d.contains("libgit2 `branch: Created from ")),
        "{diffs:?}"
    );
    assert!(diffs.iter().any(|d| d.contains("reset: moving to HEAD~1")), "{diffs:?}");
}

/// `core.logAllRefUpdates=false`: neither writes a reflog.
#[test]
fn reflog_can_be_disabled() {
    let sb = Sandbox::new("reflog_off");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "core.logAllRefUpdates", "false"]);
    });
    let before = (logs(&pair.git), logs(&pair.native));
    git_ok(&pair.git, &["branch", "feature", "other"]);
    let repo = Repository::open(&pair.native).unwrap();
    let target = repo.find_reference("refs/heads/other").unwrap().peel_to_commit().unwrap();
    repo.branch("feature", &target, false).unwrap();
    assert_eq!(logs(&pair.git), before.0);
    assert_eq!(logs(&pair.native), before.1);
}

/// The reflog identity follows the app's resolution, not libgit2's `user.*` shortcut: with `committer.name` set,
/// Git logs that identity; a ref update without the identity hand-over logs `user.*`, with it the entry equals Git's.
#[test]
fn reflog_identity_follows_the_apps_resolution() {
    let sb = Sandbox::new("reflog_identity");
    let pair = Pair::new(&sb);
    pair.both(|d| {
        git_ok(d, &["config", "committer.name", "Configured Committer"]);
        git_ok(d, &["config", "committer.email", "configured-c@example.com"]);
    });
    git_ok(&pair.git, &["branch", "feature", "other"]);
    let repo = Repository::open(&pair.native).unwrap();
    let target = repo.revparse_single("other").unwrap().peel_to_commit().unwrap();
    // without the hand-over libgit2 takes user.name / user.email
    create_ref(&repo, "refs/heads/unhanded", target.id(), false, "branch: Created from other").unwrap();
    let plain = std::fs::read_to_string(git_dir(&pair.native).join("logs/refs/heads/unhanded")).unwrap();
    assert!(plain.contains("Fixture Committer"), "libgit2 used {plain:?}");
    // with it, the entry equals Git's
    let identity = super::checkout::use_committer_identity(&repo).unwrap();
    create_ref(&repo, "refs/heads/feature", target.id(), false, "branch: Created from other").unwrap();
    drop(identity);
    let git_log = std::fs::read_to_string(git_dir(&pair.git).join("logs/refs/heads/feature")).unwrap();
    let native_log = std::fs::read_to_string(git_dir(&pair.native).join("logs/refs/heads/feature")).unwrap();
    assert!(git_log.contains("Configured Committer"), "fixture: Git must log the configured committer: {git_log:?}");
    let (g, n) = (split(git_log.lines().next().unwrap()), split(native_log.lines().next().unwrap()));
    assert_eq!((g.0, g.3), (n.0, n.3), "identity or message differs:\n{git_log}\n{native_log}");
    // the repository's own configuration was not written
    assert!(!git_ok(&pair.native, &["config", "--local", "--list"]).contains("Configured Committer\nuser"));
    evidence(
        "reflogs",
        "reflog identity: committer.* is handed to libgit2 through an application-level config; the entry equals Git's",
    );
}
