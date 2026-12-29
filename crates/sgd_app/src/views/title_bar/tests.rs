//! View tests of the title bar: the equivalents of the C# self-checks of the `header` area (`HeaderSelfCheck.cs`, and
//! the pieces of `SyncCardCheck.cs` that are the view's: the placement, the pointer and key handling) over the real
//! window on a disposable fixture (`HeaderFixture.cs`: orchard with linked worktrees, a locked, a detached and a
//! missing one, a bare origin, a second repository and a registry entry whose folders are gone).
//!
//! What the view models decide (the rows, their actions, the sync verbs, the card's texts and timings) is tested in
//! `sgd_workspace` (`tests/header.rs`, `tests/sync_card.rs`); these tests check that the view shows and forwards it:
//! the flyouts open in the same frame, take the keyboard, name their rows and buttons, keep their rows' heights, and
//! the sync menu and card sit under the sync group and react to the pointer, the keys and the window.
//!
//! Not ported (checked by the view models' own tests, or they are Avalonia-only): the timings printed by `Measure`
//! (`MEASURE …` lines), `ChipPanelFollowsNames` (the `layout` tests cover the widths: C#'s `ShrinkPanel` is not an
//! element here), the start-up focus and Welcome checks (areas of the window's keyboard and focus rules and of the
//! Welcome view), the bare repository's Changes tab (the sidebar's), the Speed up Git steps (settings) and the
//! slowed-Git dialog timings (`sgd_workspace` tests `new_branch_opens_before_the_branches_are_read…`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{Bounds, Modifiers, Pixels, Role, TestAppContext, point, px, size};
use sgd_workspace::commands::{repository_commands as ids, workspace_commands};
use sgd_workspace::operations::OperationOptions;
use sgd_workspace::settings::RecentRepository;

use super::{FlyoutKind, FlyoutView, TitleBar, layout, request_close};
use crate::controls::a11y::testing::A11yTree;
use crate::views::test_support::{Sandbox, ViewHarness, common, primary};

fn text(path: &Path) -> String {
    path.display().to_string()
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

fn run(directory: &Path, args: &[&str]) -> String {
    common::run(directory, args)
}

/// The header fixture (C#: `HeaderFixture`), made with real Git.
struct Header {
    _sandbox: Sandbox,
    origin: PathBuf,
    main: PathBuf,
    redirects: PathBuf,
    hotfix: PathBuf,
    review: PathBuf,
    old: PathBuf,
    atlas: PathBuf,
    legacy: PathBuf,
}

impl Header {
    fn new(name: &str) -> Header {
        let sandbox = Sandbox::new(name);
        let origin = sandbox.path(&["remotes", "orchard.git"]);
        std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
        run(&sandbox.root, &["init", "--bare", "--quiet", "--initial-branch=main", &text(&origin)]);
        let main = sandbox.repository("orchard", &[("README.md", "# orchard\n")]);
        sandbox.write(&main, "docs/redirects.md", "old -> new\n");
        sandbox.commit(&main, "Add redirect notes");
        run(&main, &["remote", "add", "origin", &text(&origin)]);
        run(&main, &["push", "--quiet", "-u", "origin", "main"]);

        // feature/redirect-table: published, then the remote gains 2 commits and the local branch 1.
        run(&main, &["branch", "feature/redirect-table"]);
        run(&main, &["push", "--quiet", "-u", "origin", "feature/redirect-table"]);
        let other = sandbox.path(&["scratch-clone"]);
        run(&sandbox.root, &["clone", "--quiet", "--branch", "feature/redirect-table", &text(&origin), &text(&other)]);
        sandbox.write(&other, "docs/table.md", "a | b\n");
        sandbox.commit(&other, "Add redirect table");
        sandbox.write(&other, "docs/table.md", "a | b\nc | d\n");
        sandbox.commit(&other, "Extend redirect table");
        run(&other, &["push", "--quiet", "origin", "feature/redirect-table"]);
        let redirects = sandbox.path(&["worktrees", "orchard-redirects"]);
        run(&main, &["worktree", "add", "--quiet", &text(&redirects), "feature/redirect-table"]);
        sandbox.write(&redirects, "src/Redirects.cs", "class Redirects {}\n");
        sandbox.commit(&redirects, "Read the redirect table");
        run(&redirects, &["fetch", "--quiet", "origin"]);

        // hotfix/redirects: a locked worktree.
        let hotfix = sandbox.path(&["worktrees", "orchard-hotfix"]);
        run(&main, &["worktree", "add", "--quiet", "-b", "hotfix/redirects", &text(&hotfix), "main"]);
        run(&main, &["worktree", "lock", "--reason", "On the release laptop", &text(&hotfix)]);

        // A detached review worktree with an untracked file.
        let review = sandbox.path(&["worktrees", "orchard-review"]);
        run(&main, &["worktree", "add", "--quiet", "--detach", &text(&review), "main~1"]);
        sandbox.write(&review, "review-notes.txt", "notes\n");

        // A worktree whose folder was deleted by hand: Missing.
        let old = sandbox.path(&["worktrees", "orchard-old"]);
        run(&main, &["worktree", "add", "--quiet", "-b", "old/experiment", &text(&old), "main"]);
        common::try_delete(&old);

        run(&main, &["branch", "docs/cleanup"]);
        run(&main, &["branch", "spike/old-idea", "main~1"]);
        sandbox.write(&main, "docs/index.md", "index\n");
        sandbox.commit(&main, "Link the redirect notes");
        let atlas = sandbox.repository("atlas", &[("README.md", "# atlas\n")]);
        common::try_delete(&other);
        let legacy = sandbox.path(&["legacy-site"]);
        Header { _sandbox: sandbox, origin, main, redirects, hotfix, review, old, atlas, legacy }
    }

    /// The window over `checkout`, with the registry the repository flyout shows (orchard, atlas with an alias, a
    /// missing entry).
    fn open(&self, cx: &mut TestAppContext, checkout: &Path) -> ViewHarness {
        let mut view = ViewHarness::open(cx, checkout);
        let settings = view.shell.read_with(&view.cx, |shell, _| shell.settings().clone());
        let entries = [
            RecentRepository::new(text(&self.main.join(".git")), text(&self.main), text(&self.main), None),
            RecentRepository::new(
                text(&self.atlas.join(".git")),
                text(&self.atlas),
                text(&self.atlas),
                Some("atlas (docs site)"),
            ),
            RecentRepository::new(text(&self.legacy.join(".git")), text(&self.legacy), text(&self.legacy), None),
        ];
        settings.update(&mut view.cx, |store, cx| {
            store.update_in(cx, |settings| {
                for entry in entries {
                    settings.recent.push(entry);
                }
            })
        });
        view.settle();
        view
    }
}

// ------------------------------------------------------------------------------------------------ helpers

fn title_bar(view: &mut ViewHarness) -> gpui::Entity<TitleBar> {
    view.read(|workspace, _| workspace.title_bar().clone())
}

fn flyout(view: &mut ViewHarness) -> Option<FlyoutKind> {
    let title_bar = title_bar(view);
    title_bar.read_with(&view.cx, |title_bar, _| title_bar.flyout_kind())
}

fn menu_open(view: &mut ViewHarness) -> bool {
    let title_bar = title_bar(view);
    title_bar.read_with(&view.cx, |title_bar, cx| title_bar.is_sync_menu_open(cx))
}

fn card_open(view: &mut ViewHarness) -> bool {
    let card = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).sync_card().clone());
    card.read_with(&view.cx, |card, _| card.is_open())
}

fn sync_state(view: &mut ViewHarness) -> sgd_workspace::header::SyncState {
    view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).sync().state())
}

/// The key combination of a shortcut with Primary and Shift ("ctrl-shift-r").
fn primary_shift(key: &str) -> String {
    format!("{}-shift-{key}", primary())
}

/// Opens `path` through the controller and waits until the checkout, its remotes and the sync verb are settled.
fn open_checkout(view: &mut ViewHarness, path: &Path) {
    let controller = view.shell.read_with(&view.cx, |shell, _| shell.workspace().clone());
    let path = path.to_path_buf();
    let target = path.clone();
    controller.update(&mut view.cx, move |controller, cx| controller.open(&target, cx));
    let done = view.wait_until(|workspace, cx| {
        let controller = workspace.shell().read(cx).workspace().read(cx);
        controller.session().is_some_and(|session| {
            sgd_workspace::settings::PathKeys::same(Some(&session.checkout_path()), Some(&text(&path)))
        }) && !controller.is_opening()
            && workspace.shell().read(cx).title().read(cx).remotes(cx).is_some()
    });
    assert!(done, "{} did not open", path.display());
    view.settle();
}

fn open_flyout(view: &mut ViewHarness, key: &str, kind: FlyoutKind) {
    view.press(&primary_shift(key));
    assert_eq!(flyout(view), Some(kind), "{key} did not open the {kind:?} flyout");
}

fn probe_ids(view: &mut ViewHarness, prefix: &str) -> Vec<String> {
    view.probes(prefix)
}

fn inside(window: Bounds<Pixels>, probe: Bounds<Pixels>) -> bool {
    probe.left() >= window.left() - px(0.5)
        && probe.top() >= window.top() - px(0.5)
        && probe.right() <= window.right() + px(0.5)
        && probe.bottom() <= window.bottom() + px(0.5)
}

fn window_bounds(view: &mut ViewHarness) -> Bounds<Pixels> {
    view.cx.update(|window, _| Bounds { origin: point(px(0.), px(0.)), size: window.viewport_size() })
}

fn mouse_to(view: &mut ViewHarness, probe: &str) {
    let at = view.bounds(probe).unwrap_or_else(|| panic!("the probe {probe} is not drawn")).center();
    view.cx.simulate_mouse_move(at, None, Modifiers::none());
    view.cx.run_until_parked();
}

/// The pointer rests on the title's drag region, away from the sync button.
fn rest(view: &mut ViewHarness) {
    view.cx.simulate_mouse_move(point(px(700.), px(22.)), None, Modifiers::none());
    view.cx.run_until_parked();
}

fn tree(view: &mut ViewHarness) -> A11yTree {
    A11yTree::of(&mut view.cx)
}

// ------------------------------------------------------------------------------------------------ the title row

