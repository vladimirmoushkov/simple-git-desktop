//! Port of the read side of `HistoryGitTests.cs`: History against real Git in disposable repositories, compared with
//! the Git command line. Squash, undo and the copy commands (`HistoryActions`) are in `history_actions.rs`.

mod common;

use std::sync::Arc;

use gpui::TestAppContext;
use sgd_model::Status;
use sgd_workspace::workflow::{CommitItem, HistoryWorkflow, WorkspaceView};

use common::{Harness, Sandbox, drain, pump, run};

fn commit_ids(history: &HistoryWorkflow) -> Vec<String> {
    history.commits().iter().map(|item| item.commit.id.clone()).collect()
}

fn find_commit(history: &HistoryWorkflow, id: &str) -> Arc<CommitItem> {
    history.commits().iter().find(|item| item.commit.id == id).cloned().expect("the commit is listed")
}

fn sorted(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values
}

// C#: HistoryGitTests.Pages_follow_core_with_the_total_and_are_reused.
#[gpui::test]
fn pages_follow_core_with_the_total_and_are_reused(cx: &mut TestAppContext) {
    let git = Sandbox::new("pages");
    let repo = git.init("repo");
    let tip = git.import(&repo, 450, "Commit");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| h.summary().as_ref() == "1–200 of 450")));
    history.read_with(cx, |h, _| {
        assert_eq!(h.page_size(), Some(200));
        assert_eq!(h.selected_commit().unwrap().commit.id, tip);
        assert!(!h.can_go_newer());
    });

    history.update(cx, |h, cx| h.older_page(cx));
    harness.wait_commits(cx);
    history.read_with(cx, |h, _| {
        assert_eq!(h.summary().as_ref(), "201–400 of 450");
        assert_eq!(h.commits()[0].commit.subject, "Commit 250");
    });
    history.update(cx, |h, cx| h.older_page(cx));
    harness.wait_commits(cx);
    history.read_with(cx, |h, _| {
        assert_eq!(h.summary().as_ref(), "401–450 of 450");
        assert!(!h.can_go_older());
    });

    let page1 = history.read_with(cx, |h, _| h.commits().clone());
    history.update(cx, |h, cx| h.newer_page(cx));
    history.read_with(cx, |h, _| {
        assert!(!h.is_loading_commits()); // cached: applied in the same call, no read
        assert_eq!(h.summary().as_ref(), "201–400 of 450");
    });
    history.update(cx, |h, cx| h.older_page(cx));
    history.read_with(cx, |h, _| assert!(Arc::ptr_eq(&page1, h.commits())));
}

// C#: HistoryGitTests.Leaving_and_returning_reuses_the_page_files_and_comparison_and_a_moved_tip_reloads.
#[gpui::test]
fn leaving_and_returning_reuses_the_page_files_and_comparison_and_a_moved_tip_reloads(cx: &mut TestAppContext) {
    let git = Sandbox::new("leaving");
    let repo = git.init("repo");
    git.write(&repo, "a.txt", "one\n");
    git.commit(&repo, "first");
    git.write(&repo, "a.txt", "one\ntwo\n");
    git.commit(&repo, "second");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let comparison = history.read_with(cx, |h, _| h.comparison().clone());
    assert!(pump(cx, |cx| comparison
        .read_with(cx, |c, _| c.document().is_some_and(|shown| shown.document.status() == Status::Complete))));
    let rows = history.read_with(cx, |h, _| h.commits().clone());
    let document = comparison.read_with(cx, |c, _| c.document().unwrap().document.clone());

    harness.controller.update(cx, |c, cx| c.set_view(WorkspaceView::Changes, cx));
    harness.controller.update(cx, |c, cx| c.set_view(WorkspaceView::History, cx));
    history.read_with(cx, |h, _| {
        assert!(Arc::ptr_eq(&rows, h.commits()));
        assert!(!h.is_loading_commits());
    });
    assert!(comparison.read_with(cx, |c, _| Arc::ptr_eq(&document, &c.document().unwrap().document)));

    harness.refresh_history(cx);
    assert!(history.read_with(cx, |h, _| Arc::ptr_eq(&rows, h.commits()))); // the tip did not move: nothing re-read

    git.write(&repo, "a.txt", "one\ntwo\nthree\n");
    let third = git.commit(&repo, "third");
    harness.refresh_history(cx);
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| h.commits().len() == 3)));
    history.read_with(cx, |h, _| {
        assert_eq!(h.commits()[0].commit.id, third);
        assert_eq!(h.selected_commit().unwrap().commit.id, third);
    });
}

