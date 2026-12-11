//! Port of `ConflictComparisonGitTests.cs`: conflicted files (QA D7) against real Git. The comparison shows this side
//! (HEAD) against the working file, line for line what `git diff HEAD -- path` prints, so the conflict markers are
//! added lines; the row and the header name the unmerged state; a conflict without a textual difference says what it
//! is and what to do.

mod common;

use std::sync::Arc;

use gpui::{AppContext as _, TestAppContext};
use sgd_core::DiffKind;
use sgd_model::{FILLER, RowKind, Status};
use sgd_workspace::comparison::ComparisonService;
use sgd_workspace::workflow::{ChangesWorkflow, ComparisonWorkflow, ConflictKind, FileItem};

use common::{Sandbox, pump, run, status};

// C#: ConflictComparisonGitTests.Conflicts_compare_this_side_with_the_working_file_as_git_diff_HEAD_does.
#[gpui::test]
fn conflicts_compare_this_side_with_the_working_file_as_git_diff_head_does(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("conflicts");
    let repo = sandbox.repository(
        "conflicts",
        &[
            ("both.txt", "base\n"),
            ("deleted-there.txt", "keep me\n"),
            ("deleted-here.txt", "keep me too\n"),
            ("common.txt", "common\n"),
        ],
    );
    let main = run(&repo, &["branch", "--show-current"]).trim().to_string();
    run(&repo, &["checkout", "-q", "-b", "theirs"]);
    sandbox.write(&repo, "both.txt", "theirs\n");
    std::fs::remove_file(repo.join("deleted-there.txt")).unwrap();
    sandbox.write(&repo, "deleted-here.txt", "changed by theirs\n");
    sandbox.write(&repo, "added.txt", "added by theirs\n");
    run(&repo, &["add", "-A"]);
    run(&repo, &["commit", "-q", "-m", "Theirs"]);
    run(&repo, &["checkout", "-q", &main]);
    sandbox.write(&repo, "both.txt", "ours\n");
    sandbox.write(&repo, "deleted-there.txt", "modified by ours\n");
    std::fs::remove_file(repo.join("deleted-here.txt")).unwrap();
    sandbox.write(&repo, "added.txt", "added by ours\n");
    run(&repo, &["add", "-A"]);
    run(&repo, &["commit", "-q", "-m", "Ours"]);
    let merge = std::process::Command::new(common::git_executable())
        .current_dir(&repo)
        .args(["merge", "theirs"])
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge conflicts");

    let git = common::git();
    let location = git.open(&repo).unwrap();
    let app = common::Harness::open(cx, &repo);
    let head = app.controller.read_with(cx, |controller, _| controller.session().unwrap().status.head.clone());
    let changes = app.controller.read_with(cx, |controller, _| controller.session().unwrap().status.changes.clone());
    let expected = [
        ("both.txt", "UU", "Conflict · both modified"),
        ("added.txt", "AA", "Conflict · added by both"),
        ("deleted-there.txt", "UD", "Conflict · deleted on the other side"),
        ("deleted-here.txt", "DU", "Conflict · deleted here"),
    ];
    let cli: std::collections::HashMap<String, String> =
        status(&repo).into_iter().map(|(code, path)| (path, code)).collect();
    for (path, codes, label) in expected {
        assert_eq!(cli[path], codes);
        let change = changes.iter().find(|change| change.path == path).expect("the file is in the status");
        assert!(change.is_unmerged);
        let item = FileItem::from_change(change, false);
        assert_eq!(item.conflict.as_ref().map(|conflict| conflict.label()).as_deref(), Some(label));
        assert_eq!(item.tooltip.as_ref(), format!("{label}: {path}"));
        assert_eq!(item.accessible_name(), format!("{path}, {}", label.replace(" · ", ", ")));

        let request = ChangesWorkflow::request_in(Some(&item), &location).unwrap();
        assert_eq!(request.kind, DiffKind::Conflict);
        let service = Arc::new(ComparisonService::default());
        let workflow = cx.new(|cx| ComparisonWorkflow::new(service, "Select a file", cx));
        workflow.update(cx, |workflow, cx| {
            workflow.show(git.clone(), location.clone(), request.clone(), head.clone(), item.conflict.clone(), cx)
        });
        assert!(
            pump(cx, |cx| workflow.read_with(cx, |workflow, _| {
                workflow.document().is_some_and(|shown| shown.document.status() == Status::Complete)
            })),
            "{path}: the comparison did not complete"
        );
        let (added_rows, removed_rows, message, conflict) = workflow.read_with(cx, |workflow, cx| {
            let document = workflow.document().unwrap().document.clone();
            let rows = |side: &[u32], kind: RowKind| -> Vec<String> {
                side.iter()
                    .filter(|&&id| id != FILLER)
                    .map(|&id| document.row(id))
                    .filter(|row| row.kind() == kind)
                    .map(|row| row.text().to_string())
                    .collect()
            };
            (
                rows(document.new_side(), RowKind::Added),
                rows(document.old_side(), RowKind::Removed),
                workflow.state().read(cx).message().to_string(),
                workflow.conflict().map(ConflictKind::label),
            )
        });
        assert_eq!(conflict.as_deref(), Some(label));

        // Line for line what `git diff HEAD -- path` prints.
        let output = run(&repo, &["diff", "--no-color", "HEAD", "--", path]);
        let patch: Vec<&str> = output.split('\n').collect();
        let added: Vec<String> =
            patch.iter().filter(|l| l.starts_with('+') && !l.starts_with("+++")).map(|l| l[1..].to_string()).collect();
        let removed: Vec<String> =
            patch.iter().filter(|l| l.starts_with('-') && !l.starts_with("---")).map(|l| l[1..].to_string()).collect();
        assert_eq!(added_rows, added, "{path}");
        assert_eq!(removed_rows, removed, "{path}");
        if path == "both.txt" || path == "added.txt" {
            assert!(added.contains(&"<<<<<<< HEAD".to_string()), "{path}");
            assert!(added.contains(&"=======".to_string()), "{path}");
        }
        if added.len() + removed.len() == 0 {
            assert_eq!(message, item.conflict.as_ref().unwrap().empty_text, "{path}");
        } else {
            assert_ne!(message, "No textual changes", "{path}");
        }
    }
    assert!(
        ConflictKind::for_codes('U', 'D')
            .empty_text
            .starts_with("Deleted on the other side. This checkout still has the file.")
    );
}