#[sgd_selfcheck_macros::view_test]
fn the_title_lays_out_the_chips_the_sync_group_settings_and_the_window_controls(cx: &mut TestAppContext) {
    let header = Header::new("title_row");
    let mut view = header.open(cx, &header.main);
    let window = window_bounds(&mut view);
    let chrome = super::chrome::Chrome::current();

    // The repository chip spans the sidebar after the app icon: 72 px from the edge, 7 px before the seam (382 px).
    let repository = view.bounds("chip:repository").expect("the repository chip");
    assert_eq!(f32::from(repository.left()), chrome.leading_inset(), "{repository:?} {window:?}");
    assert_eq!(f32::from(repository.right()), 382. - 7.);
    assert_eq!(f32::from(repository.size.height), 30.);
    // The worktree and branch chips follow, 8 px apart, centred in the 44 px row.
    let worktree = view.bounds("chip:worktree").expect("the worktree chip");
    let branch = view.bounds("chip:branch").expect("the branch chip");
    assert_eq!(f32::from(worktree.left()), 382. + 1. + 8.);
    assert_eq!(f32::from(branch.left() - worktree.right()), 8.);
    assert_eq!(f32::from(worktree.top()), 7.);
    assert_eq!(f32::from(branch.size.height), 30.);
    // Neither name is trimmed: the chips are as wide as their names (the window has room).
    let (worktree_name, branch_name) = view.shell.read_with(&view.cx, |shell, cx| {
        let title = shell.title().read(cx);
        (title.worktree_text().to_string(), title.branch_text().to_string())
    });
    for (probe, name) in [("chip:worktree", worktree_name), ("chip:branch", branch_name)] {
        let width = view.bounds(probe).unwrap().size.width;
        let natural = view.cx.update(|window, _| {
            layout::chip_natural_width(layout::text_width(window, &name, 13., gpui::FontWeight::SEMIBOLD))
        });
        assert_eq!(
            f32::from(width),
            natural.floor().max(natural.min(natural)).min(f32::from(width)).max(natural.floor())
        );
    }
    // The sync group, Settings and the window controls keep their full width and sit at the right end, in this order.
    let group = view.bounds("sync:group").expect("the sync group");
    let settings = view.bounds("settings").expect("settings");
    assert!(branch.right() + px(32.) <= group.left(), "at least 32 px of drag region before the sync button");
    assert!(group.right() < settings.left());
    assert_eq!(f32::from(settings.size.width), 30.);
    if chrome.shows_caption_buttons() {
        let (minimize, close) = (view.bounds("caption:minimize").unwrap(), view.bounds("caption:close").unwrap());
        assert_eq!(f32::from(minimize.size.width), 46.);
        assert_eq!(f32::from(minimize.size.height), 44.);
        assert_eq!(close.right(), window.right());
        assert!(settings.right() + px(4.) <= minimize.left());
    }
    for probe in ["chip:repository", "chip:worktree", "chip:branch", "sync:group", "settings"] {
        assert!(inside(window, view.bounds(probe).unwrap()), "{probe} is inside the window");
    }
    // The app icon sits left of the repository chip and the path (hidden on macOS).
    if chrome.shows_app_icon() {
        let icon = view.bounds("app-icon").expect("the app icon");
        assert!(icon.right() <= repository.left() + px(0.5), "the icon ends before the chip");
    } else {
        assert!(view.bounds("app-icon").is_none());
    }
}

#[sgd_selfcheck_macros::view_test]
fn each_chip_ends_with_its_chevron_whatever_the_chips_width(cx: &mut TestAppContext) {
    let header = Header::new("chip_chevron");
    let mut view = header.open(cx, &header.main);
    // The repository chip spans the sidebar, far wider than its name: the chevron is at its right end (C#: the last,
    // `Auto` column of the content grid; the chip's padding is 7 px and its border 1 px), not right after the name.
    // At the minimum window the other chips are trimmed, and still end with theirs.
    for size in [size(px(1270.), px(810.)), size(px(1040.), px(608.))] {
        view.cx.simulate_resize(size);
        view.settle();
        for kind in ["repository", "worktree", "branch"] {
            let chip = view.bounds(&format!("chip:{kind}")).unwrap_or_else(|| panic!("the {kind} chip"));
            let chevron = view.bounds(&format!("chip:{kind}:chevron")).unwrap_or_else(|| panic!("the {kind} chevron"));
            assert_eq!(f32::from(chip.right() - chevron.right()), 8., "{kind} chevron {chevron:?} in {chip:?}");
            assert_eq!(f32::from(chevron.size.width), 14.);
        }
    }
}

#[sgd_selfcheck_macros::view_test]
fn the_title_controls_have_the_c_sharp_names_help_texts_and_roles(cx: &mut TestAppContext) {
    let header = Header::new("title_a11y");
    let mut view = header.open(cx, &header.main);
    let tree = tree(&mut view);
    // `AutomationProperties.Name` and `HelpText` of TitleBar.axaml: the chip's text is its help text.
    let repository = tree.expect(Role::Button, "Repository");
    assert_eq!(repository.description.as_deref(), Some("orchard"));
    assert_eq!(tree.expect(Role::Button, "Worktree").description.as_deref(), Some("orchard"));
    assert_eq!(tree.expect(Role::Button, "Branch").description.as_deref(), Some("main"));
    let settings = tree.expect(Role::Button, "Settings");
    assert!(settings.shortcut.is_some(), "Settings names its shortcut");
    // The sync button: the verb is its name, the commits card in one sentence its help text.
    let sync = tree.expect(Role::Button, "Push");
    assert_eq!(sync.description.as_deref(), Some("1 commit to push to origin/main"));
    tree.expect(Role::Button, "Sync options");
    // The caption buttons are named too.
    if super::chrome::Chrome::current().shows_caption_buttons() {
        for name in ["Minimize", "Maximize", "Close"] {
            tree.expect(Role::Button, name);
        }
    }
    assert!(
        tree.unnamed_controls().iter().all(|node| !node.key.contains("title")),
        "an unnamed control in the title: {}",
        tree.outline()
    );
}

// ------------------------------------------------------------------------------------------------ the repository flyout

#[sgd_selfcheck_macros::view_test]
fn ctrl_shift_r_opens_the_repository_flyout_in_the_same_frame_and_escape_returns_the_focus(cx: &mut TestAppContext) {
    let header = Header::new("repository_flyout");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "r", FlyoutKind::Repository);
    // The flyout is drawn in the frame of the key press: its filter, its first rows and its footer.
    assert!(view.bounds("selector:repository:filter").is_some(), "the filter field is drawn at once");
    assert!(view.bounds("selector:repository:row:0").is_some(), "the cached rows are drawn at once");
    assert_eq!(probe_ids(&mut view, "selector:repository:footer:").len(), 3, "Add existing, Clone, Initialize");
    // The keyboard is in the filter field (typing filters).
    view.cx.simulate_input("atlas");
    view.cx.run_until_parked();
    assert_eq!(probe_ids(&mut view, "selector:repository:row:"), ["selector:repository:row:0"]);
    // Rows are named by their text (QA D2), and the list by the selector's name.
    let tree = tree(&mut view);
    tree.expect(Role::ListBox, "Repositories");
    tree.expect(Role::ListBoxOption, "atlas (docs site)");
    tree.expect(Role::TextInput, "Find a repository");
    view.press("escape");
    assert_eq!(flyout(&mut view), None, "Escape closes the flyout");
    assert!(view.bounds("selector:repository:filter").is_none());
    assert!(view.bounds("chip:repository:ring").is_some(), "the focus returns to the chip that opened it");
}

#[sgd_selfcheck_macros::view_test]
fn a_right_press_on_a_flyout_row_leaves_the_keyboard_in_the_filter_field(cx: &mut TestAppContext) {
    let header = Header::new("flyout_right_press");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "r", FlyoutKind::Repository);
    let at = view.bounds("selector:repository:row:0").expect("a row").center();
    view.cx.simulate_mouse_move(at, None, Modifiers::none());
    view.cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::none());
    view.cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::none());
    view.cx.run_until_parked();
    view.press("escape");
    assert_eq!(flyout(&mut view), None, "Escape still closes the flyout");
}

#[sgd_selfcheck_macros::view_test]
fn a_registry_entry_whose_folders_are_gone_is_missing_and_cannot_be_chosen(cx: &mut TestAppContext) {
    let header = Header::new("missing_repository");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "r", FlyoutKind::Repository);
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).repository_selector().clone());
    // The read behind the open flyout checks which folders still exist.
    assert!(view.wait_until(|_, cx| selector.read(cx).items().iter().any(|item| item.is_missing)));
    view.settle();
    let (legacy, position) = selector.read_with(&view.cx, |selector, _| {
        let position = selector.visible().iter().position(|item| item.item.title == "legacy-site").unwrap();
        (selector.visible()[position].clone(), position)
    });
    assert!(legacy.is_missing && !legacy.item.is_enabled);
    assert_eq!(legacy.item.tags, ["Missing"]);
    assert!(
        selector
            .read_with(&view.cx, |selector, _| selector.items().iter().any(|i| i.item.title == "atlas (docs site)"))
    );
    // Missing rows offer only Remove.
    let commands: Vec<_> = legacy.item.actions.iter().map(|action| action.command.to_string()).collect();
    assert_eq!(commands, [ids::REMOVE_REPOSITORY]);
    // A click on it does nothing: the flyout stays and the checkout stays.
    let before =
        view.read(|workspace, cx| workspace.shell().read(cx).workspace().read(cx).session().map(|s| s.checkout_path()));
    view.click(&format!("selector:repository:row:{position}"));
    assert_eq!(flyout(&mut view), Some(FlyoutKind::Repository));
    let after =
        view.read(|workspace, cx| workspace.shell().read(cx).workspace().read(cx).session().map(|s| s.checkout_path()));
    assert_eq!(before, after);
}

#[sgd_selfcheck_macros::view_test]
fn choosing_another_repository_opens_it_and_closes_the_flyout(cx: &mut TestAppContext) {
    let header = Header::new("choose_repository");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "r", FlyoutKind::Repository);
    view.cx.simulate_input("atlas");
    view.press("enter");
    assert_eq!(flyout(&mut view), None, "choosing closes the flyout");
    assert!(
        view.wait_until(|workspace, cx| {
            workspace
                .shell()
                .read(cx)
                .workspace()
                .read(cx)
                .session()
                .is_some_and(|session| session.repository_name().starts_with("atlas"))
        }),
        "atlas did not open"
    );
}

// ------------------------------------------------------------------------------------------------ the worktree flyout

