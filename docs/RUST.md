# The Rust/GPUI port: layout and rules

The app is being moved from .NET/Avalonia (`src/`) to Rust on GPUI, Zed's UI framework (`crates/`). The read-only
proof of concept passed the speed gate against 0.34.3 (start-up 59–83 % faster, History and file selection 65–76 %
faster, refresh 26 % faster, private memory 47–55 % lower; `artifacts/bench/g1b`). This file is the contract for
everyone porting the rest. AGENTS.md still applies in full, in particular "Keep the user's data out of it" and
"Working on someone else's machine".

## Branches and worktrees

- `gpui/main` is the integration branch, in a worktree of its own beside the checkout (for example
  `../sgd-wt/main`). Only the lead merges into it.
- Each task has its own branch `gpui/<topic>` from `gpui/main` and its own worktree (`../sgd-wt/<topic>`), with its
  own `target\`. Several agents build at once: run `pwsh -NoProfile -File tools/gpui/wait-memory.ps1` before every
  cargo command, use `CARGO_BUILD_JOBS=3` and one cargo command at a time.
- `main` stays the C# release line until the Rust app reaches parity; then the C# projects are removed.
- Nothing is pushed. The licence is GPL-3.0-or-later (Zed's crates are GPL); it is in place on `gpui/main`
  (37be653) and reaches `main` with this work.

## Crates

| Crate | Holds | Depends on GPUI |
| --- | --- | --- |
| `sgd_core` | Git: process runner, reads, writes, transport, helpers, in-process libgit2 routes. Port of `src/SimpleGit.Core`. | no |
| `sgd_model` | Comparison documents: alignment, rows, inline changes. Port of `Workspace/Comparison`. | no |
| `sgd_workspace` | Application logic without rendering: settings, commands, rules, formatting, the operation tracker, dialogs' models, workflows and view models as GPUI entities. Port of `src/SimpleGit.Workspace`. | yes, not `ui`/`theme` |
| `sgd_app` | The binary: views and elements, theme, platform implementations, bench driver, self-checks. Port of `src/SimpleGit.Desktop`. | yes |
| `sgd_trace` | Bench trace (contract v1, `tools/README.md`). | yes |

Rules of thumb: a type that a view only displays lives in `sgd_workspace`; anything that draws lives in `sgd_app`;
anything that runs Git lives in `sgd_core`. `sgd_workspace` never imports `ui`, `theme` or a `Render` impl.

The crates' version (`[workspace.package] version` in `Cargo.toml`) is the product version, the same as `<Version>`
in `src/SimpleGit.Desktop/SimpleGit.Desktop.csproj` while both apps exist: the update check, About and Copy
diagnostics read it (`CARGO_PKG_VERSION`), and a lower one would offer the current release as an update.

## Porting

- Port faithfully: the same behaviour, Git arguments, messages, limits, guards and order of steps as the C# file.
  When you deviate, say why in a comment and in your report. Keep the C# names (snake_case), so `HistoryWorkflow.cs`
  becomes `history_workflow.rs` and `ReadPreviewDiffLinesAsync` becomes `read_preview_diff_lines`.
- Every Rust module starts with a doc comment naming the C# file(s) it ports.
- `sgd_core`: blocking functions, called from GPUI background threads. A long operation takes `&Cancel` (a cloneable
  token; cancelling kills the Git process tree, as `ProcessTree.cs`) and reports progress through
  `&dyn Fn(Progress)`. Errors are `anyhow::Result` with `GitError` (message, exit code) as the source, matching the
  C# error text. `impl Git` is split across modules by topic (`stash.rs`, `cherry_pick.rs`, ...); shared model types
  go in `model.rs`.
- `sgd_workspace`: C# view models become GPUI entities (`Entity<T>`, `cx.notify()`, `EventEmitter`). C#
  `Task.Run` becomes `cx.background_spawn`; "the latest request wins" is a stored `Task<()>` that is replaced
  (dropping cancels) plus a generation number; a result is applied in `this.update(cx, ...)` right after
  `sgd_workspace::latency::draw_main_soon()`, so it is drawn at once instead of at the next vsync tick. Pure rules
  and formatting are plain functions.
- Architecture rules from AGENTS.md carry over unchanged: nothing blocks the UI thread; caches are bounded; writes go
  through the operation tracker and re-check `same_checkout` / `can_still_write` after a dialog; dialogs open in the
  same frame (load behind them); commands carry a label, tooltip and gesture; OS code sits behind traits; the update
  check is the only network access and never runs in tests or in the Store edition.
- Settings use the same JSON file and folder as the C# app (`SimpleGitDesktop`, `SIMPLE_GIT_DESKTOP_SETTINGS_PATH`),
  so users keep their settings.
- Views take every colour from `sgd_app::palette::Palette` (`Palette::get(cx)`), never a literal. `palette.rs` is
  generated with the C# theme by `python design/generate_palette.py` from `design/palette.json`: a new colour is a new
  token there (and a pair in `design/contrast-checks.json`, checked by `design/check_contrast.py`), then regenerate.
- Views match the C# app: the same layout, spacing (4/8/12/16 px), texts, tooltips, accessible names and states,
  as `docs/DESIGN.md` describes and the C# `.axaml` files implement. Look at your renders (light and dark, the
  minimum window 1040 × 608, long names) with `tools/gpui/capture.cs`, which runs the app on a private desktop.
- To render a dialog without clicking: `SGD_SHOW_DIALOG=<name>[,<name>]` opens a sample dialog (`dialogs/samples.rs`
  lists the names: `clone`, `new-worktree`, `confirm-destructive`, `commit-editor`, `cherry-pick`, ...), and
  `SGD_RUN_COMMAND=<id>[,<id>]` runs a command (`settings.open`, `repository.settings`, `settings.identities`,
  `settings.githubAccounts`), both 1.5 s after the window opens. `capture.cs` posts keys without real modifiers on
  Windows (the app reads Ctrl and Shift with `GetKeyState`), so open dialogs that need a shortcut this way; put a
  `wait` between a `click` and the `type` that follows it.

## Tests

- `sgd_core`: integration tests in `crates/sgd_core/tests/<topic>.rs` (one binary per file, `mod common;`), against
  real Git in temporary repositories. `tests/common/mod.rs` is the port of Core.Tests' `Sandbox.cs`: `common::git()`
  gives a `Git` for the test executable (`SIMPLE_GIT_DESKTOP_TEST_GIT` or `Git::find`), `Sandbox::new("test_name")`
  a folder deleted on drop with `init`, `write`, `commit`, and `common::run` / `run_with` / `run_input` run the
  test's Git. The harness sets a private `HOME` once per binary, before any test starts Git, as the C# module
  initializer does. Tests run in parallel threads of one process: nowhere else may a test call
  `std::env::set_var`; give per-command variables to `run_with`.
- `sgd_workspace`: unit tests for pure code; entity tests with `gpui::TestAppContext` (`gpui` with
  `features = ["test-support"]` in `[dev-dependencies]`).
- Port the C# tests that cover what you port, keeping their names in snake_case, and say which ones you left out.
- Test data uses fictional names and `example.com` addresses.

## Views

The window is `sgd_app::workspace::Workspace` (C#: `MainWindow`). It only composes: the layout, the tab switch, the
dialog host, the window's keys and the bench's hooks. Every area of the C# window is a module under
`crates/sgd_app/src/views/`, mirroring `src/SimpleGit.Desktop/Views/`.

### Module map

| Area | Rust | C# |
| --- | --- | --- |
| Window, layout, keys, bench hooks | `workspace.rs` | `MainWindow.axaml(.cs)` |
| Title, chips, flyout, sync button, caption buttons, app icon | `views/title_bar/` (`mod.rs`, `chip.rs`, `selector.rs`, `sync_button.rs`, `sync_card.rs`, `caption.rs`, `app_icon.rs`) | `TitleBar.axaml`, `Controls/SelectorPanel.axaml`, `SyncCard.axaml` |
| Status row | `views/status_bar/` (`mod.rs`, `location.rs`, `live.rs`, `notice.rs`, `back.rs`) | `StatusBar.axaml` |
| Sidebar tab strip | `views/sidebar.rs` | `Sidebar.axaml` (top row) |
| Changes tab | `views/changes/` (`mod.rs`, `lists.rs`, `conflicts.rs`, `composer.rs`, `identity_picker.rs`, `commit_button.rs`) | `Sidebar.axaml` (`ChangesPane`), `ChangesView.axaml`, `ComposerView.axaml` |
| Stash | `views/stash/` (`stash_row.rs`, `stash_pane.rs`) | `Sidebar.axaml` (`StashRow`), `StashView.axaml` |
| Submodules | `views/submodules/` (`submodules_row.rs`, `submodules_pane.rs`, `detail.rs`) | `Sidebar.axaml` (`SubmodulesRow`), `SubmodulesView.axaml`, `SubmoduleDetailView.axaml` |
| Cherry-pick banner | `views/cherry_pick_banner.rs` | `CherryPickBannerView.axaml` |
| History tab | `views/history/` (`mod.rs`, `branch_row.rs`, `search.rs`, `commit_list.rs`, `selection_bar.rs`, `files.rs`) | `HistoryView.axaml` |
| Comparison | `comparison/` (unchanged) | `ComparisonPane.axaml`, `Controls/DiffView.cs` |
| Welcome | `views/welcome.rs` | `WelcomeView.axaml` |
| Sidebar seam and splitter | `views/splitter.rs` | `MainWindow.axaml` (`SidebarSplitter`) |
| Shared row pieces | `views/rows.rs` | the `StatusKind` brushes, `ViewState` overlay |
| Command binding, bounds probes, test harness | `views/command.rs`, `views/probe.rs`, `views/test_support.rs` | `Input/CommandBinder.cs`, the self-checks' lookups |
| Dialogs, controls, text box, drawing helpers | `dialogs/`, `controls/`, `text_input.rs`, `kit.rs` (unchanged) | `Views/Dialogs`, `Theme/Controls.axaml` |

### Entities and components

- **An area that changes on its own is an entity** (`Render`) that reads its view models while it renders. The
  big ones are cached GPUI views, embedded with `views::area(&entity, Area::area_style())`: the status row
  (`StatusBar`), the Changes tab (`ChangesTab`) and the History tab (`HistoryTab`). A cached view is drawn again only
  when it, or a view inside it, is notified, or when its bounds change, so a frame that scrolls the diff or opens
  a flyout does not render the lists. **A cached view does not follow the entities it reads by itself**: its
  constructor calls `views::redraw_on(&model, cx)` for every view model it shows (the `ViewState`s and the command
  registry included). Forgetting one leaves stale data on screen.
- **The title bar is an entity but not cached**: GPUI does not replay a cached view's window control areas
  (`window_control_area`: the drag region, the caption buttons), so a cached title would stop moving the window.
- **Views with state of their own** (a flyout, a text box, a scroll position, focus) are entities too: `Selector`,
  `StashPane`, `SubmodulesPane`, `SubmoduleDetailView`, `CherryPickBannerView`. Inside an area they are embedded
  uncached (`.child(entity)`).
- **Everything else is a component**: a `RenderOnce` struct (`SidebarTabs`) or a function returning an element
  (rows, chips, the composer, the stash row). The area that draws it passes it the data.
- **A view only reads view models and calls their methods or commands.** No Git, no rules, no formatting of its
  own: if a view needs a decision, the view model gets a method (and a test in `sgd_workspace`).

### Commands

`views/command.rs` is the port of `CommandBinder`. `element.bind_command(id, cx)` gives a clickable element the
command's tooltip (its description and gesture, or why it is disabled) and runs the command on click through
`CommandRegistry::execute`, which checks `can_execute` again. `command::command(id, cx)` returns a `CommandView` (label,
description, tooltip, gesture, enabled, visible) for controls that draw a state from it, such as the pager's muted
chevrons; `command::execute(id, window, cx)` runs one from a mouse-down or a key handler. The registry is the window's
global (`dialogs::DialogCommands`). When the accessibility layer lands, it sets the accessible name (label), help text
(description) and accelerator key (gesture) in `bind_command`, so every bound control gets them. Hard-coded tooltips on
command buttons are a bug.

### Bounds probes

`kit::probe(id)` (defined in `views/probe.rs`) records its parent's window bounds under `id` for the bench, the view
tests and the self-checks: `tab:changes`, `tab:history`, `refresh`, `unstaged:<i>`, `staged:<i>`, `commit:<i>`,
`file:<i>`, `diff:next`. Name new probes `<thing>` or `<list>:<index>` and keep the existing ones on the same targets
(the bench clicks them). An area wraps its content in `probe_scope(cx.entity_id(), ...)`, and the window's render
calls `UiBounds::begin_frame` with the areas it shows, so only what the latest frame drew is in the map even when a
cached area was reused. Probes in an entity nested in an area belong to the area's scope; such an entity must not
be cached itself.

### Focus and keys

The window's root owns the focus handle of the lists (`SgWorkspace` key context): Up and Down go to the shown tab's
`move_selection`, and every other key reaches `CommandRegistry::dispatch_keystroke` (C#: `KeyboardShortcuts`),
except while a dialog is open. F6 and Shift+F6 move focus between that handle and the shown comparison pane. A
flyout returns focus to the root handle when it closes (`TitleBar::new` takes it); dialogs return focus themselves
(`DialogHost`). A view's own keys are GPUI actions bound in its key context with a `bind_keys` called from
`app::run` (see `title_bar::selector`).

### Test harness

`views/test_support.rs` (`#[cfg(test)]`) gives `ViewHarness::open(cx, &checkout)`: the real window over a real shell
on a disposable checkout, in a `VisualTestContext`, with a private Git configuration (sgd_workspace's
`tests/common`, included by path, with `Sandbox`), temporary settings with `CheckForUpdates` off, a `ManualClock`
(`advance`) and no HTTP client. Helpers: `wait_until`, `settle`, `draw`, `read`, `bounds`, `probes`, `click` (the
middle of a probe), `click_at`, `press` (GPUI keystrokes; `primary()` is "ctrl" or "cmd"), `command`. The test window
draws after every change, so probes are those of the latest frame. `views/view_tests.rs` has two examples. Put an
area's tests in `views/<area>/tests.rs` (`#[cfg(test)] mod tests;`), named after what the user sees, as the
equivalents of that area's C# self-checks. Run them with
`cargo test -p sgd_app --profile dev-opt --lib views::`.