// C#: HistoryGitTests.A_search_without_the_selected_commit_shows_no_commit_until_one_is_selected.
#[gpui::test]
fn a_search_without_the_selected_commit_shows_no_commit_until_one_is_selected(cx: &mut TestAppContext) {
    let git = Sandbox::new("search_selection");
    let repo = git.init("repo");
    git.write(&repo, "a.txt", "1\n");
    git.commit(&repo, "Add the parser");
    git.write(&repo, "a.txt", "2\n");
    git.commit(&repo, "Update docs");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| h.selected_commit().is_some() && !h.files().is_empty())));

    // No match: the files pane and the comparison no longer show the commit that left the list (QA Linux obs).
    history.update(cx, |h, cx| {
        h.set_search_text("no-such-words-anywhere-in-history", cx);
        h.search(cx);
    });
    harness.wait_commits(cx);
    history.read_with(cx, |h, cx| {
        assert!(h.commits().is_empty());
        assert!(h.selected_commit().is_none());
        assert!(h.files().is_empty());
        assert!(h.comparison().read(cx).document().is_none());
        assert!(h.comparison().read(cx).request().is_none());
    });

    // Matches without the previously selected commit: nothing is selected either (a search selects no first row).
    history.update(cx, |h, cx| {
        h.set_search_text("parser", cx);
        h.search(cx);
    });
    harness.wait_commits(cx);
    history.read_with(cx, |h, _| {
        assert_eq!(h.commits().len(), 1);
        assert!(h.selected_commit().is_none());
        assert!(h.files().is_empty());
    });

    // Selecting a row shows it again.
    history.update(cx, |h, cx| {
        let first = h.commits()[0].clone();
        h.select_commit(Some(first), cx);
    });
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.files().is_empty())));
}

// C#: HistoryGitTests.Search_finds_messages_and_ids_and_clearing_returns_to_the_cached_history.
#[gpui::test]
fn search_finds_messages_and_ids_and_clearing_returns_to_the_cached_history(cx: &mut TestAppContext) {
    let git = Sandbox::new("search");
    let repo = git.init("repo");
    git.write(&repo, "a.txt", "1\n");
    let first = git.commit(&repo, "Add the parser");
    git.write(&repo, "a.txt", "2\n");
    git.commit(&repo, "Fix the parser crash");
    git.write(&repo, "a.txt", "3\n");
    git.commit(&repo, "Update docs");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let full = history.read_with(cx, |h, _| h.commits().clone());

    history.update(cx, |h, cx| {
        h.set_search_text("parser", cx);
        h.search(cx);
    });
    harness.wait_commits(cx);
    history.read_with(cx, |h, _| {
        let subjects: Vec<&str> = h.commits().iter().map(|c| c.commit.subject.as_str()).collect();
        assert_eq!(subjects, ["Fix the parser crash", "Add the parser"]);
        assert_eq!(h.summary().as_ref(), "2 matches");
        assert!(h.summary_tooltip().contains("parser"));
    });

    history.update(cx, |h, cx| {
        h.set_search_text(&first[..10], cx);
        h.search(cx);
    });
    harness.wait_commits(cx);
    history.read_with(cx, |h, _| assert_eq!(commit_ids(h), std::slice::from_ref(&first)));

    history.update(cx, |h, cx| h.clear_search(cx));
    history.read_with(cx, |h, _| {
        assert!(!h.is_loading_commits()); // the full page is cached
        assert!(Arc::ptr_eq(&full, h.commits()));
        assert_eq!(h.search_text(), "");
    });
}