#[sgd_selfcheck_macros::view_test]
fn the_worktree_flyout_lists_five_rows_with_their_tags_actions_and_names(cx: &mut TestAppContext) {
    let header = Header::new("worktree_flyout");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "t", FlyoutKind::Worktree);
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).worktree_selector().clone());
    assert!(view.wait_until(|_, cx| selector.read(cx).items().len() >= 5 && !selector.read(cx).is_loading()));
    view.settle();
    let rows = selector.read_with(&view.cx, |selector, _| selector.visible().to_vec());
    assert_eq!(rows.len(), 5);
    let row = |path: &Path| rows.iter().find(|r| name_of(&r.tree.path) == name_of(path)).unwrap().clone();
    assert!(row(&header.main).item.tags.contains(&"Main".to_string()));
    assert!(row(&header.hotfix).item.tags.contains(&"Locked".to_string()));
    assert!(row(&header.old).item.tags.contains(&"Missing".to_string()));
    let commands = |item: &sgd_workspace::selectors::WorktreeItem| -> Vec<String> {
        item.item.actions.iter().map(|a| a.command.to_string()).collect()
    };
    // A Missing one can't be opened; "Move…" is where the person says where its folder is now.
    assert!(!row(&header.old).item.is_enabled);
    assert_eq!(commands(&row(&header.old)), [ids::MOVE_WORKTREE]);
    assert!(commands(&row(&header.main)).is_empty(), "the main checkout has no actions");
    assert_eq!(commands(&row(&header.hotfix)), [ids::UNLOCK_WORKTREE]);
    assert_eq!(commands(&row(&header.redirects)), [ids::LOCK_WORKTREE, ids::MOVE_WORKTREE, ids::DELETE_WORKTREE]);
    assert!(row(&header.review).item.detail.as_deref().is_some_and(|detail| detail.ends_with("(detached)")));

    // Rows are named by their text (QA D2), and the highlighted row's action buttons have names and tooltips.
    let tree = tree(&mut view);
    let list = tree.expect(Role::ListBox, "Worktrees");
    let names: Vec<_> = tree
        .descendants(list)
        .into_iter()
        .filter(|node| node.is(Role::ListBoxOption))
        .map(|node| node.name().to_string())
        .collect();
    let expected: Vec<_> = rows.iter().map(|row| row.item.accessible_name()).collect();
    assert_eq!(names, expected);

    // The highlight moves with Down; the highlighted row shows its actions: named, with a tooltip each.
    let position = rows.iter().position(|r| name_of(&r.tree.path) == name_of(&header.redirects)).unwrap();
    let current = selector.read_with(&view.cx, |selector, _| selector.highlighted_index()).unwrap();
    for _ in current..position {
        view.press("down");
    }
    assert_eq!(selector.read_with(&view.cx, |selector, _| selector.highlighted_index()), Some(position));
    let buttons = probe_ids(&mut view, &format!("selector:worktree:action:{position}:"));
    assert_eq!(buttons.len(), 3, "lock, move and delete");
    let tree = self::tree(&mut view);
    for name in ["Lock orchard-redirects", "Move orchard-redirects", "Delete orchard-redirects"] {
        tree.expect(Role::Button, name);
    }
    // One active row: only the highlighted row has its buttons (in the tree too). The pointer entering another row
    // highlights it, and the buttons go with it; leaving the flyout keeps them.
    assert_eq!(announced(&tree).len(), 3, "only the highlighted row's actions are announced: {:?}", announced(&tree));
    let hotfix = rows.iter().position(|r| name_of(&r.tree.path) == name_of(&header.hotfix)).unwrap();
    mouse_to(&mut view, &format!("selector:worktree:row:{hotfix}"));
    view.draw();
    assert_eq!(selector.read_with(&view.cx, |selector, _| selector.highlighted_index()), Some(hotfix));
    let hovered = self::tree(&mut view);
    assert_eq!(announced(&hovered), [format!("Unlock {}", name_of(&header.hotfix))], "the entered row's only");
    rest(&mut view);
    view.draw();
    assert_eq!(announced(&self::tree(&mut view)).len(), 1, "and they stay when the pointer leaves the flyout");
    // The Missing row is reached too, and has its one button.
    let old = rows.iter().position(|r| name_of(&r.tree.path) == name_of(&header.old)).unwrap();
    mouse_to(&mut view, &format!("selector:worktree:row:{old}"));
    view.draw();
    assert_eq!(announced(&self::tree(&mut view)), [format!("Move {}", name_of(&header.old))]);
    view.press("escape");
}

/// The names of the drawn row action buttons (Lock, Unlock, Move, Delete, Merge…).
fn announced(tree: &A11yTree) -> Vec<String> {
    tree.all(Role::Button)
        .into_iter()
        .map(|node| node.name().to_string())
        .filter(|name| ["Lock ", "Unlock ", "Move ", "Delete ", "Merge "].iter().any(|prefix| name.starts_with(prefix)))
        .collect()
}

/// The worktree flyout, open and read, with the row position of `path`.
fn worktree_flyout(
    view: &mut ViewHarness,
    path: &Path,
) -> (gpui::Entity<sgd_workspace::selectors::SelectorViewModel<sgd_workspace::selectors::WorktreeItem>>, usize) {
    open_flyout(view, "t", FlyoutKind::Worktree);
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).worktree_selector().clone());
    assert!(view.wait_until(|_, cx| selector.read(cx).items().len() >= 5 && !selector.read(cx).is_loading()));
    view.settle();
    let name = name_of(path);
    let position = selector.read_with(&view.cx, |selector, _| {
        selector.visible().iter().position(|r| name_of(&r.tree.path) == name).unwrap()
    });
    (selector, position)
}

#[sgd_selfcheck_macros::view_test]
fn a_rows_actions_stay_while_the_pointer_goes_to_them_and_until_it_enters_another_row(cx: &mut TestAppContext) {
    let header = Header::new("row_actions_stay");
    let mut view = header.open(cx, &header.main);
    let (selector, redirects) = worktree_flyout(&mut view, &header.redirects);
    let highlighted = |view: &mut ViewHarness| selector.read_with(&view.cx, |selector, _| selector.highlighted_index());
    assert_ne!(highlighted(&mut view), Some(redirects), "the flyout opens on the current worktree");
    let lock = format!("Lock {}", name_of(&header.redirects));
    let buttons = |view: &mut ViewHarness| announced(&self::tree(view));

    // The pointer enters the row by its name: the row is highlighted and its three buttons show.
    mouse_to(&mut view, &format!("selector:worktree:row:{redirects}"));
    view.draw();
    assert_eq!(highlighted(&mut view), Some(redirects));
    assert_eq!(buttons(&mut view).len(), 3, "{:?}", buttons(&mut view));
    // On its way to the Lock button and onto it, the row and its buttons stay (they vanished here before).
    let action = format!("selector:worktree:action:{redirects}:0");
    let (row_at, action_at) = (
        view.bounds(&format!("selector:worktree:row:{redirects}")).unwrap().center(),
        view.bounds(&action).unwrap().center(),
    );
    for step in 1..=4 {
        let at = row_at + (action_at - row_at) * (step as f32 / 4.);
        view.cx.simulate_mouse_move(at, None, Modifiers::none());
        view.cx.run_until_parked();
        view.draw();
        assert_eq!(highlighted(&mut view), Some(redirects), "step {step}");
        assert!(view.bounds(&action).is_some(), "the Lock button is still drawn at step {step}");
    }
    self::tree(&mut view).expect(Role::Button, &lock);

    // Leaving the row for the filter, the footer or outside the flyout changes nothing.
    for (place, probe) in [("the filter", "selector:worktree:filter"), ("the footer", "selector:worktree:footer:0")] {
        mouse_to(&mut view, probe);
        view.draw();
        assert_eq!(highlighted(&mut view), Some(redirects), "on {place}");
        assert!(buttons(&mut view).contains(&lock), "the buttons stay with the pointer on {place}");
    }
    rest(&mut view);
    view.draw();
    assert!(buttons(&mut view).contains(&lock), "the buttons stay with the pointer outside the flyout");
    // Typing in the filter (the keyboard) keeps the highlighted row's buttons.
    view.cx.simulate_input("redirects");
    view.cx.run_until_parked();
    view.draw();
    let redirects = highlighted(&mut view).expect("a match is highlighted");
    assert!(buttons(&mut view).contains(&lock), "typing keeps the buttons: {:?}", buttons(&mut view));

    // A click on the button runs it: the Lock dialog opens and the flyout closes; the worktree did not switch.
    view.click(&format!("selector:worktree:action:{redirects}:0"));
    assert_eq!(flyout(&mut view), None, "the action closes the flyout for its dialog");
    self::tree(&mut view).expect(Role::Dialog, &format!("Lock worktree {}", name_of(&header.redirects)));
    view.press("escape");
    view.settle();
    let open = view.shell.read_with(&view.cx, |shell, cx| {
        shell.workspace().read(cx).session().map(|session| name_of(Path::new(&session.checkout_path())))
    });
    assert_eq!(open, Some(name_of(&header.main)), "the click did not open the row's worktree");
    // The dialog gives the focus back to the chip of the flyout that opened it: the flyout's row is gone.
    assert_eq!(view.focused_name().as_deref(), Some("Worktree"));
}

#[sgd_selfcheck_macros::view_test]
fn the_buttons_move_to_the_row_the_pointer_enters_and_the_keyboard_continues_from_it(cx: &mut TestAppContext) {
    let header = Header::new("row_actions_move");
    let mut view = header.open(cx, &header.main);
    let (selector, redirects) = worktree_flyout(&mut view, &header.redirects);
    let hotfix =
        selector.read_with(&view.cx, |s, _| s.visible().iter().position(|r| name_of(&r.tree.path) == "orchard-hotfix"));
    let hotfix = hotfix.unwrap();
    mouse_to(&mut view, &format!("selector:worktree:row:{redirects}"));
    view.draw();
    mouse_to(&mut view, &format!("selector:worktree:row:{hotfix}"));
    view.draw();
    assert_eq!(announced(&self::tree(&mut view)), [format!("Unlock {}", name_of(&header.hotfix))]);
    // The keyboard moves on from the entered row, and the pointer resting on it does not take the highlight back.
    view.press("down");
    view.draw();
    let next = selector.read_with(&view.cx, |selector, _| selector.highlighted_index());
    assert_eq!(next, Some(hotfix + 1), "Down moves on from the row the pointer entered");
    view.press("escape");
}

// Issue: "the branch list needs type-to-search". The flyout has it; this checks the mouse route to it: a click on the
// chip leaves the focus in the filter field, so typing filters at once.
#[sgd_selfcheck_macros::view_test]
fn clicking_the_branch_chip_then_typing_filters_the_branches(cx: &mut TestAppContext) {
    let header = Header::new("branch_filter_click");
    let mut view = header.open(cx, &header.main);
    view.click("chip:branch");
    assert_eq!(flyout(&mut view), Some(FlyoutKind::Branch));
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).branch_selector().clone());
    assert!(view.wait_until(|_, cx| selector.read(cx).items().len() >= 5 && !selector.read(cx).is_loading()));
    view.settle();
    view.cx.simulate_input("clean");
    view.draw();
    let (names, highlighted) = selector.read_with(&view.cx, |selector, _| {
        let names: Vec<String> = selector.visible().iter().map(|row| row.branch.name.clone()).collect();
        (names, selector.highlighted().map(|row| row.branch.name.clone()))
    });
    assert_eq!(names, ["docs/cleanup"]);
    assert_eq!(highlighted.as_deref(), Some("docs/cleanup"), "the first match is highlighted");
    // A word inside a name finds it too ("redirect" is the second word of feature/redirect-table).
    view.press("backspace backspace backspace backspace backspace");
    view.cx.simulate_input("redirect");
    view.draw();
    let names: Vec<String> =
        selector.read_with(&view.cx, |s, _| s.visible().iter().map(|row| row.branch.name.clone()).collect());
    assert_eq!(names.first().map(String::as_str), Some("feature/redirect-table"), "{names:?}");
    view.press("escape");
    assert_eq!(flyout(&mut view), None);
}

