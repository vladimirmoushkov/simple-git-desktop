//! Port of `ShellTests.cs`: the `ViewState` test (`OperationTrackerTests.Status_row_shows_idle_busy_and_error`) and
//! `CommandRegistryTests.Every_registered_gesture_is_unique_and_not_reserved` over the shell's real registrations
//! (`commands::register_all`, which includes the settings commands). The tracker's own tests are next to it
//! (`operations/tests.rs`); the registry's are in `command_registry.rs`.

use std::collections::HashSet;
use std::time::Duration;

use gpui::{AppContext as _, TestAppContext};
use sgd_workspace::commands::{self, Chord, CommandRegistry};
use sgd_workspace::platform::OsFamily;
use sgd_workspace::shell::ViewState;

// C#: OperationTrackerTests.Status_row_shows_idle_busy_and_error (the ViewState half; the tracker's half is in
// operations/tests.rs).
#[gpui::test]
fn status_row_shows_idle_busy_and_error(cx: &mut TestAppContext) {
    let view = cx.new(|_| ViewState::new());
    view.update(cx, |view, cx| view.show_loading("Reading changes…", cx));
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.is_visible()));
    cx.executor().advance_clock(Duration::from_millis(150));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.is_visible()));
    view.update(cx, |view, cx| view.show_content(cx));
    assert!(!view.read_with(cx, |view, _| view.is_visible()));
    view.update(cx, |view, cx| view.show_empty("No changes in this checkout", None, None, cx));
    assert!(view.read_with(cx, |view, _| view.is_visible()));
}

// C#: CommandRegistryTests.Every_registered_gesture_is_unique_and_not_reserved.
#[gpui::test]
fn every_registered_gesture_is_unique_and_not_reserved(cx: &mut TestAppContext) {
    for os in OsFamily::ALL {
        let registry = cx.new(|_| {
            let mut registry = CommandRegistry::new(os);
            commands::register_all(&mut registry).expect("the shell's registrations are valid");
            registry
        });
        registry.read_with(cx, |registry, _| {
            let chords: Vec<Chord> =
                registry.all().iter().filter_map(|command| command.gesture()).map(|g| g.chord(os)).collect();
            let distinct: HashSet<&Chord> = chords.iter().collect();
            assert_eq!(chords.len(), distinct.len(), "{os}");
            for (reserved, _) in CommandRegistry::reserved() {
                assert!(!chords.contains(&reserved.chord(os)), "{os}");
            }
        });
    }
}
