//! Port of the read side of `HistoryGitTests.cs`: History against real Git in disposable repositories, compared with
//! the Git command line. Squash, undo and the copy commands (`HistoryActions`) are in `history_actions.rs`.

mod common;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::TestAppContext;
use sgd_model::Status;
use sgd_workspace::workflow::{CommitItem, HistoryEvent, HistoryWorkflow, WorkspaceView};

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

/// The files of a commit follow the `ignore` setting of a submodule that the commit moved: they are read again when the
/// commit is selected again, while the files of other commits are kept.
#[gpui::test]
fn a_hidden_submodule_leaves_the_files_and_comes_back(cx: &mut TestAppContext) {
    let git = Sandbox::new("submodule_hidden");
    let repo = git.init("repo");
    git.write(&repo, "a.txt", "a\n");
    let base = git.commit(&repo, "base");
    git.write(&repo, "a.txt", "b\n");
    git.write(&repo, ".gitmodules", "[submodule \"lib\"]\n\tpath = vendor/lib\n");
    run(&repo, &["add", "-A"]);
    run(&repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{},vendor/lib", "a".repeat(40))]);
    let link = git.commit_staged(&repo, "link");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let select = |cx: &mut TestAppContext, id: &str| {
        history.update(cx, |h, cx| {
            let commit = find_commit(h, id);
            h.select_commit(Some(commit), cx);
        });
        assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.is_loading_files())));
        history.read_with(cx, |h, _| h.files().iter().map(|file| file.path.clone()).collect::<Vec<_>>())
    };
    for (rule, expected) in [
        ("none", &[".gitmodules", "a.txt", "vendor/lib"][..]),
        ("all", &[".gitmodules", "a.txt"][..]),
        ("dirty", &[".gitmodules", "a.txt", "vendor/lib"][..]),
    ] {
        run(&repo, &["config", "submodule.lib.ignore", rule]);
        assert_eq!(select(cx, &base), ["a.txt"]);
        let of_git = run(&repo, &["show", "--format=", "--name-only", &link]);
        assert_eq!(of_git.lines().collect::<Vec<_>>(), expected, "{rule}");
        assert_eq!(select(cx, &link), expected, "{rule}");
    }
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

// ---------------------------------------------------------------------------- readings that find the repository busy

/// What History showed at the moment a reading of it found the repository busy.
struct Shown {
    commits: Vec<String>,
    unpushed: Vec<String>,
    files: usize,
    summary: String,
    error: Option<String>,
}

/// Records [`Shown`] at every busy reading.
fn record_busy(harness: &Harness, cx: &mut TestAppContext) -> Rc<RefCell<Vec<Shown>>> {
    let seen: Rc<RefCell<Vec<Shown>>> = Rc::default();
    let (record, operations, history) = (seen.clone(), harness.operations.clone(), harness.history.clone());
    cx.update(|cx| {
        cx.subscribe(&history, move |history, event: &HistoryEvent, cx| {
            if matches!(event, HistoryEvent::ReadBusy) {
                let history = history.read(cx);
                record.borrow_mut().push(Shown {
                    commits: commit_ids(history),
                    unpushed: history
                        .commits()
                        .iter()
                        .filter(|item| item.is_unpushed())
                        .map(|item| item.commit.id.clone())
                        .collect(),
                    files: history.visible_files().len(),
                    summary: history.summary().to_string(),
                    error: operations.read(cx).error().map(|error| error.details.clone()),
                });
            }
        })
        .detach();
    });
    seen
}

fn find_busy(harness: &Harness, cx: &mut TestAppContext, what: &'static str) {
    harness.controller.read_with(cx, |controller, _| controller.find_reading_busy_next(what));
}

/// Waits for `done`, letting the planned readings of a busy repository come due.
fn once_read_again(harness: &Harness, cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    let read = pump(cx, |cx| {
        harness.clock.advance(Duration::from_secs(1));
        done(cx)
    });
    assert!(read, "the busy reading was not done again");
}