// The rows arrive behind the cached ones (none on a first open), so the list is taller than in the frame before: a
// reveal measured with that frame once scrolled the current branch of a long list out of view, or the list to its end.
#[sgd_selfcheck_macros::view_test]
fn a_long_branch_list_opens_on_the_current_branch_and_the_arrows_keep_the_highlighted_row_whole(
    cx: &mut TestAppContext,
) {
    let header = Header::new("flyout_long");
    for n in 1..=4 {
        run(&header.main, &["branch", &format!("aa/branch-{n}")]);
        run(&header.main, &["branch", &format!("zz/branch-{n}")]);
    }
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    assert!(view.wait_until(|_, _| true));
    view.settle();
    // The branch rows, in order, from the screen reader's view: (position, name, count).
    let options = |view: &mut ViewHarness| -> Vec<(u64, String, u64)> {
        tree(view)
            .nodes()
            .iter()
            .filter(|node| node.role.contains("Option") && node.size.is_some_and(|size| size >= 14))
            .map(|node| (node.position.unwrap(), node.name().to_string(), node.size.unwrap()))
            .collect()
    };
    // A row is whole when its probe is not cut by the list's edges (35 px, or 46 with a second line).
    let whole = |view: &mut ViewHarness, position: u64| -> bool {
        view.bounds(&format!("selector:branch:row:{position}"))
            .is_some_and(|bounds| [35., 46.].contains(&f32::from(bounds.size.height)))
    };
    let rows = options(&mut view);
    let count = rows[0].2;
    let current = rows.iter().find(|(_, name, _)| name.starts_with("main,")).expect("main is listed").0;
    assert!(current >= 6 && current + 4 < count, "main is in the middle of the list: {rows:?}");
    let opened_at_the_top = |view: &mut ViewHarness, when: &str| {
        assert!(whole(view, 0), "{when}: the list is at its top: {:?}", probe_ids(view, "selector:branch:row:"));
        assert!(whole(view, current), "{when}: the current branch is whole");
        assert!(!whole(view, count - 1), "{when}: the list is longer than the flyout, its last row not shown yet");
    };
    opened_at_the_top(&mut view, "opened");

    // A first open: a frame of the empty list, then the rows.
    let bar = title_bar(&mut view);
    let model = view.cx.update(|_, cx| match &bar.read(cx).flyout.as_ref().expect("the flyout is open").view {
        FlyoutView::Branch(panel) => panel.read(cx).model().clone(),
        _ => panic!("the branch flyout is open"),
    });
    let items = view.cx.update(|_, cx| model.read(cx).items().to_vec());
    view.cx.update(|_, cx| model.update(cx, |model, cx| model.set_items(Vec::new(), None, cx)));
    view.settle();
    view.cx.update(|_, cx| model.update(cx, |model, cx| model.set_items(items, None, cx)));
    view.settle();
    opened_at_the_top(&mut view, "the rows arrived after a frame of the empty list");

    for _ in current..count - 1 {
        view.press("down");
    }
    assert!(whole(&mut view, count - 1), "the arrows scroll the last row into view, whole");
    assert!(!whole(&mut view, 0), "and the top rows out of it");
    for _ in 0..count - 1 {
        view.press("up");
    }
    assert!(whole(&mut view, 0), "back at the top, the first row is whole again");
    view.press("escape");
}

// A row's tooltip names the row and its buttons' tooltips what they do: on the way to a button the row's tooltip must
// not stay over it.
#[sgd_selfcheck_macros::view_test]
fn the_rows_tooltip_hides_when_the_pointer_reaches_its_button_which_then_shows_its_own(cx: &mut TestAppContext) {
    let header = Header::new("flyout_tooltips");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    assert!(view.wait_until(|_, _| true));
    view.settle();
    let wait = |view: &mut ViewHarness| {
        view.cx.executor().advance_clock(Duration::from_millis(600));
        view.cx.run_until_parked();
        view.settle();
    };
    mouse_to(&mut view, "selector:branch:row:0");
    wait(&mut view);
    let text = view.bounds("tooltip:text").expect("the row shows its tooltip");
    let button = view.bounds("selector:branch:action:0:0").expect("the row under the pointer has its button");
    assert!(!text.intersects(&button), "the row's tooltip {text:?} covers its button {button:?}");
    mouse_to(&mut view, "selector:branch:action:0:0");
    assert_eq!(view.bounds("tooltip:text"), None, "the row's tooltip hides when the pointer reaches its button");
    wait(&mut view);
    assert!(view.bounds("tooltip:text").is_some(), "the button shows its own tooltip");
    view.press("escape");
}

#[sgd_selfcheck_macros::view_test]
fn a_click_on_a_branch_rows_delete_never_chooses_the_row(cx: &mut TestAppContext) {
    let header = Header::new("row_action_click");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).branch_selector().clone());
    assert!(view.wait_until(|_, cx| {
        selector.read(cx).visible().iter().any(|row| row.branch.name == "docs/cleanup")
            && !selector.read(cx).is_loading()
    }));
    view.settle();
    let position = selector
        .read_with(&view.cx, |s, _| s.visible().iter().position(|row| row.branch.name == "docs/cleanup"))
        .unwrap();
    mouse_to(&mut view, &format!("selector:branch:row:{position}"));
    view.draw();
    self::tree(&mut view).expect(Role::Button, "Delete docs/cleanup");
    // (Compare, Merge, Delete)
    view.click(&format!("selector:branch:action:{position}:2"));
    self::tree(&mut view).expect(Role::Dialog, "Delete branch docs/cleanup?");
    view.press("escape");
    view.settle();
    assert_eq!(run(&header.main, &["branch", "--show-current"]).trim(), "main", "the row was not chosen");
    assert!(run(&header.main, &["branch", "--list", "docs/cleanup"]).contains("docs/cleanup"), "nothing was deleted");
}

#[sgd_selfcheck_macros::view_test]
fn the_flyouts_open_on_the_current_item_and_their_rows_keep_their_height(cx: &mut TestAppContext) {
    let header = Header::new("flyout_current");
    let mut view = header.open(cx, &header.main);
    open_checkout(&mut view, &header.redirects);
    for (key, kind, probe) in [
        ("r", FlyoutKind::Repository, "repository"),
        ("t", FlyoutKind::Worktree, "worktree"),
        ("b", FlyoutKind::Branch, "branch"),
    ] {
        open_flyout(&mut view, key, kind);
        // The rows are the cached ones until the read behind arrives; wait for at least two.
        assert!(view.wait_until(|_, _| true));
        view.settle();
        let rows = probe_ids(&mut view, &format!("selector:{probe}:row:"));
        assert!(rows.len() > 1, "the {probe} flyout shows its rows");
        // The highlight is on the current item, and that row is the one drawn selected (an option claims the focus).
        let tree = tree(&mut view);
        let list = match kind {
            FlyoutKind::Repository => "Repositories",
            FlyoutKind::Worktree => "Worktrees",
            FlyoutKind::Branch => "Branches",
        };
        let focused = tree.expect(Role::ListBox, list).value.clone();
        let current = match kind {
            FlyoutKind::Repository => "orchard",
            FlyoutKind::Worktree => "orchard-redirects",
            FlyoutKind::Branch => "feature/redirect-table",
        };
        assert!(
            focused.as_deref().is_some_and(|name| name.starts_with(current)),
            "the {probe} flyout opens on the current item {current}, not {focused:?}"
        );
        // Rows keep their height while the highlight moves: the actions that show on the highlighted row never make
        // it taller (a one-line row is 35 px, one with a second line 46 px).
        let heights = |view: &mut ViewHarness| -> Vec<(String, f32)> {
            probe_ids(view, &format!("selector:{probe}:row:"))
                .into_iter()
                .map(|id| {
                    let bounds = view.bounds(&id).unwrap();
                    (id, f32::from(bounds.size.height))
                })
                .collect()
        };
        let at_rest = heights(&mut view);
        for step in 0..at_rest.len().min(8) {
            view.press("down");
            let now = heights(&mut view);
            for (id, height) in &at_rest {
                if let Some((_, moved)) = now.iter().find(|(other, _)| other == id) {
                    assert_eq!(moved, height, "{id} changed height at step {step} in the {probe} flyout");
                }
            }
        }
        assert!(at_rest.iter().all(|(_, height)| *height == 35. || *height == 46.), "{at_rest:?}");
        view.press("escape");
        assert_eq!(flyout(&mut view), None);
    }
}

// ------------------------------------------------------------------------------------------------ the branch flyout

#[sgd_selfcheck_macros::view_test]
fn a_branch_checked_out_elsewhere_opens_that_worktree_with_a_notice(cx: &mut TestAppContext) {
    let header = Header::new("branch_routing");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).branch_selector().clone());
    assert!(view.wait_until(|_, cx| selector.read(cx).items().len() > 3 && !selector.read(cx).is_loading()));
    view.settle();
    let hotfix = selector
        .read_with(&view.cx, |selector, _| {
            selector.items().iter().find(|i| i.branch.name == "hotfix/redirects").cloned()
        })
        .expect("the hotfix branch");
    assert_eq!(hotfix.item.subtitle.as_deref(), Some("Checked out in orchard-hotfix"));
    assert!(hotfix.item.actions.iter().all(|action| action.command != ids::DELETE_BRANCH));
    // Typing moves the highlight to the first match; Enter routes to the worktree that has the branch.
    view.cx.simulate_input("hotfix/redirects");
    view.cx.run_until_parked();
    assert_eq!(
        selector.read_with(&view.cx, |selector, _| selector.highlighted().map(|item| item.item.key.clone())),
        Some("hotfix/redirects".to_string())
    );
    view.press("enter");
    assert_eq!(flyout(&mut view), None);
    assert!(
        view.wait_until(|workspace, cx| {
            let shell = workspace.shell().read(cx);
            shell
                .workspace()
                .read(cx)
                .session()
                .is_some_and(|session| name_of(Path::new(&session.checkout_path())) == "orchard-hotfix")
                && shell.operations().read(cx).notice().is_some_and(|n| n.contains("already checked out"))
        }),
        "the hotfix worktree did not open with its notice"
    );
    view.settle();
    // The chips show the routed worktree's names.
    let tree = tree(&mut view);
    assert_eq!(tree.expect(Role::Button, "Worktree").description.as_deref(), Some("orchard-hotfix"));
    assert_eq!(tree.expect(Role::Button, "Branch").description.as_deref(), Some("hotfix/redirects"));
}

/// The branch flyout over the built-in engine (no Git program): picking a branch moves the files, the status row says
/// "Switched to ...", and no Git command was tried.
#[sgd_selfcheck_macros::view_test]
fn picking_a_branch_switches_over_the_built_in_engine_without_a_git_program(cx: &mut TestAppContext) {
    let header = Header::new("native_switch");
    let git = sgd_core::Git::native(Vec::new());
    let mut view = ViewHarness::open_with_git(cx, &header.main, git.clone());
    assert!(header.main.join("docs/index.md").exists(), "main has the index page");
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).branch_selector().clone());
    assert!(view.wait_until(|_, cx| selector.read(cx).items().len() > 3 && !selector.read(cx).is_loading()));
    view.settle();
    view.cx.simulate_input("docs/cleanup");
    view.cx.run_until_parked();
    assert_eq!(
        selector.read_with(&view.cx, |selector, _| selector.highlighted().map(|item| item.item.key.clone())),
        Some("docs/cleanup".to_string())
    );
    let before = git.cli_attempts().len();
    view.press("enter");
    assert_eq!(flyout(&mut view), None);
    assert!(
        view.wait_until(|workspace, cx| {
            workspace.shell().read(cx).operations().read(cx).notice().is_some_and(|n| n == "Switched to docs/cleanup")
        }),
        "the switch did not report its result"
    );
    view.settle();
    assert_eq!(run(&header.main, &["branch", "--show-current"]).trim(), "docs/cleanup");
    assert!(!header.main.join("docs/index.md").exists(), "the branch has no index page: the file went");
    assert_eq!(run(&header.main, &["status", "--porcelain"]).trim(), "");
    let attempts = git.cli_attempts();
    assert!(attempts.len() == before, "the switch asked for no Git program: {:?}", &attempts[before..]);
    let tree = tree(&mut view);
    assert_eq!(tree.expect(Role::Button, "Branch").description.as_deref(), Some("docs/cleanup"));
}