// C#: HistoryGitTests.Cancelling_a_search_is_acknowledged_at_once_and_no_late_result_appears.
#[gpui::test]
fn cancelling_a_search_is_acknowledged_at_once_and_no_late_result_appears(cx: &mut TestAppContext) {
    let git = Sandbox::new("cancel_search");
    let repo = git.init("repo");
    git.import(&repo, 3000, "Commit");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();

    history.update(cx, |h, cx| {
        h.set_search_text("no-such-words-anywhere-in-history", cx);
        h.search(cx);
    });
    assert!(history.read_with(cx, |h, _| h.is_searching()));
    let cancel = harness.operations.read_with(cx, |o, _| o.current().map(|op| op.cancel_token().clone())).unwrap();
    assert!(harness.operations.update(cx, |o, cx| o.cancel(cx)));
    // Acknowledged synchronously: the operation says so in the same call.
    harness.operations.read_with(cx, |o, _| assert_eq!(o.current().unwrap().text().as_ref(), "Cancelling…"));
    assert!(cancel.is_cancelled());
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.is_searching())));
    assert!(history.read_with(cx, |h, _| h.summary().starts_with("Search cancelled")));
    let shown = history.read_with(cx, |h, _| h.commits().clone());
    drain(cx, 1_000);
    history.read_with(cx, |h, _| {
        assert!(Arc::ptr_eq(&shown, h.commits()));
        assert!(h.summary().starts_with("Search cancelled"));
    });

    // Switching away cancels a running search; returning resumes it.
    history.update(cx, |h, cx| h.search(cx));
    assert!(history.read_with(cx, |h, _| h.is_searching()));
    harness.controller.update(cx, |c, cx| c.set_view(WorkspaceView::Changes, cx));
    assert!(!history.read_with(cx, |h, _| h.is_searching()));
    drain(cx, 300);
    assert!(!history.read_with(cx, |h, _| h.is_loading_commits()));
    harness.controller.update(cx, |c, cx| c.set_view(WorkspaceView::History, cx));
    assert!(history.read_with(cx, |h, _| h.is_searching() || h.page().is_some_and(|page| page.query.is_some())));
    harness.wait_commits(cx);
    assert_eq!(history.read_with(cx, |h, _| h.summary().to_string()), "No matching commits");
}

// C#: HistoryGitTests.Merge_parents_compare_with_each_parent_like_git_diff.
#[gpui::test]
fn merge_parents_compare_with_each_parent_like_git_diff(cx: &mut TestAppContext) {
    let git = Sandbox::new("merge_parents");
    let repo = git.init("repo");
    git.write(&repo, "base.txt", "base\n");
    git.commit(&repo, "base");
    run(&repo, &["checkout", "--quiet", "-b", "b"]);
    git.write(&repo, "b.txt", "b\n");
    git.commit(&repo, "b");
    run(&repo, &["checkout", "--quiet", "main"]);
    run(&repo, &["checkout", "--quiet", "-b", "c"]);
    git.write(&repo, "c.txt", "c\n");
    git.commit(&repo, "c");
    run(&repo, &["checkout", "--quiet", "main"]);
    git.write(&repo, "main.txt", "main\n");
    git.commit(&repo, "main");
    run(&repo, &["merge", "--quiet", "--no-ff", "-m", "octopus", "b", "c"]);
    let merge = common::head(&repo);
    let parents: Vec<String> = run(&repo, &["rev-list", "--parents", "-n", "1", &merge])
        .split_whitespace()
        .skip(1)
        .map(String::from)
        .collect();
    assert_eq!(parents.len(), 3);

    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let choices = history.read_with(cx, |h, _| {
        assert_eq!(h.selected_commit().unwrap().commit.id, merge);
        assert!(h.is_merge());
        h.parent_choices().to_vec()
    });
    assert_eq!(choices.iter().map(|p| p.id.clone()).collect::<Vec<_>>(), parents);
    for parent in choices {
        history.update(cx, |h, cx| h.set_selected_parent(Some(parent.clone()), cx));
        assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.is_loading_files())));
        let expected =
            sorted(run(&repo, &["diff", "--name-only", &parent.id, &merge]).lines().map(String::from).collect());
        history.read_with(cx, |h, cx| {
            assert_eq!(sorted(h.files().iter().map(|f| f.path.clone()).collect()), expected);
            assert_eq!(h.comparison().read(cx).request().and_then(|r| r.parent.clone()), Some(parent.id.clone()));
        });
    }
}

