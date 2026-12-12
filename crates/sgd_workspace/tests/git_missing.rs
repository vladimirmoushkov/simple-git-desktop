//! Port of `GitMissingTests.cs`: a machine without Git. The workspace says so, and finds a Git installed while the
//! app runs. The text of the messages (`The_messages_name_the_git_to_install_and_where_to_get_it`) is tested next to
//! `GitRequirement`.

mod common;

use std::sync::{Arc, Mutex};

use gpui::{AppContext as _, TestAppContext};
use sgd_workspace::operations::OperationTracker;
use sgd_workspace::platform::GitDiscovery;
use sgd_workspace::settings::{SettingsLocation, SettingsStore};
use sgd_workspace::threading::ManualClock;
use sgd_workspace::workflow::WorkspaceController;

/// C#: `SwitchableDiscovery`: the answer changes while the app runs.
#[derive(Default)]
struct SwitchableDiscovery {
    path: Mutex<Option<String>>,
}

impl SwitchableDiscovery {
    fn set(&self, path: Option<String>) {
        *self.path.lock().unwrap() = path;
    }
}

impl GitDiscovery for SwitchableDiscovery {
    fn find_git(&self) -> Option<String> {
        self.path.lock().unwrap().clone()
    }

    fn candidates(&self) -> Vec<String> {
        self.path.lock().unwrap().iter().cloned().collect()
    }
}

#[gpui::test]
fn no_git_marks_the_workspace_and_another_look_finds_a_git_installed_meanwhile(cx: &mut TestAppContext) {
    let folder = common::Sandbox::new("git_missing");
    let mut settings = SettingsStore::new(SettingsLocation::new(folder.path(&["settings.json"])));
    settings.load();
    let settings = cx.new(|_| settings);
    let operations = cx.new(OperationTracker::new);
    let discovery = Arc::new(SwitchableDiscovery::default());
    let controller = cx.new(|cx| {
        WorkspaceController::new(discovery.clone(), operations, settings, None, None, ManualClock::new(), cx)
    });
    let missing = |cx: &mut TestAppContext| controller.read_with(cx, |controller, _| controller.git_missing());

    controller.update(cx, |controller, cx| controller.prepare(cx));
    assert!(common::pump(cx, |cx| missing(cx)), "no Git was found, so the workspace is marked");

    // Prepare looks again only because the last look found nothing (Welcome's Check again, or the next action).
    discovery.set(Some(common::git_executable().display().to_string()));
    controller.update(cx, |controller, cx| controller.prepare(cx));
    assert!(common::pump(cx, |cx| !missing(cx)), "the Git installed meanwhile was found");
    discovery.set(None);
    controller.update(cx, |controller, cx| controller.prepare(cx));
    common::drain(cx, 200);
    assert!(!missing(cx), "a Git that was found is kept");
}