#[sgd_selfcheck_macros::view_test]
fn a_footer_command_opens_its_dialog_in_the_same_frame_and_the_flyout_goes(cx: &mut TestAppContext) {
    let header = Header::new("footer_dialog");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    view.click("selector:branch:footer:0");
    // No wait: the dialog is there at the end of the click's frame, before any Git read behind it finished.
    assert_eq!(flyout(&mut view), None, "the flyout closes for the dialog");
    let tree = tree(&mut view);
    tree.expect(Role::Dialog, "New branch");
    view.press("escape");
    view.settle();
    view.click("chip:worktree");
    assert_eq!(flyout(&mut view), Some(FlyoutKind::Worktree));
    view.click("selector:worktree:footer:0");
    assert_eq!(flyout(&mut view), None);
    self::tree(&mut view).expect(Role::Dialog, "New worktree");
}

// C#: a footer command's `AccessText` ("C_lone…"): its help text names the key and Alt plus the letter presses it
// while the flyout is open.
#[sgd_selfcheck_macros::view_test]
fn a_footer_command_has_an_access_key_that_presses_it(cx: &mut TestAppContext) {
    // Access keys are not on macOS (as Avalonia: no mnemonics there), so there is nothing to press.
    if cfg!(target_os = "macos") {
        return;
    }
    let header = Header::new("footer_access");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "r", FlyoutKind::Repository);
    let help = tree(&mut view).expect(Role::Button, "Clone…").description.clone().unwrap_or_default();
    assert!(help.ends_with("(Alt+L)"), "{help}");
    view.press("alt-l");
    assert_eq!(flyout(&mut view), None, "the flyout closes for the dialog");
    assert_eq!(tree(&mut view).all(Role::Dialog).len(), 1, "Clone opened its dialog");
}

// ------------------------------------------------------------------------------------------------ writes

#[sgd_selfcheck_macros::view_test]
fn a_write_disables_the_chips_and_the_row_actions(cx: &mut TestAppContext) {
    let header = Header::new("write_disables");
    let mut view = header.open(cx, &header.main);
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let write =
        operations.update(&mut view.cx, |tracker, cx| tracker.start("Fetching…", OperationOptions::WRITE, cx).unwrap());
    view.draw();
    // Switching is off: a click on a chip opens nothing, and the keyboard shortcut neither.
    view.click("chip:worktree");
    assert_eq!(flyout(&mut view), None);
    view.press(&primary_shift("b"));
    assert_eq!(flyout(&mut view), None);
    let id = write.id();
    operations.update(&mut view.cx, |tracker, cx| tracker.complete(id, None, Vec::new(), cx));
    view.settle();
    view.click("chip:worktree");
    assert_eq!(flyout(&mut view), Some(FlyoutKind::Worktree));
    view.press("escape");
}

// ------------------------------------------------------------------------------------------------ lock through the dialog

#[sgd_selfcheck_macros::view_test]
fn lock_with_a_reason_through_the_dialog_then_unlock_with_real_git(cx: &mut TestAppContext) {
    let header = Header::new("lock_dialog");
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "t", FlyoutKind::Worktree);
    let selector = view.shell.read_with(&view.cx, |shell, cx| shell.title().read(cx).worktree_selector().clone());
    assert!(view.wait_until(|_, cx| selector.read(cx).items().len() >= 5 && !selector.read(cx).is_loading()));
    view.settle();
    let position = selector.read_with(&view.cx, |selector, _| {
        selector.visible().iter().position(|r| name_of(&r.tree.path) == "orchard-redirects").unwrap()
    });
    // Highlight the row, then press its Lock button.
    let current = selector.read_with(&view.cx, |selector, _| selector.highlighted_index()).unwrap();
    for _ in current..position {
        view.press("down");
    }
    view.click(&format!("selector:worktree:action:{position}:0"));
    assert_eq!(flyout(&mut view), None, "the action closes the flyout for its dialog");
    self::tree(&mut view).expect(Role::Dialog, "Lock worktree orchard-redirects");
    view.cx.simulate_input("On a removable drive");
    view.press("enter");
    assert!(
        view.wait_until(|_, _| {
            run(&header.main, &["worktree", "list", "--porcelain"]).contains("locked On a removable drive")
        }),
        "Git does not report the worktree locked with the reason: {}\n{}",
        run(&header.main, &["worktree", "list", "--porcelain"]),
        self::tree(&mut view).outline()
    );
    view.settle();
    // A flyout ignores a reopen within its guard after it closed (the press that dismissed it must not reopen it);
    // the dialog above ran faster than a person types, so wait the guard out (as the stash and submodule tests do).
    std::thread::sleep(super::REOPEN_GUARD + std::time::Duration::from_millis(50));
    // Unlock from the same row: now the row offers Unlock first.
    open_flyout(&mut view, "t", FlyoutKind::Worktree);
    assert!(view.wait_until(|_, cx| {
        selector
            .read(cx)
            .visible()
            .iter()
            .find(|r| name_of(&r.tree.path) == "orchard-redirects")
            .is_some_and(|row| row.item.actions.first().is_some_and(|action| action.command == ids::UNLOCK_WORKTREE))
    }));
    view.settle();
    let position = selector.read_with(&view.cx, |selector, _| {
        selector.visible().iter().position(|r| name_of(&r.tree.path) == "orchard-redirects").unwrap()
    });
    let current = selector.read_with(&view.cx, |selector, _| selector.highlighted_index()).unwrap();
    for _ in current..position {
        view.press("down");
    }
    view.click(&format!("selector:worktree:action:{position}:0"));
    assert!(
        view.wait_until(
            |_, _| !run(&header.main, &["worktree", "list", "--porcelain"]).contains("locked On a removable drive")
        ),
        "Unlock did not remove the lock"
    );
}

// ------------------------------------------------------------------------------------------------ the sync menu

#[sgd_selfcheck_macros::view_test]
fn down_on_the_sync_button_opens_the_menu_with_its_first_enabled_item_focused(cx: &mut TestAppContext) {
    let header = Header::new("sync_menu");
    let mut view = header.open(cx, &header.main);
    assert_eq!(sync_state(&mut view).verb, sgd_workspace::header::SyncVerb::Push);
    assert_eq!(sync_state(&mut view).counts, "↑1");
    let title_bar = title_bar(&mut view);
    let primary_focus = title_bar.read_with(&view.cx, |title_bar, _| title_bar.primary_focus.clone());
    view.cx.update(|window, cx| window.focus(&primary_focus, cx));
    view.cx.run_until_parked();
    view.press("down");
    assert!(menu_open(&mut view), "Down on the sync button opens the menu");
    // Five items (and the separator before the last); the keyboard is in the menu: Down highlights the first.
    let menu = title_bar.read_with(&view.cx, |title_bar, _| title_bar.sync_menu.clone());
    let labels: Vec<_> = menu.read_with(&view.cx, |menu, _| menu.items().iter().map(|i| i.label.to_string()).collect());
    assert_eq!(labels, ["Fetch", "Pull", "Push", "Download LFS files", "Rewrite remote branch…"]);
    // The first enabled item is highlighted as the menu opens (no extra Down).
    let tree = tree(&mut view);
    assert_eq!(tree.expect(Role::Menu, "Sync options").value.as_deref(), Some("Fetch"));
    for label in &labels {
        tree.expect(Role::MenuItem, label);
    }
    // Escape closes it and the focus goes back to the sync button (without opening the commits card).
    view.press("escape");
    assert!(!menu_open(&mut view));
    assert!(view.cx.update(|window, _| primary_focus.is_focused(window)), "focus returns to the sync button");
    view.advance(Duration::from_millis(1_500));
    assert!(!card_open(&mut view), "the focus the menu hands back is not a visit");
    // Ctrl+Shift+Y opens it too.
    view.press(&primary_shift("y"));
    assert!(menu_open(&mut view), "Ctrl+Shift+Y opens the sync menu");
    view.press("escape");
    assert!(!menu_open(&mut view));
    // Rewrite is disabled on main (it is ahead only), with the reason as its tooltip.
    let rewrite = view.cx.update(|_, cx| crate::views::command::command(ids::REWRITE_REMOTE, cx));
    assert!(!rewrite.enabled);
    assert!(rewrite.tooltip.contains("push instead"), "{}", rewrite.tooltip);
}

#[sgd_selfcheck_macros::view_test]
fn the_chevron_segment_opens_the_menu_and_a_chosen_item_runs_its_command(cx: &mut TestAppContext) {
    let header = Header::new("sync_menu_click");
    let mut view = header.open(cx, &header.main);
    mouse_to(&mut view, "sync:menu-button");
    view.advance(Duration::from_millis(750));
    assert!(view.bounds("tooltip:text").is_some(), "hovering the chevron shows the shortcut");
    assert!(!card_open(&mut view), "the commits card belongs to the primary button");
    view.click("sync:menu-button");
    assert!(menu_open(&mut view));
    view.draw();
    assert!(view.bounds("tooltip:text").is_none(), "opening the menu dismisses its tooltip");
    assert!(view.bounds("menu:sync.fetch").is_some(), "Fetch is actually painted");
    let chevron = tree(&mut view);
    let options = chevron.expect(gpui::Role::Button, "Sync options");
    assert_eq!(options.description.as_deref(), Some("Fetch, pull, push or rewrite the remote branch"));
    assert_eq!(options.expanded, Some(true));
    // Fetch (the first item) runs and the menu closes.
    let menu = title_bar(&mut view).read_with(&view.cx, |title_bar, _| title_bar.sync_menu.clone());
    view.cx.update(|window, cx| menu.update(cx, |menu, cx| menu.choose(ids::FETCH, window, cx)));
    view.cx.run_until_parked();
    assert!(!menu_open(&mut view), "a chosen item closes the menu");
    assert!(
        view.wait_until(|workspace, cx| {
            workspace.shell().read(cx).operations().read(cx).notice().is_some_and(|notice| notice == "Fetch completed")
        }),
        "Fetch did not run: {:?}",
        view.read(|workspace, cx| workspace.shell().read(cx).operations().read(cx).notice().map(|n| n.to_string()))
    );
    // A click outside closes it. The menu ignores a reopen within its guard after it closed, and the local fetch above
    // can finish inside it on a fast machine: wait the guard out.
    std::thread::sleep(super::REOPEN_GUARD + std::time::Duration::from_millis(50));
    view.click("sync:menu-button");
    assert!(menu_open(&mut view));
    // Outside the menu and below the title bar: on macOS a press on the title bar's empty part starts a window move,
    // which GPUI's test window does not implement.
    view.click_at(700., 400.);
    assert!(!menu_open(&mut view));
}

// C#: the menu items carry the registry's access text ("_Fetch"): the letter is underlined, the help text says
// "(Alt+F)", and typing the letter while the menu is open chooses the item.
#[sgd_selfcheck_macros::view_test]
fn the_sync_menu_names_its_access_keys_and_typing_a_letter_chooses_the_item(cx: &mut TestAppContext) {
    // Access keys are not on macOS (as Avalonia: no mnemonics there), so there is nothing to press.
    if cfg!(target_os = "macos") {
        return;
    }
    let header = Header::new("sync_menu_access");
    let mut view = header.open(cx, &header.main);
    view.click("sync:menu-button");
    assert!(menu_open(&mut view));
    let tree = tree(&mut view);
    for (item, key) in [("Fetch", "Alt+F"), ("Pull", "Alt+P"), ("Push", "Alt+U"), ("Rewrite remote branch…", "Alt+R")]
    {
        let help = tree.expect(Role::MenuItem, item).description.clone().unwrap_or_default();
        assert!(help.ends_with(&format!("({key})")), "{item}: {help}");
    }
    // A letter that is no item's key does nothing; F runs Fetch and closes the menu.
    view.press("x");
    assert!(menu_open(&mut view));
    view.press("f");
    assert!(!menu_open(&mut view), "the letter chose Fetch");
    assert!(
        view.wait_until(|workspace, cx| {
            workspace.shell().read(cx).operations().read(cx).notice().is_some_and(|notice| notice == "Fetch completed")
        }),
        "Fetch did not run"
    );
}