// C#: HistoryGitTests.Root_commit_renames_binary_crlf_unicode_and_long_lines_match_the_command_line.
#[gpui::test]
fn root_commit_renames_binary_crlf_unicode_and_long_lines_match_the_command_line(cx: &mut TestAppContext) {
    let git = Sandbox::new("root_commit");
    let repo = git.init("repo");
    git.write(&repo, "docs/old name.md", "# Notes\nline\n");
    git.write(&repo, "crlf.txt", "a\r\nb\r\n");
    git.write(&repo, "ünï 文件.txt", "Grüße\n");
    git.write_bytes(&repo, "image.bin", &[0, 1, 2, 3, 0, 5]);
    git.write(&repo, "long.js", &format!("{}\n", "x".repeat(7_000)));
    let root = git.commit(&repo, "root");
    run(&repo, &["mv", "docs/old name.md", "docs/new name.md"]);
    git.write(&repo, "crlf.txt", "a\r\nB\r\nc\r\n");
    git.write(&repo, "ünï 文件.txt", "Grüße aus Zürich\n");
    git.write_bytes(&repo, "image.bin", &[0, 1, 2, 4, 0, 5]);
    git.write(&repo, "long.js", &format!("{}y{}\n", "x".repeat(3_500), "x".repeat(3_499)));
    let second = git.commit(&repo, "second");

    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let comparison = history.read_with(cx, |h, _| h.comparison().clone());

    // Root commit: every file is added, against git diff-tree --root.
    history.update(cx, |h, cx| {
        let commit = find_commit(h, &root);
        h.select_commit(Some(commit), cx);
    });
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.is_loading_files())));
    let root_files: Vec<String> =
        run(&repo, &["diff-tree", "--root", "--no-commit-id", "-r", "--name-only", "-z", &root])
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(String::from)
            .collect();
    history.read_with(cx, |h, _| {
        assert_eq!(sorted(h.files().iter().map(|f| f.path.clone()).collect()), sorted(root_files));
        assert!(h.files().iter().all(|file| file.letter.as_ref() == "A"));
        assert!(h.files_summary().contains("root commit"), "{}", h.files_summary());
        assert!(h.parent_choices().is_empty());
    });

    history.update(cx, |h, cx| {
        let commit = find_commit(h, &second);
        h.select_commit(Some(commit), cx);
    });
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.is_loading_files())));
    history.read_with(cx, |h, _| {
        let rename = h.files().iter().find(|f| f.path == "docs/new name.md").cloned().unwrap();
        assert_eq!(rename.old_path.as_deref(), Some("docs/old name.md"));
        assert_eq!(rename.rename_text(), "docs/old name.md → docs/new name.md");
    });

    // numstat gives the line counts the comparison must show ("-" for binary).
    let numstat: std::collections::HashMap<String, (String, String)> =
        run(&repo, &["diff", "--numstat", "-M", &root, &second])
            .lines()
            .map(|line| {
                let parts: Vec<&str> = line.split('\t').collect();
                (parts[2].to_string(), (parts[0].to_string(), parts[1].to_string()))
            })
            .collect();
    let select = |cx: &mut TestAppContext, path: &str| {
        history.update(cx, |h, cx| {
            let file = h.files().iter().find(|f| f.path == path).cloned().expect("the file is listed");
            h.select_file(Some(file), cx);
        });
        assert!(pump(cx, |cx| comparison
            .read_with(cx, |c, _| !c.is_loading() && c.document().is_some_and(|shown| shown.request.path == path))));
    };
    for path in ["crlf.txt", "ünï 文件.txt", "long.js"] {
        select(cx, path);
        let expected = numstat[path].clone();
        comparison.read_with(cx, |c, _| {
            let document = &c.document().unwrap().document;
            assert_eq!((document.additions.to_string(), document.removals.to_string()), expected, "{path}");
            for side in [document.old_side(), document.new_side()] {
                for &id in side.iter().filter(|&&id| id != sgd_model::FILLER) {
                    assert!(!document.row(id).text().contains('\r'), "{path}");
                }
            }
        });
    }
    comparison.read_with(cx, |c, _| {
        let document = &c.document().unwrap().document;
        assert_eq!(document.max_columns, 7_000);
        let changed = document
            .new_side()
            .iter()
            .filter(|&&id| id != sgd_model::FILLER)
            .map(|&id| document.row(id))
            .find(|row| row.is_change())
            .unwrap();
        let spans: Vec<(u32, u32)> = changed.spans().iter().map(|span| (span.start, span.len)).collect();
        assert_eq!(spans, [(3_500, 1)]);
    });

    select(cx, "image.bin");
    assert_eq!(numstat["image.bin"], ("-".to_string(), "-".to_string()));
    comparison.read_with(cx, |c, cx| {
        assert_eq!(c.document().unwrap().document.notice().as_deref(), Some("Binary file changed"));
        assert_eq!(c.state().read(cx).message().as_ref(), "Binary file changed");
    });

    select(cx, "docs/new name.md");
    comparison.read_with(cx, |c, cx| assert_eq!(c.state().read(cx).message().as_ref(), "File renamed without changes"));
}

