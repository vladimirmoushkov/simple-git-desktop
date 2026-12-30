//! The scenes of each area: a fresh window on a fixture, a few steps, and the shots they take. A step only does what
//! a user (or a view test) does: runs a command, opens a sample dialog, presses keys, clicks a probe.

use crate::workspace::Tab;

use super::fixture::{self, Fixture};

/// Which disposable repository a scene opens; `None` is the window with nothing open (the welcome view).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixtureKind {
    Changes,
    Stash,
    Submodule,
    Sync,
    Orchard,
    /// Two branches that have gone apart, for "Compare branches".
    Compare,
    /// The Changes fixture with enough branches for the drop-down lists' filter field.
    Branches,
    /// The Changes fixture with Git's own file monitor and untracked-files cache on, as an earlier version left them.
    GitSpeedUps,
}

pub fn make_fixture(kind: FixtureKind) -> Fixture {
    match kind {
        FixtureKind::Changes => fixture::changes("shots-changes", false, false),
        FixtureKind::Orchard => fixture::orchard(),
        FixtureKind::Compare => fixture::compare(),
        FixtureKind::Sync => {
            let fixture = fixture::changes("shots-sync", false, false);
            let dir = &fixture.checkout;
            // A local tracking ref gives this fixture a real upstream, one commit behind.
            use crate::views::test_support::common::run;
            run(dir, &["remote", "add", "origin", "."]);
            run(dir, &["update-ref", "refs/remotes/origin/main", "HEAD^"]);
            run(dir, &["branch", "--set-upstream-to=origin/main", "main"]);
            fixture
        }
        FixtureKind::GitSpeedUps => {
            let fixture = fixture::changes("shots-git-speed-ups", false, false);
            use crate::views::test_support::common::run;
            run(&fixture.checkout, &["config", "core.fsmonitor", "true"]);
            run(&fixture.checkout, &["config", "core.untrackedCache", "true"]);
            fixture
        }
        FixtureKind::Branches => {
            let fixture = fixture::changes("shots-branches", false, false);
            use crate::views::test_support::common::run;
            for name in [
                "docs/cleanup",
                "docs/install-guide",
                "feature/redirect-table",
                "feature/weather-station",
                "fix/watering-limit",
                "release/2.4",
                "spike/old-idea",
                "precleanup/cleanup",
            ] {
                run(&fixture.checkout, &["branch", name]);
            }
            fixture
        }
        FixtureKind::Stash => fixture::changes("shots-stash", true, false),
        FixtureKind::Submodule => fixture::changes("shots-submodules", false, true),
    }
}