/// "Download LFS files" is in the sync menu; its letter runs it, also where there is nothing to get.
#[sgd_selfcheck_macros::view_test]
fn the_sync_menu_offers_download_lfs_files(cx: &mut TestAppContext) {
    if cfg!(target_os = "macos") {
        return;
    }
    let header = Header::new("sync_menu_lfs");
    let mut view = header.open(cx, &header.main);
    view.click("sync:menu-button");
    let help = tree(&mut view).expect(Role::MenuItem, "Download LFS files").description.clone().unwrap_or_default();
    assert!(help.ends_with("(Alt+D)"), "{help}");
    view.press("d");
    assert!(!menu_open(&mut view), "the letter chose it");
    assert!(
        view.wait_until(|workspace, cx| {
            let operations = workspace.shell().read(cx).operations().read(cx);
            operations.notice().is_some_and(|notice| notice == "No LFS files to download")
        }),
        "the download did not run"
    );
}

// ------------------------------------------------------------------------------------------------ the commits card

#[sgd_selfcheck_macros::view_test]
fn resting_on_the_sync_button_opens_the_card_under_the_group_and_leaving_closes_it(cx: &mut TestAppContext) {
    let header = Header::new("card_hover");
    let mut view = header.open(cx, &header.main);
    mouse_to(&mut view, "sync:primary");
    view.advance(Duration::from_millis(340));
    assert!(!card_open(&mut view), "the card opens after 350 ms");
    view.advance(Duration::from_millis(20));
    assert!(card_open(&mut view));
    assert!(view.wait_until(|workspace, cx| {
        let card = workspace.shell().read(cx).title().read(cx).sync_card().read(cx);
        !card.is_reading() && !card.content().sections.is_empty()
    }));
    view.settle();
    // Under the sync group with the right edges aligned, 440 px wide.
    let group = view.bounds("sync:group").unwrap();
    let card = view.bounds("sync:card").expect("the card is drawn");
    // 440 px with its 1 px borders: the probe is inside them.
    assert_eq!(f32::from(card.size.width), 438.);
    assert!(card.top() >= group.bottom(), "the card is under the group");
    assert!((f32::from(card.right() - group.right())).abs() <= 2., "right edges aligned: {card:?} {group:?}");
    // It did not take the focus, and its texts are in the accessibility tree.
    let tree = tree(&mut view);
    assert!(tree.focused().is_none_or(|node| !node.name().contains("commit")), "the card has no focus");
    let texts: Vec<_> = tree.all(Role::Label).iter().filter_map(|node| node.value.clone()).collect();
    assert!(texts.iter().any(|t| t == "1 commit to push to origin/main"), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("Link the redirect notes")), "{texts:?}");
    // The primary segment has no tooltip of its own; its help text is the card's sentence.
    assert_eq!(tree.expect(Role::Button, "Push").description.as_deref(), Some("1 commit to push to origin/main"));

    // Over the card (also where it has no text) it stays open; leaving both closes it 150 ms later.
    let at = point(card.left() + px(4.), card.top() + card.size.height / 2.);
    view.cx.simulate_mouse_move(at, None, Modifiers::none());
    view.advance(Duration::from_millis(500));
    assert!(card_open(&mut view), "the card stays open while the pointer is over it, also where it has no text");
    rest(&mut view);
    view.advance(Duration::from_millis(140));
    assert!(card_open(&mut view));
    view.advance(Duration::from_millis(20));
    assert!(!card_open(&mut view), "leaving the segment and the card closes it 150 ms later");
    assert!(view.bounds("sync:card").is_none());
}

#[sgd_selfcheck_macros::view_test]
fn escape_and_a_click_elsewhere_dismiss_the_card_and_it_reopens_after_the_pointer_comes_back(cx: &mut TestAppContext) {
    let header = Header::new("card_dismiss");
    let mut view = header.open(cx, &header.main);
    mouse_to(&mut view, "sync:primary");
    view.advance(Duration::from_millis(360));
    assert!(card_open(&mut view));
    view.press("escape");
    assert!(!card_open(&mut view), "Escape closes the card");
    view.advance(Duration::from_millis(600));
    assert!(!card_open(&mut view), "after Escape it does not reopen while the pointer stays");
    rest(&mut view);
    mouse_to(&mut view, "sync:primary");
    view.advance(Duration::from_millis(360));
    assert!(card_open(&mut view), "it reopens when the pointer comes back");

    // A click elsewhere closes it, and the click still lands (the History tab opens History).
    view.click("tab:history");
    assert!(!card_open(&mut view), "a click elsewhere closes the card");
    assert!(
        view.wait_until(|workspace, cx| workspace.shell().read(cx).workspace().read(cx).view()
            == sgd_workspace::workflow::WorkspaceView::History),
        "the click did not land"
    );
    view.click("tab:changes");

    // Never together with the menu.
    mouse_to(&mut view, "sync:primary");
    view.advance(Duration::from_millis(360));
    assert!(card_open(&mut view));
    view.command(ids::SHOW_SYNC_MENU);
    assert!(menu_open(&mut view));
    assert!(!card_open(&mut view), "opening the menu closes the card");
    rest(&mut view);
    mouse_to(&mut view, "sync:primary");
    view.advance(Duration::from_millis(700));
    assert!(!card_open(&mut view), "the card does not open while the menu is open");
    view.press("escape");
    assert!(!menu_open(&mut view));
    view.advance(Duration::from_millis(800));
    assert!(!card_open(&mut view), "the menu handing the pointer back does not open the card");
}

#[sgd_selfcheck_macros::view_test]
fn keyboard_focus_on_the_sync_button_opens_the_card_after_600_ms_and_leaving_closes_it(cx: &mut TestAppContext) {
    let header = Header::new("card_focus");
    let mut view = header.open(cx, &header.main);
    let title_bar = title_bar(&mut view);
    let (primary_focus, settings_focus) = title_bar
        .read_with(&view.cx, |title_bar, _| (title_bar.primary_focus.clone(), title_bar.settings_focus.clone()));
    // Focus events reach listeners only while the window is active.
    view.cx.update(|window, _| window.activate_window());
    view.cx.run_until_parked();
    // A key press makes the next focus a keyboard focus (a click's focus is not a visit).
    view.press("f24");
    view.cx.update(|window, cx| window.focus(&settings_focus, cx));
    view.cx.update(|window, cx| window.focus(&primary_focus, cx));
    view.cx.run_until_parked();
    view.advance(Duration::from_millis(590));
    assert!(!card_open(&mut view));
    view.advance(Duration::from_millis(20));
    assert!(card_open(&mut view), "keyboard focus on the segment opens the card after 600 ms");
    view.advance(Duration::from_millis(400));
    assert!(card_open(&mut view), "it stays open while the focus stays");
    view.cx.update(|window, cx| window.focus(&settings_focus, cx));
    view.cx.run_until_parked();
    view.advance(Duration::from_millis(160));
    assert!(!card_open(&mut view), "focus leaving the segment closes it");
}

#[sgd_selfcheck_macros::view_test]
fn a_click_on_the_segment_closes_the_card_and_its_verb_still_runs(cx: &mut TestAppContext) {
    let header = Header::new("card_click");
    let mut view = header.open(cx, &header.main);
    mouse_to(&mut view, "sync:primary");
    view.advance(Duration::from_millis(360));
    assert!(card_open(&mut view));
    // Push: the fixture's main is 1 ahead of its local bare origin.
    view.click("sync:primary");
    assert!(!card_open(&mut view), "a click on the segment closes the card");
    assert!(
        view.wait_until(|_, _| run(&header.main, &["rev-parse", "HEAD"]) == run(&header.origin, &["rev-parse", "main"])),
        "the verb did not run"
    );
    view.advance(Duration::from_millis(800));
    assert!(!card_open(&mut view), "after the click it stays closed while the pointer stays");
}

#[sgd_selfcheck_macros::view_test]
fn a_diverged_branch_shows_both_sections_and_the_card_stays_inside_the_minimum_window(cx: &mut TestAppContext) {
    let header = Header::new("card_diverged");
    let mut view = header.open(cx, &header.main);
    open_checkout(&mut view, &header.redirects);
    assert_eq!(sync_state(&mut view).verb, sgd_workspace::header::SyncVerb::Diverged);
    view.cx.simulate_resize(size(px(1040.), px(608.)));
    view.settle();
    mouse_to(&mut view, "sync:primary");
    view.advance(Duration::from_millis(360));
    assert!(card_open(&mut view));
    assert!(view.wait_until(|workspace, cx| {
        let card = workspace.shell().read(cx).title().read(cx).sync_card().read(cx);
        !card.is_reading() && card.content().sections.len() == 2
    }));
    view.settle();
    let tree = tree(&mut view);
    let texts: Vec<_> = tree.all(Role::Label).iter().filter_map(|node| node.value.clone()).collect();
    assert!(texts.contains(&"2 commits on origin/feature/redirect-table".to_string()), "{texts:?}");
    assert!(texts.contains(&"1 commit to push to origin/feature/redirect-table".to_string()), "{texts:?}");
    assert!(texts.contains(&"Merge or rebase in a terminal, then push.".to_string()), "{texts:?}");
    let window = window_bounds(&mut view);
    let card = view.bounds("sync:card").unwrap();
    let group = view.bounds("sync:group").unwrap();
    assert!(inside(window, card), "at 1040×608 the card is inside the window: {card:?}");
    assert_eq!(f32::from(card.size.width), 438.);
    assert!((f32::from(card.right() - group.right())).abs() <= 2.);
    // The short IDs never wrap: every ID cell is one line high and as wide as its column (C#: `TextWrapping` none).
    let ids = view.probes("sync:card:id:");
    assert_eq!(ids.len(), 3, "one ID per commit row: {ids:?}");
    for id in ids {
        let cell = view.bounds(&id).unwrap();
        assert!(f32::from(cell.size.height) < 20., "{id} is on one line: {cell:?}");
    }
}

// ------------------------------------------------------------------------------------------------ small windows and closing

#[sgd_selfcheck_macros::view_test]
fn on_a_small_working_area_the_sync_button_settings_and_window_controls_stay_inside(cx: &mut TestAppContext) {
    let header = Header::new("small_screen");
    let mut view = header.open(cx, &header.main);
    for scale in [1., 1.5, 2.] {
        view.cx.simulate_scale_factor_change(scale);
        view.cx.simulate_resize(size(px(960.), px(520.)));
        view.settle();
        let window = window_bounds(&mut view);
        let mut probes = vec!["sync:primary", "sync:menu-button", "settings", "chip:worktree"];
        if super::chrome::Chrome::current().shows_caption_buttons() {
            probes.extend(["caption:minimize", "caption:close"]);
        }
        for probe in probes {
            let bounds = view.bounds(probe).unwrap_or_else(|| panic!("{probe} is not drawn"));
            assert!(inside(window, bounds), "{probe} {bounds:?} is inside the 960 px window");
        }
        // The chips narrowed and left the drag region its 32 px.
        let branch = view.bounds("chip:branch").unwrap();
        let group = view.bounds("sync:group").unwrap();
        assert!(branch.right() + px(32.) <= group.left() + px(0.5));
        let tree = tree(&mut view);
        tree.expect(gpui::Role::Button, "Sync options");
    }
}