### Ownership for the view agents

Each agent owns its files and touches `workspace.rs` and `views/mod.rs` for at most a line or two (a field and its
place in the layout). Every stub starts with `//! TODO(port): <C# file>` and names the view model it binds; stubs draw
nothing, so the window looks as before until they are ported.

| Agent | Owns | Stubs to port (C#) |
| --- | --- | --- |
| A: title bar, selectors, sync card, window chrome | `views/title_bar/*` | `sync_card.rs` (`SyncCard.axaml`); the sync menu's commands and the chips' actions in `sync_button.rs`, `mod.rs`, `selector.rs` (`TitleBar.axaml`, `SelectorPanel.axaml`); the submodule's parent in the repository chip |
| B: Changes, composer, conflicts | `views/changes/*`, `views/rows.rs` | `identity_picker.rs` (`ComposerView.axaml`'s identity flyout), `commit_button.rs` (`CommitButton` states), `conflicts.rs` (`Sidebar.axaml`'s `ConflictTools`, `CherryPickNote`; conflict rows in `lists.rs`, `ChangesView.axaml`), the message editor in `composer.rs` |
| C: stash, submodules, cherry-pick banner | `views/stash/*`, `views/submodules/*`, `views/cherry_pick_banner.rs` | `stash_pane.rs` (`StashView.axaml`), `submodules_row.rs` (`SubmodulesRow`), `submodules_pane.rs` (`SubmodulesView.axaml`), `detail.rs` (`SubmoduleDetailView.axaml`), `cherry_pick_banner.rs` (`CherryPickBannerView.axaml`) |
| D: History, comparison toolbar | `views/history/*`, `comparison/mod.rs` (header and toolbar; agree on `comparison/view.rs` with whoever owns the diff) | `search.rs` (`SearchBox`, Clear search, `MarksLegend`), `branch_row.rs` (`BranchRow`, `OtherBranchNote`), `selection_bar.rs` (`SquashBar`, the context menu); `ParentPicker` in `files.rs` |
| E: status row, welcome, keyboard and focus | `views/status_bar/*`, `views/welcome.rs`, `views/sidebar.rs`, `views/splitter.rs`, the Keys section of `workspace.rs` | `notice.rs` (`NoticeButtons`), `back.rs` (`BackToSuperprojectButton`), `live.rs` (`Busy`, `Error` details), `welcome.rs` (`WelcomeView.axaml`), `splitter.rs` (`SidebarSplitter`), the tab order and focus rules (`KeyboardShortcuts`) |

`views/command.rs`, `views/probe.rs`, `views/test_support.rs` and `views/mod.rs` are shared: change them in a commit of
their own and say so in the report.

## Commands

```sh
cargo build -p <crate> --profile dev-opt        # day to day; --release for benches only
cargo test -p <crate> --profile dev-opt
cargo clippy -p <crate> --all-targets --profile dev-opt -- -D warnings
cargo fmt --all --check                         # rustfmt.toml: 120 columns
```

A full GPUI build takes 5–10 minutes the first time in a new worktree. Run one heavy build or test run at a time.

`.github/workflows/rust.yml` runs the format check, then clippy and the tests of the whole workspace (`--workspace
--locked --profile dev-opt`) on Windows x64, Linux x64 and macOS on Apple silicon. `Cargo.lock` must be up to date:
a dependency change commits the lock file with it.

## Commits

One topic per commit, subject in the AGENTS.md style with the area first (`Core: stash list and apply`). Agents end
their commit messages with their model's `Co-Authored-By` trailer. Commit with the repository's configured identity.