/// A busy page keeps the rows of the last reading and a busy list of files says that it is read again; neither puts
/// anything on the status row, and both are read with a refresh that the app plans itself.
#[gpui::test]
fn a_busy_page_keeps_its_rows_and_busy_files_are_read_again(cx: &mut TestAppContext) {
    let git = Sandbox::new("busy-page");
    let repo = git.init("repo");
    git.write(&repo, "a.txt", "one\n");
    let first = git.commit(&repo, "first");
    git.write(&repo, "a.txt", "one\ntwo\n");
    let second = git.commit(&repo, "second");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let seen = record_busy(&harness, cx);
    let history = harness.history.clone();

    git.write(&repo, "a.txt", "one\ntwo\nthree\n");
    let third = git.commit(&repo, "third");
    find_busy(&harness, cx, "page");
    harness.refresh_history(cx);
    once_read_again(&harness, cx, |cx| history.read_with(cx, |h, _| h.commits().len() == 3));
    {
        let seen = seen.borrow();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].commits, [second.clone(), first.clone()]);
        assert_eq!(seen[0].error, None);
    }
    history.read_with(cx, |h, _| assert_eq!(h.commits()[0].commit.id, third));
    harness.wait_commits(cx);

    seen.borrow_mut().clear();
    find_busy(&harness, cx, "files");
    let older = history.read_with(cx, |h, _| find_commit(h, &first));
    history.update(cx, |h, cx| h.select_commit(Some(older), cx));
    once_read_again(&harness, cx, |cx| {
        !seen.borrow().is_empty() && history.read_with(cx, |h, _| !h.visible_files().is_empty())
    });
    assert_eq!((seen.borrow()[0].files, seen.borrow()[0].error.clone()), (0, None));
}

/// A commit that came in with a merge is marked only from what was read: a busy reading leaves the mark where it is.
#[gpui::test]
fn a_busy_reading_leaves_the_marks_of_unpushed_commits(cx: &mut TestAppContext) {
    let git = Sandbox::new("busy-marks");
    let repo = git.init("repo");
    git.write(&repo, "a.txt", "one\n");
    git.commit(&repo, "first");
    run(&git.root, &["init", "--bare", "--quiet", "--initial-branch=main", "origin.git"]);
    let origin = git.path(&["origin.git"]).display().to_string();
    run(&repo, &["remote", "add", "origin", &origin]);
    run(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    run(&repo, &["switch", "--quiet", "-c", "side"]);
    git.write(&repo, "s.txt", "s\n");
    let side = git.commit(&repo, "side");
    run(&repo, &["switch", "--quiet", "main"]);
    run(&repo, &["merge", "--quiet", "--no-ff", "-m", "merged", "side"]);
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let marked = |cx: &mut TestAppContext| history.read_with(cx, |h, _| find_commit(h, &side).is_unpushed());
    assert!(pump(cx, &marked));
    let seen = record_busy(&harness, cx);

    find_busy(&harness, cx, "marks");
    harness.refresh_history(cx);
    assert!(pump(cx, |_| !seen.borrow().is_empty()));
    assert!(seen.borrow()[0].unpushed.contains(&side));
    assert_eq!(seen.borrow()[0].error, None);
    harness.when_idle(cx);
    assert!(marked(cx));
}

/// The total of a long history and the composer's strip are read again as well.
#[gpui::test]
fn a_busy_total_and_strip_are_read_again(cx: &mut TestAppContext) {
    let git = Sandbox::new("busy-count");
    let repo = git.init("repo");
    git.import(&repo, 250, "Commit");
    run(&repo, &["reset", "--quiet", "--hard"]);
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let summary = |cx: &mut TestAppContext| history.read_with(cx, |h, _| h.summary().to_string());
    assert!(pump(cx, |cx| summary(cx) == "1–200 of 250"));
    let seen = record_busy(&harness, cx);
    // a new commit is a new total; it is asked for more than once, and only the last asking is waited for
    git.write(&repo, "total.txt", "total\n");
    git.commit(&repo, "one more");
    for _ in 0..12 {
        find_busy(&harness, cx, "count");
    }
    harness.refresh_history(cx);
    assert!(pump(cx, |_| !seen.borrow().is_empty()));
    assert!(!seen.borrow()[0].summary.contains("251"), "{}", seen.borrow()[0].summary);
    once_read_again(&harness, cx, |cx| summary(cx) == "1–200 of 251");

    git.write(&repo, "new.txt", "new\n");
    let head = git.commit(&repo, "newest");
    find_busy(&harness, cx, "pending");
    harness.refresh(cx);
    let composer = harness.composer.clone();
    let shows = |cx: &mut TestAppContext| {
        composer.read_with(cx, |c, _| c.pending_commit().is_some_and(|pending| pending.commit.id == head))
    };
    once_read_again(&harness, cx, shows);
    assert_eq!(harness.operations.read_with(cx, |o, _| o.error().map(|e| e.details.clone())), None);
}

#[test]
fn a_commit_tooltip_starts_with_the_whole_subject() {
    let subject = "Describe drip irrigation across every block of the orchard, the north slope included";
    let commit = sgd_core::Commit {
        id: "2cb551ccab9c82ac5de0b0ee03885dc4185eafa7".into(),
        parents: Vec::new(),
        author: "Ada Example".into(),
        date: "2026-12-27T07:53:00+00:00".into(),
        subject: subject.into(),
    };
    let item = sgd_workspace::workflow::CommitItem::new(commit, chrono::Utc::now());
    let lines: Vec<&str> = item.tooltip.lines().collect();
    assert_eq!(lines[..3], [subject, "2cb551ccab9c82ac5de0b0ee03885dc4185eafa7", "Ada Example"]);
}

/// The names of History's branch list, the current one marked with `*`.
fn listed(harness: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    let history = harness.history.clone();
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.branches().is_empty())), "no branches were listed");
    history.read_with(cx, |h, _| {
        let entry = |branch: &sgd_workspace::workflow::HistoryBranch| {
            format!("{}{}", branch.name, if branch.is_current { "*" } else { "" })
        };
        h.branches().iter().map(entry).collect()
    })
}