// C#: HistoryGitTests.A_submodule_link_is_listed_and_compared.
#[gpui::test]
fn a_submodule_link_is_listed_and_compared(cx: &mut TestAppContext) {
    let git = Sandbox::new("submodule_link");
    let repo = git.init("repo");
    git.write(&repo, "a.txt", "a\n");
    git.commit(&repo, "base");
    run(&repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{},vendor/lib", "a".repeat(40))]);
    let link = git.commit_staged(&repo, "link");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let expected = run(&repo, &["diff-tree", "--no-commit-id", "-r", "--name-only", &link]).trim().to_string();
    assert_eq!(expected, "vendor/lib");
    history.read_with(cx, |h, _| {
        assert_eq!(h.selected_commit().unwrap().commit.id, link);
        assert_eq!(h.files().iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["vendor/lib"]);
    });
    // The state message follows the document: on a fast machine it can still say "Reading changes…" for a moment.
    let comparison = history.read_with(cx, |h, _| h.comparison().clone());
    assert!(pump(cx, |cx| comparison.read_with(cx, |c, cx| !c.is_loading()
        && c.document().is_some()
        && c.state().read(cx).message().as_ref() == "Submodule added · aaaaaaa")));
}

// C#: HistoryUnpushedTests.Marks_follow_rev_list_including_the_side_commits_of_a_merge_and_arrive_after_the_rows.
#[gpui::test]
fn marks_follow_rev_list_including_the_side_commits_of_a_merge_and_arrive_after_the_rows(cx: &mut TestAppContext) {
    use sgd_workspace::workflow::HistoryEvent;

    let git = Sandbox::new("unpushed");
    let repo = git.init("repo");
    let remote = git.path(&["remote.git"]);
    run(&git.root, &["init", "--quiet", "--bare", &remote.display().to_string()]);
    git.write(&repo, "a.txt", "one\n");
    git.commit(&repo, "Pushed 1");
    git.write(&repo, "a.txt", "two\n");
    let pushed = git.commit(&repo, "Pushed 2");
    run(&repo, &["remote", "add", "origin", &remote.display().to_string()]);
    run(&repo, &["push", "--quiet", "-u", "origin", "main"]);

    // Two commits on a side branch, merged with a merge commit, then one more commit on main.
    run(&repo, &["checkout", "--quiet", "-b", "side"]);
    git.write(&repo, "side.txt", "s1\n");
    let side1 = git.commit(&repo, "Side 1");
    git.write(&repo, "side.txt", "s2\n");
    let side2 = git.commit(&repo, "Side 2");
    run(&repo, &["checkout", "--quiet", "main"]);
    git.write(&repo, "a.txt", "three\n");
    let main1 = git.commit(&repo, "Main 1");
    run(&repo, &["merge", "--quiet", "--no-ff", "--no-edit", "side"]);
    let merge = common::head(&repo);
    git.write(&repo, "a.txt", "four\n");
    let tip = git.commit(&repo, "After the merge");

    let expected: std::collections::HashSet<String> =
        run(&repo, &["rev-list", "@{upstream}..HEAD"]).lines().map(|line| line.trim().to_string()).collect();
    let wanted: std::collections::HashSet<String> = [&side1, &side2, &main1, &merge, &tip].map(|id| id.clone()).into();
    assert_eq!(expected, wanted);

    let harness = Harness::open(cx, &repo);
    let history = harness.history.clone();
    let applied = std::rc::Rc::new(std::cell::Cell::new(0));
    let counter = applied.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&history, move |_, event: &HistoryEvent, _| {
            if matches!(event, HistoryEvent::UnpushedApplied) {
                counter.set(counter.get() + 1);
            }
        })
    });
    let marked = |cx: &mut TestAppContext| -> std::collections::HashSet<String> {
        history.read_with(cx, |h, _| {
            h.commits().iter().filter(|item| item.is_unpushed()).map(|item| item.commit.id.clone()).collect()
        })
    };
    harness.enter_history(cx);
    // The exact read may finish before the history view is entered (the open warms History up): either way the marks
    // arrive after the rows, and the rows are what is checked.
    assert!(pump(cx, |cx| marked(cx) == expected), "The exact unpushed marks did not arrive: {:?}", marked(cx));
    let before_refresh = applied.get();

    assert_eq!(marked(cx), expected);
    assert!(!history.read_with(cx, |h, _| find_commit(h, &pushed).is_unpushed()));
    // The first-parent chain alone stops at the merge: the side commits come from the exact read.
    assert!(marked(cx).contains(&side1) && marked(cx).contains(&side2));

    // Unchanged refresh: the same marks (Core answers from its stamp cache).
    harness.refresh_history(cx);
    assert!(pump(cx, |_| applied.get() > before_refresh), "The refresh did not re-apply the marks.");
    assert_eq!(marked(cx), expected);

    // Pushing clears them on the next refresh.
    run(&repo, &["push", "--quiet", "origin", "main"]);
    harness.refresh_history(cx);
    assert!(
        pump(cx, |cx| history
            .read_with(cx, |h, _| !h.commits().is_empty() && h.commits().iter().all(|i| !i.is_unpushed()))),
        "Marks stayed after the push."
    );
}