#[sgd_selfcheck_macros::view_test]
fn closing_waits_for_a_write_that_must_finish_and_the_window_closes_itself_afterwards(cx: &mut TestAppContext) {
    let header = Header::new("close_guard");
    let mut view = header.open(cx, &header.main);
    let operations = view.shell.read_with(&view.cx, |shell, _| shell.operations().clone());
    let commit = operations.update(&mut view.cx, |tracker, cx| {
        tracker.start("Committing…", OperationOptions::UNCANCELLABLE_WRITE, cx).unwrap()
    });
    // The close request (the caption button and the system frame's button both end in `request_close`) is refused.
    let title = view.shell.read_with(&view.cx, |shell, _| shell.title().clone());
    let closed = view.cx.update(|window, cx| request_close(&title, window, cx));
    assert!(!closed, "closing waits for a write that must finish");
    let text = operations.read_with(&view.cx, |tracker, _| {
        tracker.running().iter().map(|operation| operation.text().to_string()).collect::<Vec<_>>()
    });
    assert_eq!(text, ["Committing… · closing when done"]);
    let id = commit.id();
    let guard = view.shell.read_with(&view.cx, |shell, cx| {
        shell.title().read(cx).actions().expect("the header's actions").read(cx).close_guard().clone()
    });
    assert!(guard.read_with(&view.cx, |guard, _| guard.is_close_pending()));
    // The menu's Quit and Close Window ask the same guard.
    for ask in [crate::platform::app_menu::quit, crate::platform::app_menu::close_active] {
        view.cx.update(|_, cx| cx.defer(ask));
        view.cx.run_until_parked();
        assert_eq!(view.cx.windows().len(), 1);
    }
    // The write ends: the window closes itself (the guard ran the close action) and nothing waits any more.
    operations.update(&mut view.cx, |tracker, cx| tracker.complete(id, None, Vec::new(), cx));
    common::drain(&mut view.cx, 150);
    assert!(!guard.read_with(&view.cx, |guard, _| guard.is_close_pending()));
    assert_eq!(view.cx.windows().len(), 0, "the window is still there");
}

/// A window with a staged file and the message "Made at the end", closed by `ask` when the commit has just begun.
struct ClosedDuringCommit {
    view: ViewHarness,
    checkout: PathBuf,
    /// What stood in the message box when the window went.
    message_at_the_end: Rc<RefCell<Option<String>>>,
    _went: gpui::Subscription,
    _sandbox: Sandbox,
}

impl ClosedDuringCommit {
    fn new(cx: &mut TestAppContext, name: &str, refuse: bool, ask: fn(&mut ViewHarness)) -> ClosedDuringCommit {
        let sandbox = Sandbox::new(name);
        let checkout = sandbox.repository("repo", &[("a.txt", "one\n")]);
        sandbox.write(&checkout, "a.txt", "two\n");
        run(&checkout, &["add", "a.txt"]);
        if refuse {
            // (without `sh` the engine refuses by itself)
            let hook = sandbox.write(&checkout, ".git/hooks/pre-commit", "#!/bin/sh\necho 'not today' >&2; exit 1\n");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let _ = hook;
        }
        let mut view = ViewHarness::open(cx, &checkout);
        let composer = view.shell.read_with(&view.cx, |shell, _| shell.composer().clone());
        let ready = composer.clone();
        assert!(common::pump(&mut view.cx, move |cx| ready.read_with(cx, |composer, _| composer.has_identity())));
        composer.update(&mut view.cx, |composer, cx| composer.set_message("Made at the end", cx));
        view.settle();
        let message_at_the_end: Rc<RefCell<Option<String>>> = Rc::default();
        let went = {
            let seen = message_at_the_end.clone();
            view.cx.update(|_, cx| {
                cx.on_window_closed(move |cx, _| *seen.borrow_mut() = Some(composer.read(cx).message().to_string()))
            })
        };
        let actions = view.shell.read_with(&view.cx, |shell, _| shell.changes_actions().clone());
        view.cx.update(|_, cx| actions.update(cx, |actions, cx| actions.commit(cx)).detach());
        assert!(view.read(|workspace, cx| workspace.shell().read(cx).operations().read(cx).is_writing()));
        ask(&mut view);
        assert_eq!(view.cx.windows().len(), 1, "the window did not wait for the commit");
        ClosedDuringCommit { view, checkout, message_at_the_end, _went: went, _sandbox: sandbox }
    }

    fn subject(&self) -> String {
        run(&self.checkout, &["log", "-1", "--format=%s"]).trim().to_string()
    }

    /// The commit was not made: the window is still there, with the message and the staged file.
    fn stays(&mut self) {
        self.view.settle();
        common::drain(&mut self.view.cx, 300);
        assert_eq!(self.view.cx.windows().len(), 1, "the window closed over a commit that was not made");
        assert_ne!(self.subject(), "Made at the end");
        let message =
            self.view.read(|workspace, cx| workspace.shell().read(cx).composer().read(cx).message().to_string());
        assert_eq!(message, "Made at the end");
        assert_eq!(run(&self.checkout, &["diff", "--cached", "--name-only"]).trim(), "a.txt");
    }
}

/// As the window's own button and the system's Close do.
fn by_the_button(view: &mut ViewHarness) {
    let title = view.shell.read_with(&view.cx, |shell, _| shell.title().clone());
    assert!(!view.cx.update(|window, cx| request_close(&title, window, cx)));
}

/// Cmd+Q on macOS.
fn by_quit(view: &mut ViewHarness) {
    view.cx.update(|_, cx| cx.defer(crate::platform::app_menu::quit));
}

/// Close right after Commit: the commit is made, then the window goes. By then the message has left the box; it would
/// come back at the next start and be committed twice.
#[sgd_selfcheck_macros::view_test]
fn closing_right_after_commit_makes_the_commit_and_forgets_its_message(cx: &mut TestAppContext) {
    for (name, ask) in [("close_commit_button", by_the_button as fn(&mut ViewHarness)), ("close_commit_quit", by_quit)]
    {
        let mut closed = ClosedDuringCommit::new(cx, name, false, ask);
        // (asked twice, it is still one close)
        ask(&mut closed.view);
        assert!(common::pump(&mut closed.view.cx, |cx| cx.windows().is_empty()), "{name}: the window never went");
        assert_eq!(closed.subject(), "Made at the end", "{name}");
        assert_eq!(closed.message_at_the_end.borrow().as_deref(), Some(""), "{name}");
    }
}

#[sgd_selfcheck_macros::view_test]
fn the_window_stays_when_the_commit_it_waited_for_is_refused(cx: &mut TestAppContext) {
    let mut closed = ClosedDuringCommit::new(cx, "close_commit_refused", true, by_quit);
    closed.stays();
    assert!(closed.view.read(|workspace, cx| workspace.shell().read(cx).operations().read(cx).has_error()));
}

#[sgd_selfcheck_macros::view_test]
fn the_window_stays_when_the_person_cancels_the_commit_it_waited_for(cx: &mut TestAppContext) {
    let mut closed = ClosedDuringCommit::new(cx, "close_commit_cancelled", false, by_the_button);
    let operations = closed.view.shell.read_with(&closed.view.cx, |shell, _| shell.operations().clone());
    let text = operations.read_with(&closed.view.cx, |tracker, _| tracker.running()[0].text().to_string());
    assert_eq!(text, "Committing… · closing when done");
    assert!(operations.update(&mut closed.view.cx, |tracker, cx| tracker.cancel(cx)), "Cancel is not offered");
    closed.stays();
    let notice = operations.read_with(&closed.view.cx, |tracker, _| tracker.notice().cloned());
    assert_eq!(notice.as_deref(), Some("Cancelled"));
}

/// The app quits during a commit and nobody was asked. Nothing in the window follows the commit any more; its message is
/// forgotten all the same. (`sgd_app/tests/quit_during_a_write.rs` has the real end.)
#[sgd_selfcheck_macros::view_test]
fn a_quit_during_a_commit_forgets_the_message_of_the_commit_it_waited_for(cx: &mut TestAppContext) {
    let closed = ClosedDuringCommit::new(cx, "quit_commit", false, |_| ());
    let drafts = closed.view.shell.read_with(&closed.view.cx, |shell, cx| shell.composer().read(cx).drafts().clone());
    closed.view.cx.quit();
    let file = std::fs::read_to_string(drafts.file().expect("the drafts have a file")).unwrap_or_default();
    assert_eq!(closed.subject(), "Made at the end", "the quit waits for a commit that needs no longer");
    assert!(!file.contains("Made at the end"), "it would be committed twice: {file}");
}

#[sgd_selfcheck_macros::view_test]
fn the_app_icon_is_the_open_project_page_command_left_of_the_chip(cx: &mut TestAppContext) {
    let header = Header::new("app_icon");
    let mut view = header.open(cx, &header.main);
    let command = view.cx.update(|_, cx| crate::views::command::command(workspace_commands::OPEN_PROJECT_PAGE, cx));
    assert_eq!(command.label, "Simple Git Desktop on GitHub");
    if super::chrome::Chrome::current().shows_app_icon() {
        let icon = view.bounds("app-icon").expect("the app icon is drawn");
        let chip = view.bounds("chip:repository").unwrap();
        assert!(icon.right() <= chip.left() + px(0.5));
        tree(&mut view).expect(Role::Button, "Simple Git Desktop on GitHub");
        // Exercise the real edge of the button without opening a browser on the machine.
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let recorder = calls.clone();
        let commands = view.shell.read_with(&view.cx, |shell, _| shell.commands().clone());
        commands.update(&mut view.cx, |commands, cx| {
            commands.set_handler(
                workspace_commands::OPEN_PROJECT_PAGE,
                sgd_workspace::commands::CommandHandler::new(move |_, _| recorder.set(recorder.get() + 1)),
                cx,
            );
        });
        view.draw();
        let at = point(icon.right() - px(3.), icon.center().y);
        let away = point(icon.right() + px(3.), icon.center().y);
        view.cx.simulate_mouse_move(at, None, Modifiers::none());
        view.cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::none());
        view.cx.simulate_mouse_move(away, gpui::MouseButton::Left, Modifiers::none());
        view.cx.simulate_mouse_up(away, gpui::MouseButton::Left, Modifiers::none());
        view.draw();
        assert_eq!(calls.get(), 0);
        view.click_at(at.x.as_f32(), at.y.as_f32());
        assert_eq!(calls.get(), 1);
        assert!(flyout(&mut view).is_none());
        assert_eq!(view.bounds("app-icon"), Some(icon));
    }
}