/// A bare clone of a repository with `main` and `other`, `main` checked out.
fn bare_clone(sandbox: &Sandbox) -> std::path::PathBuf {
    let source = sandbox.repository("source", &[("a.txt", "a\n")]);
    run(&source, &["branch", "other"]);
    let bare = sandbox.path(&["bare.git"]);
    run(&source, &["clone", "--quiet", "--bare", source.to_str().unwrap(), bare.to_str().unwrap()]);
    bare
}

#[gpui::test]
fn a_bare_repository_names_the_branch_head_points_to(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("bare_head");
    let bare = bare_clone(&sandbox);
    // Another branch in a linked worktree: it is not the repository's own HEAD.
    let linked = sandbox.path(&["linked"]);
    run(&bare, &["worktree", "add", "--quiet", linked.to_str().unwrap(), "other"]);
    let harness = Harness::open(cx, &bare);
    harness.enter_history(cx);
    assert_eq!(listed(&harness, cx), ["main*", "other"]);
    let history = harness.history.clone();
    assert!(
        pump(cx, |cx| history.read_with(cx, |h, _| h.summary_tooltip().ends_with(" on main"))),
        "{}",
        history.read_with(cx, |h, _| h.summary_tooltip().to_string())
    );
}

#[gpui::test]
fn a_bare_repository_with_a_detached_head_says_so(cx: &mut TestAppContext) {
    let sandbox = Sandbox::new("bare_detached");
    let bare = bare_clone(&sandbox);
    let tip = run(&bare, &["rev-parse", "HEAD"]);
    run(&bare, &["update-ref", "--no-deref", "HEAD", tip.trim()]);
    let harness = Harness::open(cx, &bare);
    harness.enter_history(cx);
    assert_eq!(listed(&harness, cx), ["Detached HEAD*", "main", "other"]);
}

/// Where there is nothing to select, the comparison does not ask for it: a file filter or a search without a match. A
/// commit without files says so itself.
#[gpui::test]
fn the_comparison_asks_for_nothing_that_is_not_listed(cx: &mut TestAppContext) {
    let git = Sandbox::new("no_hint");
    let repo = git.init("repo");
    git.write(&repo, "a.txt", "a\n");
    git.commit(&repo, "first");
    git.commit_staged(&repo, "empty");
    let harness = Harness::open(cx, &repo);
    harness.enter_history(cx);
    let history = harness.history.clone();
    let comparison = history.read_with(cx, |h, _| h.comparison().clone());
    let said = |cx: &mut TestAppContext| comparison.read_with(cx, |c, cx| c.state().read(cx).message().to_string());
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.is_loading_files() && h.selected_commit().is_some())));
    assert!(history.read_with(cx, |h, _| h.files().is_empty()));
    assert_eq!(said(cx), "No changes to show in this commit");

    history.update(cx, |h, cx| {
        let first = h.commits()[1].clone();
        h.select_commit(Some(first), cx);
    });
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.is_loading_files() && !h.files().is_empty())));
    history.update(cx, |h, cx| h.set_file_filter("nothing of this name", cx));
    assert_eq!(said(cx), "", "a filter that matches no file");

    history.update(cx, |h, cx| {
        h.set_search_text("zzzzqqq", cx);
        h.search(cx);
    });
    assert!(pump(cx, |cx| history.read_with(cx, |h, _| !h.is_loading_commits() && h.commits().is_empty())));
    assert_eq!(said(cx), "", "a search without a match");
}