#[derive(Clone, Debug)]
pub enum Step {
    /// Runs a command by its id, as its button or key would (`sgd_workspace::commands`).
    Command(&'static str),
    /// Opens a sample dialog (`dialogs::samples::NAMES`).
    Sample(&'static str),
    /// Puts the status row into a state (`views::status_bar::demo::STATES`).
    Status(&'static str),
    /// Types a commit message into the composer.
    Message(&'static str),
    Tab(Tab),
    /// GPUI keystrokes: "escape", "ctrl-2", "down down".
    Keys(&'static str),
    /// Clicks the middle of a bounds probe (`kit::probe`): "unstaged:0", "commit:0".
    Click(&'static str),
    /// Inject an empty discovery service when opening this window.
    Hover(&'static str),
    Press(&'static str),
    /// A named control must actually be on screen before the shot counts.
    Expect(&'static str),
    Wait(u64),
    /// Writes `<area>-<scene>-<theme>-<size>[-<name>].png`.
    Shot(&'static str),
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub name: &'static str,
    pub fixture: Option<FixtureKind>,
    pub steps: Vec<Step>,
}

fn scene(name: &'static str, steps: Vec<Step>) -> Scene {
    Scene { name, fixture: Some(FixtureKind::Changes), steps }
}

/// A scene that opens one sample dialog over the window.
fn dialog(name: &'static str) -> Scene {
    // The accounts dialogs read their list on a worker first.
    let wait = if name.starts_with("github-accounts") { 400 } else { 0 };
    scene(name, vec![Step::Sample(name), Step::Wait(wait), Step::Shot("")])
}

/// A scene that runs one command and shoots what it shows.
fn command(name: &'static str, id: &'static str) -> Scene {
    scene(name, vec![Step::Command(id), Step::Wait(300), Step::Shot("")])
}

fn sync_menu() -> Scene {
    Scene {
        name: "sync-menu",
        fixture: Some(FixtureKind::Sync),
        steps: vec![
            Step::Click("sync:menu-button"),
            Step::Expect("menu:sync.fetch"),
            Step::Shot(""),
            Step::Keys("escape"),
        ],
    }
}

/// A scene of "Compare branches": the page is opened (against `main`), then `steps` are taken and one shot.
fn compare(name: &'static str, steps: Vec<Step>) -> Scene {
    let mut all = vec![Step::Command(sgd_workspace::commands::repository_commands::COMPARE_BRANCHES), Step::Wait(300)];
    all.extend(steps);
    all.extend([Step::Wait(300), Step::Shot("")]);
    Scene { name, fixture: Some(FixtureKind::Compare), steps: all }
}

/// Chooses the other branch by typing a part of its name into the second picker.
fn against(name: &'static str, keys: &'static str) -> Scene {
    compare(name, vec![Step::Click("compare:two"), Step::Expect("dropdown:filter"), Step::Keys(keys)])
}

/// The area's name as the files carry it.
pub fn area_name(area: &str) -> &'static str {
    super::SHOT_AREAS.iter().copied().find(|known| *known == area).unwrap_or("shell")
}

pub fn of_area(area: &str) -> Vec<Scene> {
    use sgd_workspace::commands::{repository_commands as repo, settings_commands as settings};
    match area {
        // C#: `ShotRunner`: the two main views, a selection, the welcome state, and the status row's states.
        "shell" => vec![
            scene("changes", vec![Step::Message("Raise the moisture target on hot days"), Step::Shot("")]),
            scene("changes-selected", vec![Step::Click("unstaged:0"), Step::Shot("")]),
            scene("history", vec![Step::Tab(Tab::History), Step::Shot("")]),
            scene("history-selected", vec![Step::Tab(Tab::History), Step::Click("commit:0"), Step::Shot("")]),
            Scene { name: "welcome", fixture: None, steps: vec![Step::Shot("")] },
            scene("folder-hover", vec![Step::Hover("status:folder"), Step::Shot("")]),
            scene("focus-next-pane", vec![Step::Keys("f6"), Step::Shot("")]),
            scene("busy", vec![Step::Status("busy"), Step::Shot("")]),
            scene("error", vec![Step::Status("error"), Step::Shot("")]),
            scene("notice", vec![Step::Status("notice"), Step::Shot("")]),
        ],
        // C#: `HeaderShots`: the selectors' flyouts, the sync menu and the dialogs the header opens.
        "header" => {
            let mut scenes = vec![
                command("repositories", repo::SHOW_REPOSITORIES),
                command("worktrees", repo::SHOW_WORKTREES),
                command("branches", repo::SHOW_BRANCHES),
                // The pointer on a row moves the highlight there, and its buttons stay while it goes to them.
                Scene {
                    name: "branches-pointer",
                    fixture: Some(FixtureKind::Branches),
                    steps: vec![
                        Step::Command(repo::SHOW_BRANCHES),
                        Step::Wait(300),
                        Step::Shot("open"),
                        Step::Hover("selector:branch:row:3"),
                        Step::Shot("row"),
                        Step::Hover("selector:branch:action:3:0"),
                        Step::Shot("button"),
                        Step::Keys("escape"),
                    ],
                },
                sync_menu(),
                scene("settings-hover", vec![Step::Hover("settings"), Step::Shot("")]),
                scene("settings-press", vec![Step::Press("settings"), Step::Shot("")]),
            ];
            if crate::views::title_bar::chrome::Chrome::current().shows_app_icon() {
                scenes.push(scene("icon-press", vec![Step::Press("app-icon"), Step::Shot("")]));
            }
            for name in [
                "clone",
                "new-worktree",
                "move-worktree",
                "lock-worktree",
                "delete-worktree",
                "remove-left-worktree",
                "new-branch",
                "long-branch",
                "publish",
                "rewrite-remote",
                "switch",
                "stash",
                "signin-credentials",
                "signin-credentials-rejected",
                "signin-credentials-only-here",
                "signin-credentials-not-saved",
                "signin-credentials-404",
                "signin-credentials-other-account",
                "signin-credentials-long",
                "signin-credentials-large-files",
                "signin-credentials-http",
                "signin-passphrase",
                "signin-passphrase-signing",
                "signin-ssh-password-jump",
                "signin-ssh-question",
                "signin-unknown-host",
                "signin-unknown-host-strict",
                "signin-host-key-changed",
                "signin-host-key-revoked",
                "signin-redirect",
                "signin-windows-account",
                "signin-certificate",
                "signin-certificate-replaces",
                "github-accounts-two",
                "github-accounts-empty",
                "github-accounts-error",
            ] {
                scenes.push(dialog(name));
            }
            scenes
        }
        // C#: `ChangesShots`: confirmations, messages and the commit editor over the Changes view.
        "changes" => {
            let mut scenes: Vec<Scene> =
                ["confirm", "confirm-destructive", "message", "error"].into_iter().map(dialog).collect();
            scenes.extend(["discard", "discard-long", "discard-many", "discard-refused"].into_iter().map(dialog));
            scenes.push(Scene {
                name: "orchard",
                fixture: Some(FixtureKind::Orchard),
                steps: vec![
                    Step::Click("layout:split"),
                    Step::Click("unstaged:0"),
                    Step::Message("Adjust watering time for dry soil"),
                    Step::Keys("f6 space right space"),
                    Step::Expect("lines:apply"),
                    Step::Status("copied-path"),
                    Step::Shot(""),
                ],
            });
            scenes.push(scene(
                "section-menu",
                vec![Step::Click("more:unstaged"), Step::Expect("menu:changes.selectAll"), Step::Shot("")],
            ));
            scenes.push(scene("commit-editor", vec![Step::Sample("commit-editor"), Step::Shot("")]));
            scenes.push(scene(
                "line-selection",
                vec![Step::Keys("f6 space"), Step::Shot("picked"), Step::Keys("shift-f10"), Step::Shot("menu")],
            ));
            scenes.push(scene(
                "line-sides",
                vec![
                    // publishing.md has one staged replacement. Let the comparison finish before Space.
                    Step::Click("layout:split"),
                    Step::Click("staged:0"),
                    Step::Shot("ready"),
                    Step::Keys("f6 space"),
                    Step::Shot("removed"),
                    Step::Keys("shift-f10"),
                    Step::Shot("unstage-menu"),
                    Step::Keys("escape right space left space"),
                    Step::Shot("added"),
                    Step::Click("layout:stacked"),
                    Step::Shot("stacked"),
                    // Layout is shared across windows. Leave the following size and scene in Split.
                    Step::Click("layout:split"),
                ],
            ));
            scenes.push(scene("partial", vec![Step::Click("unstaged:1"), Step::Shot("staged-context")]));
            scenes.push(scene(
                "find",
                vec![
                    Step::Click("toolbar:find"),
                    Step::Keys("s e e"),
                    Step::Shot("match"),
                    Step::Keys("x"),
                    Step::Shot("empty"),
                ],
            ));
            scenes.push(scene("file-actions", vec![Step::Click("toolbar:more"), Step::Shot("")]));
            scenes
        }
        "history" => vec![
            scene("history", vec![Step::Tab(Tab::History), Step::Shot("")]),
            scene("history-selected", vec![Step::Tab(Tab::History), Step::Click("commit:0"), Step::Shot("")]),
            // "History of" with more than 8 branches: the filter field, a filtered list and no match.
            Scene {
                name: "branch-picker",
                fixture: Some(FixtureKind::Branches),
                steps: vec![
                    Step::Tab(Tab::History),
                    Step::Click("history:branch-picker"),
                    Step::Expect("dropdown:filter"),
                    Step::Shot("open"),
                    Step::Keys("c l e a n"),
                    Step::Shot("filtered"),
                    Step::Keys("q q"),
                    Step::Shot("none"),
                    Step::Keys("escape"),
                ],
            },
            compare("compare-ahead", Vec::new()),
            compare("compare-commit", vec![Step::Click("compare-commit:1")]),
            compare("compare-behind", vec![Step::Click("compare:behind")]),
            compare("compare-differences", vec![Step::Click("compare:differences")]),
            against("compare-same", "s a m e enter"),
            against("compare-unrelated", "v e n d o r enter"),
            compare("compare-picker", vec![Step::Click("compare:two"), Step::Expect("dropdown:popup")]),
            dialog("squash"),
            dialog("undo"),
        ],
        // C#: `CherryPickShots`: the dialog in its three states.
        "cherrypick" => ["cherry-pick", "cherry-pick-merge", "cherry-pick-long"].into_iter().map(dialog).collect(),
        // C#: `SettingsShots`.
        "settings" => vec![
            command("settings", settings::OPEN_SETTINGS),
            scene(
                "about",
                vec![
                    Step::Command(settings::OPEN_SETTINGS),
                    Step::Wait(300),
                    Step::Keys("tab tab tab tab tab tab tab tab tab tab"),
                    Step::Shot(""),
                ],
            ),
            // Seeded by `render` with two approvals and a trusted certificate (disposable settings).
            scene(
                "trust",
                vec![
                    Step::Command(settings::OPEN_SETTINGS),
                    Step::Wait(300),
                    Step::Keys("tab tab tab tab tab tab tab tab tab tab"),
                    Step::Shot(""),
                ],
            ),
            scene(
                "field-focus",
                vec![
                    Step::Command(settings::OPEN_SETTINGS),
                    Step::Wait(300),
                    Step::Keys(if cfg!(target_os = "macos") { "tab tab" } else { "alt-e" }),
                    Step::Shot(""),
                ],
            ),
            command("repository-settings", repo::REPOSITORY_SETTINGS),
            command("identities", settings::EDIT_IDENTITIES),
            command("github-accounts", settings::GITHUB_ACCOUNTS),
        ],
        // C#: `StashShots`: the Changes view of a checkout with two stash entries.
        "stash" => vec![
            Scene { name: "changes", fixture: Some(FixtureKind::Stash), steps: vec![Step::Shot("")] },
            Scene {
                name: "comparison",
                fixture: Some(FixtureKind::Stash),
                steps: vec![
                    Step::Click("stash-row"),
                    Step::Click("stash:0"),
                    // Wait for this stash's files before toggling its comparison.
                    Step::Click("stash-file:0"),
                    Step::Click("toolbar:fullcontext"),
                    Step::Shot("full"),
                ],
            },
        ],
        // C#: `SubmoduleShots`: the Changes view of a checkout with a submodule.
        "submodules" => {
            vec![
                Scene { name: "changes", fixture: Some(FixtureKind::Submodule), steps: vec![Step::Shot("")] },
                Scene {
                    name: "add",
                    fixture: Some(FixtureKind::Submodule),
                    steps: vec![Step::Command(sgd_workspace::commands::submodule_commands::ADD), Step::Shot("")],
                },
            ]
        }
        // C#: `SyncShots`: the sync menu and its card.
        "sync" => vec![
            sync_menu(),
            Scene {
                name: "chevron",
                fixture: Some(FixtureKind::Sync),
                steps: vec![Step::Hover("sync:menu-button"), Step::Expect("tooltip:text"), Step::Shot("tooltip")],
            },
            Scene {
                name: "commits",
                fixture: Some(FixtureKind::Sync),
                steps: vec![Step::Hover("sync:primary"), Step::Wait(1000), Step::Shot("card")],
            },
        ],
        // C#: `SpeedUpShots`: the status row's notices.
        "speedup" => vec![
            scene("notice-two", vec![Step::Status("notice-two"), Step::Shot("")]),
            scene("notice", vec![Step::Status("notice"), Step::Shot("")]),
            // The built-in engine's Repository settings: "Refresh from file changes" and Git's own speed-ups with
            // Turn off.
            Scene {
                name: "repository-settings",
                fixture: Some(FixtureKind::GitSpeedUps),
                steps: vec![Step::Command(repo::REPOSITORY_SETTINGS), Step::Wait(300), Step::Shot("")],
            },
        ],
        _ => Vec::new(),
    }
}