#[sgd_selfcheck_macros::view_test]
fn settings_responds_once_at_the_edge_and_never_opens_on_an_aborted_press(cx: &mut TestAppContext) {
    let header = Header::new("settings_press");
    let mut view = header.open(cx, &header.main);
    let dialog =
        |view: &mut ViewHarness| view.read(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).is_open());
    let focus = title_bar(&mut view).read_with(&view.cx, |title, _| title.settings_focus.clone());
    for (scale, reduced) in [(1., false), (1.5, false), (2., true)] {
        view.cx.update(|_, cx| cx.set_reduce_motion(reduced));
        view.cx.simulate_scale_factor_change(scale);
        view.cx.simulate_resize(size(px(1040.), px(608.)));
        view.settle();
        let before = view.bounds("settings").unwrap();
        let edge = point(before.left() + px(2.), before.center().y);
        let away = point(before.center().x, before.bottom() + px(15.));
        view.cx.simulate_mouse_move(edge, None, Modifiers::none());
        view.cx.simulate_mouse_down(edge, gpui::MouseButton::Left, Modifiers::none());
        view.draw();
        assert_eq!(view.bounds("settings"), Some(before));
        assert!(!dialog(&mut view));
        view.cx.simulate_mouse_move(away, gpui::MouseButton::Left, Modifiers::none());
        view.cx.simulate_mouse_up(away, gpui::MouseButton::Left, Modifiers::none());
        view.draw();
        assert!(!dialog(&mut view));
        view.click_at(edge.x.as_f32(), edge.y.as_f32());
        assert!(dialog(&mut view), "a press at the edge runs on release");
        view.press("escape");
        assert!(!dialog(&mut view));
        view.cx.update(|window, cx| window.focus(&focus, cx));
        view.press("space");
        assert!(dialog(&mut view));
        view.press("escape");
        assert!(!dialog(&mut view));
        assert_eq!(view.bounds("settings"), Some(before));
    }
}

#[cfg(target_os = "linux")]
#[sgd_selfcheck_macros::view_test]
fn the_title_follows_the_frame_the_compositor_provides(cx: &mut TestAppContext) {
    let header = Header::new("title_decorations");
    let mut view = header.open(cx, &header.main);
    let handle = view.cx.update(|window, _| window.window_handle());
    for client in [false, true, false] {
        let decorations =
            if client { gpui::Decorations::Client { tiling: Default::default() } } else { gpui::Decorations::Server };
        view.cx.simulate_window_decorations_change(handle, decorations);
        view.cx.run_until_parked();
        for button in ["caption:minimize", "caption:maximize", "caption:close"] {
            assert_eq!(view.bounds(button).is_some(), client, "{button} in {decorations:?}");
        }
        assert!(view.bounds("chip:repository").is_some());
        assert!(view.bounds("settings").is_some());
    }
}

#[sgd_selfcheck_macros::view_test]
fn window_moves_start_on_the_two_rows_and_chips_but_never_on_actions(cx: &mut TestAppContext) {
    use gpui::MouseButton;

    let header = Header::new("title_gestures");
    let mut view = header.open(cx, &header.main);
    let title = title_bar(&mut view);
    let manual = super::chrome::Chrome::current().moves_by_hand();
    let pending = |view: &ViewHarness| title.read_with(&view.cx, |title, _| title.drag.pending());
    let release = point(px(500.), px(150.));
    let before_sync = view.bounds("sync:group").unwrap().left() - px(16.);
    let title_gap = point(before_sync, px(21.));
    let status_gap = point(px(510.), px(56.));
    let chip = view.bounds("chip:repository").unwrap().center();
    let mut presses = vec![(title_gap, manual), (status_gap, manual), (chip, manual)];
    for id in [
        "settings",
        "status:terminal",
        "status:folder",
        "sync:primary",
        "sync:menu-button",
        "app-icon",
        "caption:minimize",
        "caption:maximize",
        "caption:close",
    ] {
        if let Some(bounds) = view.bounds(id) {
            presses.push((bounds.center(), false));
        }
    }
    for (position, expected) in presses {
        view.cx.simulate_mouse_move(position, None, Modifiers::none());
        view.cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
        assert_eq!(pending(&view), expected, "press at {position:?}");
        // Release outside controls, but on the same plain row for a background press.
        let up = if position == title_gap || position == status_gap { position } else { release };
        if up != position {
            view.cx.simulate_mouse_move(up, None, Modifiers::none());
        }
        view.cx.simulate_mouse_up(up, MouseButton::Left, Modifiers::none());
        assert!(!pending(&view), "released press at {position:?}");
    }
    view.cx.simulate_mouse_move(chip, None, Modifiers::none());
    view.cx.simulate_mouse_down(chip, MouseButton::Left, Modifiers::none());
    view.cx.simulate_mouse_move(chip + point(px(2.), px(1.)), MouseButton::Left, Modifiers::none());
    view.cx.simulate_mouse_up(chip, MouseButton::Left, Modifiers::none());
    view.cx.run_until_parked();
    assert!(title.read_with(&view.cx, |title, _| title.flyout.is_some()));
    assert!(!pending(&view));
}

/// Windows records the native button only when GPUI propagates the press. The release must
/// reach Windows too, so minimize, maximize/restore and close can each complete exactly once.
#[cfg(windows)]
#[sgd_selfcheck_macros::view_test]
fn windows_caption_buttons_pass_both_halves_of_the_click_to_windows(cx: &mut TestAppContext) {
    use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let header = Header::new("caption_hit");
    let mut view = header.open(cx, &header.main);
    for id in ["caption:close", "caption:minimize", "caption:maximize"] {
        let position = view.bounds(id).expect("caption button").center();
        let button = MouseButton::Left;
        let modifiers = Modifiers::none();
        view.cx.simulate_mouse_move(position, None, modifiers);
        let press = PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        });
        let release = PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 });
        for event in [press, release] {
            let passed = view.cx.update(|window, cx| window.dispatch_event(event, cx).propagate);
            assert!(passed, "{id} swallowed a native Windows click");
        }
    }
}

#[sgd_selfcheck_macros::view_test]
fn tab_shows_a_ring_on_the_chips_and_the_sync_button(cx: &mut TestAppContext) {
    let header = Header::new("title_rings");
    let mut view = header.open(cx, &header.main);
    let controls = [
        ("chip:repository:ring", "chip:repository"),
        ("chip:worktree:ring", "chip:worktree"),
        ("chip:branch:ring", "chip:branch"),
        ("sync:primary:ring", "sync:primary"),
        ("sync:menu-button:ring", "sync:menu-button"),
    ];
    for (ring, _) in controls {
        assert_eq!(view.bounds(ring), None, "{ring} before the keyboard is used");
    }
    let mut seen = std::collections::HashSet::new();
    for _ in 0..30 {
        view.press("tab");
        for (ring, control) in controls {
            if let Some(bounds) = view.bounds(ring) {
                let control = view.bounds(control).expect("the control is drawn");
                assert!(bounds.contains(&control.center()), "{ring}: {bounds:?} around {control:?}");
                seen.insert(ring);
            }
        }
    }
    assert_eq!(seen.len(), controls.len(), "Tab showed only {seen:?}");
}

/// Escape and a choice in a title popup give the focus back to the chip that opened it.
#[sgd_selfcheck_macros::view_test]
fn a_title_popup_returns_the_focus_to_its_chip(cx: &mut TestAppContext) {
    let header = Header::new("popup_focus");
    let mut view = header.open(cx, &header.main);
    for (key, kind, ring) in [
        ("r", FlyoutKind::Repository, "chip:repository:ring"),
        ("t", FlyoutKind::Worktree, "chip:worktree:ring"),
        ("b", FlyoutKind::Branch, "chip:branch:ring"),
    ] {
        view.settle();
        open_flyout(&mut view, key, kind);
        view.press("escape");
        assert_eq!(flyout(&mut view), None);
        assert!(view.bounds(ring).is_some(), "Escape: {ring}");
    }
    // A choice: the current branch, chosen with Enter, only closes the popup.
    view.settle();
    // (a popup dismissed a moment ago is not opened again at once: `REOPEN_GUARD`)
    std::thread::sleep(std::time::Duration::from_millis(250));
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    view.press("enter");
    view.settle();
    assert_eq!(flyout(&mut view), None, "Enter chooses and closes");
    assert!(view.bounds("chip:branch:ring").is_some(), "a choice: the chip");
}

/// What a flyout covers is not reached through it: a right press there opened the diff's menu (with "Stage hunk").
#[sgd_selfcheck_macros::view_test]
fn a_right_press_on_a_flyout_does_not_reach_the_diff_under_it(cx: &mut TestAppContext) {
    let header = Header::new("header_flyout_cover");
    std::fs::write(header.main.join("README.md"), "# orchard\n".to_string() + &"more\n".repeat(40)).unwrap();
    let mut view = header.open(cx, &header.main);
    let shown = |workspace: &crate::workspace::Workspace, cx: &gpui::App| {
        workspace.changes_comparison().is_some_and(|pane| pane.read(cx).document_rows(cx).is_some())
    };
    assert!(view.wait_until(shown), "no comparison is shown");
    view.settle();
    let right = |view: &mut ViewHarness, at| {
        view.cx.simulate_mouse_move(at, None, Modifiers::none());
        view.cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::none());
        view.cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::none());
        view.settle();
        view.cx.update(|_, cx| crate::kit::popup_open(cx))
    };
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    let rows = probe_ids(&mut view, "selector:branch:row:");
    let row = view.bounds(rows.last().expect("a branch row")).unwrap();
    let at = point(row.right() - px(20.), row.center().y);
    assert!(!right(&mut view, at), "the diff's menu opened through the flyout");
    assert_eq!(flyout(&mut view), Some(FlyoutKind::Branch));
    view.press("escape");
    view.settle();
    assert!(right(&mut view, at), "the diff is not under the point, so this test says nothing");
}

/// With the keyboard alone: Tab goes through the highlighted row's buttons and the footer and stays in the flyout, and
/// Enter on the bin asks to delete the branch.
#[sgd_selfcheck_macros::view_test]
fn tab_reaches_a_rows_buttons_and_the_footer(cx: &mut TestAppContext) {
    let header = Header::new("header_flyout_tab");
    common::run(&header.main, &["branch", "done-with"]);
    let mut view = header.open(cx, &header.main);
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    view.cx.simulate_input("done");
    view.settle();
    let focused = |view: &mut ViewHarness| {
        let tree = A11yTree::of(&mut view.cx);
        tree.focused().map(|node| node.name().to_string()).unwrap_or_default()
    };
    let mut seen = Vec::new();
    for _ in 0..8 {
        view.press("tab");
        assert_eq!(flyout(&mut view), Some(FlyoutKind::Branch), "Tab left the flyout: {seen:?}");
        seen.push(focused(&mut view));
    }
    assert!(seen.iter().any(|name| name.starts_with("Delete")), "{seen:?}");
    assert!(seen.iter().any(|name| name.starts_with("New branch")), "{seen:?}");
    view.press("shift-tab");
    assert_eq!(flyout(&mut view), Some(FlyoutKind::Branch), "Shift+Tab left the flyout");
    // Escape on a button closes the flyout, and the keyboard is back on the chip that opened it.
    while !focused(&mut view).starts_with("New branch") {
        view.press("tab");
    }
    view.press("escape");
    assert_eq!(flyout(&mut view), None);
    assert_eq!(focused(&mut view), "Branch");
    // (the guard against the press that closed the list reopening it)
    std::thread::sleep(super::REOPEN_GUARD);
    open_flyout(&mut view, "b", FlyoutKind::Branch);
    view.cx.simulate_input("done");
    view.settle();
    while !focused(&mut view).starts_with("Delete") {
        view.press("tab");
    }
    view.press("enter");
    assert!(view.wait_until(|workspace, cx| workspace.shell().read(cx).dialogs().read(cx).current().is_some()));
}
