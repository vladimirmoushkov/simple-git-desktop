# Rust and GPUI development guide

Simple Git Desktop 1.0 uses Rust and GPUI in `crates/`. See the [RC1 measurements](perf/GPUI.md) for
the comparison with 0.34.3 and GitHub Desktop. Follow [AGENTS.md](../AGENTS.md), especially
"Keep the user's data out of it" and "Working on someone else's machine".

## Branches and worktrees

- `main` now contains the Rust edition. The former `gpui/main` integration branch was merged in PR #1.
- Branch from `main` in a dedicated worktree with its own `target\`. On the maintainer's Windows machine,
  run `pwsh -NoProfile -File tools/gpui/wait-memory.ps1` before each Cargo command, use
  `CARGO_BUILD_JOBS=3` and run one Cargo command at a time.
- `c_sharp/main` preserves the C# tree before the merge. The C# sources on `main` still support
  comparison tests and packaging tools.
- The Rust edition is licensed under GPL-3.0-or-later. Release candidates are tagged on the verified integration commit.

## Crates

| Crate | Holds | Depends on GPUI |
| --- | --- | --- |
| `sgd_core` | Git: process runner, reads, writes, transport, helpers, in-process libgit2 routes. Port of `src/SimpleGit.Core`. | no |
| `sgd_model` | Comparison documents: alignment, rows, inline changes. Port of `Workspace/Comparison`. | no |
| `sgd_workspace` | Application logic without rendering: settings, commands, rules, formatting, the operation tracker, dialogs' models, workflows and view models as GPUI entities. Port of `src/SimpleGit.Workspace`. | yes, without views |
| `sgd_app` | The binary: views and elements, theme, platform implementations, bench driver, self-checks. Port of `src/SimpleGit.Desktop`. | yes |
| `sgd_trace` | Bench trace (contract v1, `tools/README.md`). | yes |

Rules of thumb: a type that a view only displays lives in `sgd_workspace`; anything that draws lives in `sgd_app`;
anything that runs Git lives in `sgd_core`. `sgd_workspace` never has a `Render` impl or anything that draws.

The crates' version (`[workspace.package] version` in `Cargo.toml`) is the product version: the update check, About,
Copy diagnostics and the packages read it (`CARGO_PKG_VERSION`). The Rust edition is version 1.0 (pre-releases
`1.0.0-rc.N`, written `rc.N` so that rc.10 sorts after rc.2, and ordered before 1.0.0 as Semantic Versioning orders
them); the C# app stays at 0.34.3 and gets no further release.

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
- Line staging (`sgd_core/src/line_staging.rs`) writes the index only with `git apply --cached`. For an untracked
  file, first check its exact path with `git ls-files --others --exclude-standard -z`, then cut a creation patch
  from `git diff --no-index` against `/dev/null`. Rolling back an intent-to-add could remove another client's staged file.
- `sgd_workspace`: C# view models become GPUI entities (`Entity<T>`, `cx.notify()`, `EventEmitter`). C#
  `Task.Run` becomes `cx.background_spawn`; "the latest request wins" is a stored `Task<()>` that is replaced
  (dropping cancels) plus a generation number; a result is applied in `this.update(cx, ...)` right after
  `sgd_workspace::latency::draw_main_soon()`, so it is drawn at once instead of at the next vsync tick. Pure rules
  and formatting are plain functions.
- The task that ends a tracked operation is never owned by a dialog, a menu or a view: such an owner can go while the
  operation runs, its task is dropped with it, and the operation then never ends (writing and closing the window stay
  blocked). Let the work run detached and let the owner only wait for its result (`run_clone`, Repository settings'
  `run_work`). Ending the operation before a stored task is replaced or dropped is the other way (the list reads).
- Architecture rules from AGENTS.md carry over unchanged: nothing blocks the UI thread; caches are bounded; writes go
  through the operation tracker and re-check `same_checkout` / `can_still_write` after a dialog; dialogs open in the
  same frame (load behind them); commands carry a label, tooltip and gesture; OS code sits behind traits; the update
  check is the only network access and never runs in tests or in the Store edition.
- Clone with progress transfers into a private folder with `git clone --no-checkout --no-hardlinks`. Core can clean
  up that transfer without changing a local source's object permissions. The dialog never empties the destination.
  At Finishing, Core rechecks the destination, moves only `.git` and runs `git checkout --no-overwrite-ignore HEAD --`
  there if HEAD names a commit. Cancel ends with the transfer. A checkout failure leaves the repository in place.
- Settings use the same JSON file and folder as the C# app (`SimpleGitDesktop`, `SIMPLE_GIT_DESKTOP_SETTINGS_PATH`),
  so users keep their settings.
- Views take every colour from `sgd_app::palette::Palette` (`Palette::get(cx)`), never a literal. `palette.rs` is
  generated with the C# theme by `python design/generate_palette.py` from `design/palette.json`: a new colour is a new
  token there (and a pair in `design/contrast-checks.json`, checked by `design/check_contrast.py`), then regenerate.
- Views match the C# app: the same layout, spacing (4/8/12/16 px), texts, tooltips, accessible names and states,
  as `docs/DESIGN.md` describes and the C# `.axaml` files implement (accessibility: see "Accessibility" below). Look at your renders (light and dark, the
  minimum window 1040 × 608, long names) with `tools/gpui/capture.cs`, which runs the app on a private desktop.
- To render a dialog, a flyout or a status-row state without clicking, use `--shots` (see "Headless self-checks and
  renders"): its scenes open the sample dialogs of `dialogs/samples.rs` (`NAMES`), run commands and put the status row
  into the states of `views/status_bar/demo.rs` (`STATES`). The `SGD_SHOW_DIALOG`, `SGD_RUN_COMMAND` and
  `SGD_STATUS_DEMO` environment variables are gone. `tools/gpui/capture.cs` stays for what needs real input
  (a drag, the UI Automation tree).

## Accessibility

Screen readers (Narrator and NVDA on Windows, VoiceOver on macOS, Orca on Linux) must hear what they hear in the C#
app: the same names, roles, help texts, states and announcements. GPUI builds an AccessKit tree, but only of
elements that have **both an id and a role**, and only while an assistive client is connected. A bare string, or a
`div` without an id and a role, is not in the tree.

The rule for every view:

- Every element a user operates has an id, a role and a name. Icon buttons also have a tooltip, and the tooltip is
  the name.
- Texts a screen reader should reach (messages, hints, field labels, notes, a dialog's subtitle) are text nodes:
  `a11y::text(id, text)` instead of a bare string.
- Ids are unique in the window: GPUI panics on a duplicate in debug builds and drops the node silently in release
  (and `dev-opt`). In a loop use `(name, index)`; for a text, `a11y::text_id(kind, &text)`.
- Take the names from the `.axaml` file you port: `AutomationProperties.Name` is the name, `HelpText` the help text,
  `LiveSetting` a live region. A command-bound control takes them from its command, as C#'s `CommandBinder` does.

Helpers, in `sgd_app::controls::a11y` (its module doc has the full C# → AccessKit → UIA table):

| Helper | Use |
| --- | --- |
| `A11y` and `.a11y(spec)` on any `Stateful<Div>` | One value per element. The constructors take the role and the name: `button`, `check_box`, `radio`, `text_input`, `text_area`, `combo_box`, `list`, `option`, `text`, `status`, `heading`, `dialog`, `group`, `new(role, name)`. Builders add `help`, `shortcut`, `value`, `placeholder`, `selected`, `toggled`, `expanded`, `position(index, count)`, `live`, `disabled`, `modal`, `read_only`, `required`, `busy`. |
| `A11y::command(&command, name)` | A command-bound control: the label as name, the description as help text, the gesture as shortcut, disabled when it cannot run. `dialogs::command_button` builds the whole button. |
| `controls::{Button, icon_button, CheckBox, Segment, segments, Dropdown, ComboText, ListBox, TextArea}`, `TextInput` | Accessible already; give them C#'s names: `Button::accessible_name` / `help` / `expanded`, `CheckBox::help`, `Segment::accessible_name`, `segments(id, group_name, ..)`, `ListBox::new(.., name_of_row, row)`, `TextArea::new(label, ..)`, `TextInput::label` (without a label the placeholder is the name). |
| `kit::icon_button_named` | The kit's icon button with its name and tooltip. `kit::icon_button` has no name; it stays only until its callers (title bar, sidebar, selectors) move. |
| `field_label`, `hint_line`, `live_hint_line`, `group_heading`, `status_strip`, `detection_panel` | Labels and hints as text nodes, group headings as level-2 headings, status strips and detection panels as polite live regions. |

- Positions count from 0 (`A11y::option(name, index, count, selected)`): AccessKit adds one for UIA. (GPUI's own
  example passes `i + 1` and is one off.) `A11y::heading(text, level)` takes the level from 1 and writes `level - 1`
  for the same reason.
- A list keeps the keyboard focus and its selected row is the active descendant, so the screen reader reads the row
  (`ListBox` does this).
- A live region is a text node with `.live(..)` (`A11y::status`): Windows raises LiveRegionChanged when its name
  changes, macOS announces its value, Orca its name; `A11y::status` sets both.
- `.a11y()` sets the flags GPUI has no setter for (live, disabled, modal, read-only, required, busy) through the
  element's `a11y_synthetic_children` hook. An element has one hook: don't add another where those flags are set.

How to check:

- In tests, `controls::a11y::testing::A11yTree::of(cx)` (a `VisualTestContext`) connects a client and reads the tree
  GPUI built: `expect(role, name)`, `find`, `all`, `focused()` (the focused node or the active descendant),
  `descendants`, `unnamed_controls()`, `outline()`. Examples: `dialogs/host.rs`, `dialogs/settings_views_tests.rs`.
  GPUI's debug tree has no live, disabled, modal or busy flags; `A11y`'s unit tests and the dump below cover those.
- On Windows, the `uia <txt>` step of `tools/gpui/capture.cs` reads the real UI Automation tree from the app's
  private desktop, as Narrator would, and lists the controls without a name. Keep the dumps in `target\a11y\`
  (they contain the fixture's paths). Focus does not show there: a window on a private desktop never has the system
  focus, so the tests check focus.

  ```text
  Window "New branch" (dialog) dialog modal [415,311 440x187]
    Text "New branch" (heading) level 1 [436,330 398x20]
    Edit "Branch name" help="feature/name" [445,407 380x18]
    Button "Create branch" disabled [722,457 112x28]
  ```

Support in GPUI 0.3.0 (the same accessibility code as the earlier pin 72729192), read from its code and AccessKit's:

- **Windows** (`accesskit_windows`, started by the first `WM_GETOBJECT`): name, control type, AutomationId, value
  (with SetValue), toggle, expand/collapse, selection, position and size of set, level, enabled, dialog and modal
  window, live setting with LiveRegionChanged, focus. Our help text arrives as **FullDescription** (C# set UIA
  HelpText); UIA HelpText carries the placeholder. Not mapped: the shortcut (AcceleratorKey), HeadingLevel (a
  heading is Text with the localized type "heading", so heading navigation does not find it), and text patterns
  (caret, selection and words in our text boxes are not read; GPUI has no text runs for custom inputs).
- **macOS** (`accesskit_macos`): the help text is AXHelp; announcements use the live node's value; modal and
  disabled are mapped. Not run here (no Mac at hand).
- **Linux** (`accesskit_unix`, AT-SPI over D-Bus, in both the `wayland` and `x11` features): announcements use the
  name; the level is not mapped. Not run here.

Open, needing GPUI changes: setters for live, disabled, modal, read-only, required and busy (and more than one
synthetic-children hook); popups drawn with `deferred(anchored(..))` lose their place in the tree, so an open
drop-down's list is parented to the window and cannot be the active descendant (our drop-downs report the
highlighted item as the combo box's value while open instead); text runs for custom text inputs; the shortcut and
heading level in UIA.

The main window uses the same helpers as dialogs. The drawn diff exposes a focusable Comparison group with the
selected side and the range in display rows and columns. It does not construct the selected text on each frame.
Picking changed lines has a separate polite status node. Each gutter targets a specific pane and row.
`line_id` maps that position to a source id for the selection bitset. Only when an accessibility client is
connected does the diff expose the visible line checkboxes and numbers as individual controls. A number press
arms a one-line write and a release on the same number runs it. Moving 4 px switches to range selection. The
direct commands use an explicit source id, cleared on document change, and the same tracked write as a selection. GPUI still lacks text runs for individual diff characters.

## Tests

- `sgd_core`: integration tests in `crates/sgd_core/tests/<topic>.rs` (one binary per file, `mod common;`), against
  real Git in temporary repositories. `tests/common/mod.rs` is the port of Core.Tests' `Sandbox.cs`: `common::native(..)`
  gives the built-in engine, `common::command()` the Git to compare it with (`SIMPLE_GIT_DESKTOP_TEST_GIT`, or the first
  in `PATH`: `tests/common/test_git.rs`), `Sandbox::new("test_name")` a folder deleted on drop with `init`, `write`,
  `commit`, and `common::run` / `run_with` / `run_input` run that Git. The harness sets a private `HOME` once per
  binary, before any test starts Git, as the C# module initializer does. Tests run in parallel threads of one process: nowhere else may a test call
  `std::env::set_var`; give per-command variables to `run_with`.
- `sgd_workspace`: unit tests for pure code; entity tests with `gpui::TestAppContext` (`gpui` with
  `features = ["test-support"]` in `[dev-dependencies]`).
- Port the C# tests that cover what you port, keeping their names in snake_case, and say which ones you left out.
  `docs/RUST-TESTS.md` maps every C# test to its Rust counterpart (or says why there is none); update it with the port.
- Test data uses fictional names and `example.com` addresses.

## Views

The window is `sgd_app::workspace::Workspace` (C#: `MainWindow`). It only composes: the layout, the tab switch, the
dialog host, the window's keys and the bench's hooks. Every area of the C# window is a module under
`crates/sgd_app/src/views/`, mirroring `src/SimpleGit.Desktop/Views/`.

### Module map

| Area | Rust | C# |
| --- | --- | --- |
| Window, layout, keys, bench hooks | `workspace.rs` | `MainWindow.axaml(.cs)` |
| Title, chips, flyout, sync button and menu, commits card, caption buttons, window chrome, app icon | `views/title_bar/` (`mod.rs`, `chip.rs`, `selector.rs`, `sync_button.rs`, `sync_card.rs`, `caption.rs`, `chrome.rs`, `layout.rs`, `icons.rs`, `app_icon.rs`; the sync menu is `controls::CommandMenu`) | `TitleBar.axaml`, `Controls/SelectorPanel.axaml`, `SyncCard.axaml`, `Platform/WindowChrome*.cs` |
| Status row | `views/status_bar/` (`mod.rs`, `location.rs`, `live.rs`, `notice.rs`, `back.rs`) | `StatusBar.axaml` |
| Sidebar tab strip | `views/sidebar.rs` | `Sidebar.axaml` (top row) |
| Changes tab | `views/changes/` (`mod.rs`, `lists.rs`, `conflicts.rs`, `composer.rs`, `identity_picker.rs`, `commit_button.rs`) | `Sidebar.axaml` (`ChangesPane`), `ChangesView.axaml`, `ComposerView.axaml` |
| Stash | `views/stash/` (`stash_row.rs`, `stash_pane.rs`) | `Sidebar.axaml` (`StashRow`), `StashView.axaml` |
| Submodules | `views/submodules/` (`submodules_row.rs`, `submodules_pane.rs`, `detail.rs`) | `Sidebar.axaml` (`SubmodulesRow`), `SubmodulesView.axaml`, `SubmoduleDetailView.axaml` |
| Cherry-pick banner | `views/cherry_pick_banner.rs` | `CherryPickBannerView.axaml` |
| Row under the lists, list rows, command buttons, menu flyout (stash and Submodules panes) | `views/sidebar_pane.rs` | `Button.stash-row`, `MenuFlyout` with `CommandBinder` |
| History tab | `views/history/` (`mod.rs`, `branch_row.rs`, `search.rs`, `commit_list.rs`, `selection_bar.rs`, `files.rs`, `state.rs`) | `HistoryView.axaml`, `Controls/EmptyState.axaml` |
| Compare branches | `views/history/compare_pane.rs` (the page over History), `sgd_workspace/src/workflow/compare_workflow.rs` (its state and reads), `sgd_core/src/branch_compare.rs` (counts, base, commits and files of two commits) | new in the Rust edition |
| Comparison | `comparison/` (`mod.rs`: header, toolbar, the layout shared by the panes and saved in the settings, the More menu, the diff's Copy / Select all context menu; `view.rs`: the drawn diff with its text selection and line staging's gutter, keys and Stage hunk button; `selection.rs`: the selection and the text it copies; `line_bar.rs`: line staging's header bar and menu items, over `sgd_workspace::workflow::LineStaging`) | `ComparisonPane.axaml`, `Controls/DiffView.cs` |
| Welcome | `views/welcome.rs` | `WelcomeView.axaml` |
| Sidebar seam and splitter | `views/splitter.rs` | `MainWindow.axaml` (`SidebarSplitter`) |
| Shared row pieces | `views/rows.rs` | the `StatusKind` brushes, `ViewState` overlay |
| Command binding, bounds probes, test harness | `views/command.rs`, `views/probe.rs`, `views/test_support.rs` | `Input/CommandBinder.cs`, the self-checks' lookups |
| Dialogs, controls, text box, drawing helpers | `dialogs/`, `controls/` (`menu.rs`: `CommandMenu`, the context and More menus: items are commands, so label, gesture, icon, enabled state and help come from the registry; opens at the pointer or under a button; Up, Down, Home, End, Enter, Esc; focus returns to the opener; `editing.rs`: what every text field does with the keys and the mouse, and its undo), `text_input.rs`, `kit.rs` | `Views/Dialogs`, `Theme/Controls.axaml`, `MenuFlyout` with `CommandBinder` |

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
global (`dialogs::DialogCommands`). Attach the command's accessible name, description and accelerator with
`.a11y(command.a11y())`. Keep tooltips in the command registry.

### Staged status in the gutter

The Staged comparison marks its changed source rows directly. Only a file present in both Changes lists needs a
second patch. `LineStaging` reads that index patch on a worker and maps its added line numbers to the old line
numbers in the working comparison. A new document retires the old task. The result is a bitset indexed by source
row, separate from the picks for the next operation. The drawing code and the visible AccessKit nodes share it.

### Comparison reads without a Git program

`Git::patch`, `Git::export_patch` and `Git::side_text` (`sgd_core::comparison`) read every kind of comparison in
process: staged (HEAD tree against the index, an absent tree for an unborn HEAD), unstaged (index against the working
file), untracked (an absent old side), a conflicted file (HEAD against the working file, so the markers are added
lines), and a commit, stash or History selection (a tree against its actual parent: the root, the only parent, or the
explicit parent of a merge). `native_patch` gathers the two sides of the file, `native_convert` converts a working file
as Git does on its way in (`core.autocrlf`, `text`, `eol`), `patchformat` prints Git's header and function context
around libgit2's hunks, and `native_similarity` is Git's rename score (`-M`, 50 %). Every route has a parity test against
`git diff` (`native_patch_parity_tests.rs`, `tests/native_comparison.rs`); the built-in engine never starts a Git
program, and a case the routes do not answer is `Unsupported` with its own plain reason, never an empty diff. A file
that is locked, changing or unreadable is `Busy` or an I/O error with the real reason, never "not supported". What
is answered: text up to 4 MiB per side for the preview and for an export (cold preview of a 4 MiB lock-file-like text
about 180 ms, a complete rewrite 200 ms), binary files of any size (only their first 8000 bytes are read, a working
file is hashed as a stream), a submodule's pointer in a commit or the staged changes, empty renamed files, and text that is
not UTF-8 (a preview shows what the command route's parser showed, invalid bytes as U+FFFD; an export is Git's bytes).
Attributes are read per path and per name by one matcher that answers as Git for every file (`native_attributes.rs`,
checked against `git check-attr -a` on generated files, `native_patch_recheck_tests.rs`): quoted patterns, lines Git
ignores (a leading `!`, an invalid attribute name), `**`, brackets, `core.ignorecase`, macros where Git accepts them,
`!name` kept apart from "not mentioned", and Git's order of files (system, then `core.attributesFile` or else the XDG
file, then the `.gitattributes` files from the top down, then `info/attributes` of the common folder). Only `diff` (and,
for a working file, `text`, `eol`, `crlf`, `filter`, `ident`, `working-tree-encoding`) can change a diff, and `diff`
applies to regular files only (a link and a submodule get none). The `.gitattributes` files are the request's own
worktree's: a commit diff in a linked worktree reads that worktree's, with the index's copy used only where the Git
command loads the index (an attributes file that exists only in the index is declined for a comparison of two trees).
A symbolic link is read (`goal_of`), never followed: its text is where it leads to, and nothing looks at that place. A path
that became another kind of thing (a file, a link, a submodule) is printed as Git does, what was there as deleted and what is
there as new (`native_link_comparison`).
A repository without a working folder answers for its commits (`top_folder`), and takes rules from `info/attributes` and the
files outside only: Git reads no `.gitattributes` there from an index, from a commit or from the repository's own folder
(`native_bare_patches`).
What is declined, each with its reason: a text file over
4 MiB, a name Git writes in quotes, a lone carriage return, an intent-to-add file, a split or sparse index,
an incremental multi-pack index, a filter (Git LFS) on a working file, a diff driver or `core.bigFileThreshold`
that changes what Git prints (an export of a file with a function-name driver; the preview shows the default function
text), `attr.tree`, and an export from a repository whose multi-pack index would make Git count packed
objects twice and print one more digit of an abbreviation (a preview may answer; `core.abbrev` settles it).
`diff.submodule` is overridden by the `--submodule=short` of every request. A submodule's `ignore` setting and
`diff.ignoreSubmodules` say how much of the submodule counts, as in Git; where they hide it altogether (`all`) Git prints
nothing, and the text is shown all the same, because its row is.

Set `SIMPLE_GIT_DESKTOP_COMPARISON_TIMINGS` to a file name to record one JSON line per comparison event (`read`,
`rows`, `colour`; see `sgd_workspace::comparison::timings`): kind, a size bucket, cache status, the worker's onset, the
patch and document times, and how many Git programs the comparison started. It holds no path, content, commit id or
URL, and it is off unless the variable is set.

### Large comparisons

A document indexes collapsed bands and long Unicode lines during its background build. A checkpoint every 256
characters lets selection and drawing map columns to UTF-8 byte offsets independently of wide glyph widths. The
document cache accounts for this storage. Line writes snapshot source IDs, selection words or a hunk range.
The operation tracker runs text collection and Git on the worker. Measure lookup costs with
`cargo run --profile dev-opt -p sgd_workspace --example diff_timing`.
Perl, SCSS, Less, Fish, Vim, CSV and LaTeX use small lexical highlighters, with the same source and line limits
as the parser path. Complex language constructs may be approximate.

### Comparison search

The comparison creates its Find field only when opened. The worker in `sgd_workspace::comparison::find` searches
the current layout’s display rows with a cancellation token. The pane retires the task and advances a generation on
every query, layout and document change. Only the current hit goes to the drawn element. Limit the result list to
20,000 hits. The status shows a plus sign if the query needs narrowing.

### Bounds probes

`kit::probe(id)` (defined in `views/probe.rs`) records its parent's window bounds under `id` for the bench, the view
tests and the self-checks: `tab:changes`, `tab:history`, `refresh`, `unstaged:<i>`, `staged:<i>`, `commit:<i>`,
`file:<i>`, `diff:next`. Name new probes `<thing>` or `<list>:<index>` and keep the existing ones on the same targets
(the bench clicks them). A probe is an absolute child without insets, so it sits where the flow would put it: make it the first child of
a flex container, or wrap it as `views::changes::corner_probe` does (`absolute().top_0().left_0().size_full()`), or the bounds
are shifted by the siblings before it. A style that changes `display` on hover is laid out one way and painted another
(GPUI panics with "must call prepaint before paint"): keep such state in the view and decide in `render`. An area wraps its content in `probe_scope(cx.entity_id(), ...)`, and the window's render
calls `UiBounds::begin_frame` with the areas it shows, so only what the latest frame drew is in the map even when a
cached area was reused. Probes in an entity nested in an area belong to the area's scope; such an entity must not
be cached itself.

### Focus and keys

The **sidebar column** owns the window's focus handle (`Workspace::focus`, a tab stop): it is where the C# sidebar's lists
are. The root carries the `SgWorkspace` key context and its handlers, so they see every key whatever has focus inside
the window: Up and Down go to the shown tab's `move_selection`, Shift+Up and Shift+Down to History's `extend_selection`,
Tab and Shift+Tab to `Window::focus_next` and `focus_prev` over the tab stops in paint order (title, status row,
view tabs, sidebar, splitter, comparison), and every other key reaches `CommandRegistry::dispatch_keystroke` (C#:
`KeyboardShortcuts`), except while a dialog is open. That key handler is a plain window closure, **not** a
`cx.listener`: the handlers of the window's own commands (F6, search, the flyouts) update `Workspace`, which a listener
holds while it runs. `pressing_every_registered_gesture_once_does_not_panic` guards it.

- **F6 and Shift+F6** (`Workspace::panes`) visit title (the repository chip, `TitleBar::focus_target`), sidebar and
  comparison (title and welcome view while nothing is open; a submodule's detail takes the comparison's place, and its
  target is its first action, the primary one first, else its body: `SubmoduleDetailView::focus_target`); a pane without a target (the title while a write runs) is
  skipped, as C#'s `MovePaneFocus` skips a disabled one. "Focus is in a pane"
  means its scope handle contains the focused element (`title_scope`, `focus`, `comparison_scope`).
- **Focus that returns:** when the focused element leaves the tree, `on_focus_lost` moves focus to the closest
  ancestor that can take it, else to the sidebar's handle (the welcome view's first action while it shows). A title
  popup closed by Escape or a choice returns focus to the chip that opened it (`TitleBar::close_flyout`; to the
  sidebar's handle while the chip cannot be used); dialogs return focus themselves (`DialogHost`). Start-up focus on the welcome view's first action is placed only until the user types or clicks.
- **The lists in the Tab order:** the sidebar's handle is painted before everything in the column. The Changes lists
  keep that place. History's commits and the lists of the stash and Submodules panes stand under other controls, so
  `Workspace::step_tab_stop` passes over the handle there and enters it after the pane's `list_anchor` (the search
  box, or the header's last button). History's changed files have a handle of their own (`files_focus`), after their
  filter: the list keys move in the files while it has the focus, and F6 counts it as the sidebar.
- **List keys** (`rows::Step`): Up and Down, and for the list that has the focus Home, End, Page Up and Page Down (a page is
  the rows in view); with Shift they grow the selection of the Changes lists and of History's commits. In Changes, Up and
  Down go on into the other list, the rest stay in theirs.
- **Ages** ("5 minutes ago") are counted when a row is drawn (`views::ages`), and a visible window draws itself every 30
  seconds for them.
- **Buttons drawn as a `div`** become tab stops with `controls::button::focus_stop` (a handle the view keeps, Enter
  and Space, the ring outside); `Button` takes its handle with `Button::focus`.
- **The view tabs** are one tab stop (a named tab list); Left and Right switch the tab through the commands.
- **The sidebar's splitter** (`views::splitter`): `SidebarWidth` is the model (382, 258 to 540), a global the title bar
  and status row read (`sidebar_width`, `sidebar_column_width`); the handle drags (GPUI drag) and takes Left, Right,
  Home and End; the width goes to the settings 400 ms after it stops changing.
- **Tooltips and popups:** C# hides a trigger's tooltip when its menu opens. An open `CommandMenu` registers itself
  with `kit::set_popup_open` and draws a `kit::popup_bounds` child; while any popup is open, a `kit::tip` tooltip is
  empty unless the pointer is over a popup, so the items' own tooltips still show. A new kind of popup (not a
  `CommandMenu`) calls the same two functions. **Dialog focus:** the host focuses its first control with
  `controls::button::focus_with_ring`, as C#'s `Focus(NavigationMethod.Tab)`: a button shows its ring and a text field
  selects its text until the next mouse press, even when no key was pressed.
- **Access keys** (`controls::access_keys`): `Button::marked("_Add…")`, `CheckBox::marked` and command buttons (the
  registry's `access_text`) register their key while they render; the window clears the list each frame and
  `Workspace::on_key_down` asks `AccessKeys::activate` first (inside the open dialog, or the window). The letter is
  underlined while Alt is held, the help text ends "(Alt+A)" (UI Automation has no accelerator key here). Windows and
  Linux only. Use `controls::target_label` for field labels with a focus target. It registers only enabled
  controls and focuses them through the same keyboard ring as buttons. Underscores in text that
  comes from the user must go through `Button::new`, which never parses.
  **Menus and flyout footers:** a `CommandMenu` item takes the registry's `access_text` for its command ("_Fetch"): the
  letter is drawn underlined while the menu is open, the help text ends "(Alt+F)" and typing the letter (no modifier)
  chooses the item (`CommandMenu::on_key_down`, which stops the key). A selector flyout's footer commands register their
  keys with `AccessKeys` like buttons (Alt+letter, underline while Alt is held).

A view's own keys are GPUI actions bound in its key context with a `bind_keys` called from `app::run` (see
`title_bar::selector`; the window's own are in `workspace::bind_keys`).
The stash pane and the Submodules list have no focus handle of their own: their Esc, Backspace, Alt+Left and Enter go through
`Workspace::on_key_down` to `ChangesTab::handle_key`, and Up and Down through `ChangesTab::move_selection`.
The stash row and the Submodules row are buttons (C#): each has a focus handle (a tab stop, a ring for keyboard focus) and
Enter or Space press it (`sidebar_row`, the `SgButton` context). `ChangesTab::follow_pane_focus` moves the keyboard with the
pane, as `Sidebar.OnStashPageChanged` and `OnSubmodulesPageChanged` do: an opened pane takes it in the lists (the sidebar's
handle), a pane closed with Back (a Submodules list: any way) returns it to its row. The sidebar's handle is an accessible
group named for what it holds ("Changes", "Commits", "Stashes"), and the selected row of the shown list claims the active
descendant, so a screen reader reads that row.
- **Context menus** open on the press, as C#'s `ContextFlyout` does: the row's right-press handler gives the sidebar's handle
  the focus, selects the row, opens the `CommandMenu` and calls `window.prevent_default()` (a press otherwise moves focus
  to the window's root, which takes it from the menu; the menu returns focus to the handle when it closes). The menu key and
  Shift+F10 (`ShowContextMenu`, bound in `SgWorkspace`) open it by the selected row while the lists hold the focus:
  `ChangesTab::open_context_menu` (a Changes file, or the open stash's file), `HistoryTab::open_context_menu` (the shown
  commit). With the diff focused the key opens the diff's own menu (`ComparisonPane::open_context_menu_by_key`). A new context menu must do the same.
  The diff registers pointer listeners on the window. While a command menu is open, `kit::popup_open` keeps those
  listeners from changing the selection or hunk under the menu. Use the `menu:<id>` probe to exercise real clicks.
  `MenuItemSpec::gesture` displays shortcuts local to the focused control and exposes them through AccessKit.
- **Text fields per OS** (`text_input::bindings`, `controls::text_area::bindings`, unit-tested for both): Select all and the
  clipboard are Ctrl+A, C, V and X on Windows and Linux, and Cmd+A, C, V and X on macOS, where Ctrl+A is the line start and
  Ctrl+E the line end (Cocoa). Primary+Enter (the composer's Commit) is Cmd+Enter on the Mac through the command registry's
  chord (`CommandRegistry::dispatch_keystroke`, unit-tested for `OsFamily::MacOs`); the text area's own Enter is a newline only
  without a modifier. None of this was run on a Mac (no Mac here).
- **Down in History's search box** moves into the commit list without changing the selection and Up there does nothing
  (C#: `OnSearchKeyDown`, `Workspace::search_box_arrow`).

### Test harness

`views/test_support.rs` (`#[cfg(test)]`) gives `ViewHarness::open(cx, &checkout)`: the real window over a real shell
on a disposable checkout, in a `VisualTestContext`, with a private Git configuration (sgd_workspace's
`tests/common`, included by path, with `Sandbox`), temporary settings with `CheckForUpdates` off, a `ManualClock`
(`advance`) and no HTTP client. Helpers: `wait_until`, `settle`, `draw`, `read`, `bounds`, `probes`, `click` (the
middle of a probe), `click_at`, `press` (GPUI keystrokes; `primary()` is "ctrl" or "cmd"), `command`. The test window
draws after every change, so probes are those of the latest frame. `views/view_tests.rs` has two examples. Put an
area's tests in `views/<area>/tests.rs` (`#[cfg(test)] mod tests;`), named after what the user sees, as the
equivalents of that area's C# self-checks (write them `#[sgd_selfcheck_macros::view_test]`, so the binary's `--selfcheck`
runs them too). Run them with `cargo test -p sgd_app --profile dev-opt --lib views::`.

### Headless self-checks and renders

`simple-git-desktop --selfcheck --area <name>` and `--shots <dir> --area <name>` (`crates/sgd_app/src/selfcheck`; CI and
the package smoke tests run them on the real binary; they need the default `selfcheck` cargo feature, which every build
has). Nothing is ever shown on the desktop. `--selfcheck` prints `Package identity: <name or none>` first and exits with
0 (all passed), 1 (a check failed, or an area has no checks) or 2 (bad arguments).

- **Self-check.** The real window and shell run on GPUI's **test platform** (`gpui/test-support`, in the binary): no native
  window, a deterministic dispatcher, the built-in engine only (`Git::native`) on disposable repositories, temporary
  settings (`CheckForUpdates` off), a private Git configuration (`Isolation`, which reuses `views::test_support::common`),
  no HTTP client. **No Git program is started and none is needed:** the repositories are made, changed and read by
  `views::minigit` (a subset of Git's commands over libgit2, in a module that is only compiled for tests and the
  `selfcheck` feature), and the runner fails a check during which the engine was asked for a Git program
  (`Git::cli_attempts_total`, 0 per check). `cargo test -p sgd_app minigit_leaves` (`views/minigit_parity.rs`, needs Git)
  runs one scenario through Git and through `minigit` and fails when what they leave differs (status, index, trees, subjects,
  stash, worktrees, configuration, conflict files). The checks are
  the view tests: a test is written `#[sgd_selfcheck_macros::view_test]` instead of `#[gpui::test]`, which is
  `#[gpui::test]` under `cargo test` and also registers the function in `selfcheck::registry`, so the binary runs the same
  steps, one fresh `TestAppContext` each, with a failed assertion reported as `FAIL <check>` and its place. Write new view
  tests with `view_test`; the module of the test file chooses the area (`registry::areas_of`: `title_bar` is `header`,
  `changes`, `stash` and `comparison` are `changes`, `history` and `cherry_pick_banner` are `history` (cherry-pick ones
  also `cherrypick`), `settings_views_tests` is `settings`, `submodules`; everything else, `selfcheck::package`'s checks
  of the executable's own assets, version and Git discovery included, is `shell`). A module with view tests must be
  compiled for `any(test, feature = "selfcheck")`. `--list` prints an area's checks, `--filter <text>` runs those whose name
  contains it. `--area all` runs `shell`, `header`, `changes`, `settings`, `history` and `submodules` each in a child
  process (20 minutes each at most) and prints `PASS|FAIL  <area>  exit <code>  <s> s` lines; `--repo` and `--large` are
  refused (the checks make their own repositories; large ones are the bench's job).
- **Renders.** `--shots` needs pixels, which the test platform does not draw on Windows, so it uses the real platform
  with windows that are **never shown** (`show: false`): `Window::draw` and `Window::render_to_image` read the window
  back from Direct3D 11 (Windows) or Metal (macOS). Input goes to the window's own event path (`Window::dispatch_event`),
  never to the system. Areas: `shell`, `header`, `changes`, `history`, `cherrypick`, `settings`, `stash`, `submodules`,
  `sync`, `speedup`, or `all`; each scene (`selfcheck/shots/scenes.rs`) opens a fresh window on a fixture
  (`shots/fixture.rs`, the port of `New-ChangesFixture.ps1` with stash and submodule variants), runs its steps and writes
  `<dir>/<area>-<scene>-<light|dark>-<w>x<h>[-<shot>].png` at 1270 × 810 and 1040 × 608. They are at the machine's display
  scale (the C# renders at 1.0, 1.5 and 2.0), and GPUI 0.3.0 cannot read a Linux window back (exit 2).
  Every scene runs over the built-in engine (`Git::native`) on `minigit` fixtures: no Git program is started. Sync uses a local tracking ref and verifies that a
  menu item is painted. Tests also simulate 100%, 150% and 200% display scales in GPUI's test window.
  A new scene is a few `Step`s. Add a new sample dialog to `dialogs::samples`.
- **Left to the bench or to other tools:** timing budgets (dialog within 150 ms of its command, with `SlowGit`) need a
  real window and clock, so the bench's scenarios keep them; the view tests check that a dialog is in the window in the
  update that opens it (`dialogs::host`). Anything that needs real input (a drag, the screen reader's tree) stays with
  `tools/gpui/capture.cs`.

### Running the no-Git self-checks and the suites

On the no-Git branches (`nogit/*`) `--selfcheck` opens only built-in engines. After `Package identity: ...` it prints
`Git: none needed (the built-in engine; the checks start no Git program)` and the runner fails a check during which the
engine was asked for a Git program (`Git::cli_attempts_total`, 0 per check). The checks build their repositories with
`views::minigit`, so the run needs no Git installation. Run one area on its own:
`simple-git-desktop --selfcheck --area changes` (on Windows through `Start-Process -Wait -PassThru -NoNewWindow
-RedirectStandardOutput <file>`, because the executable is a GUI-subsystem program), with a temporary `HOME`,
`GIT_CONFIG_GLOBAL` and `GIT_CONFIG_NOSYSTEM=1`.

Tests that measure time are named for it (`speed`, `timing`, `perf`, `bench`) or marked `#[ignore]` (run those with
`--ignored`). To run the functional tests only, for example on a busy workstation:
`cargo test -p sgd_core -p sgd_workspace --profile dev-opt --locked --no-fail-fast -- --skip speed --skip timing --skip perf --skip bench`.
Measurements run only in the agreed window (19:00 to 07:00 local time), one at a time. Random generators take their
round count from `SGD_GEN_ROUNDS` (100 or fewer per run).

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

**Network libraries.** The built-in network engine uses libgit2's own transports (`git2` with `https` and `ssh`):
WinHTTP on Windows, SecureTransport on macOS, OpenSSL on Linux, and libssh2 with OpenSSL for SSH on every system.
- Windows and macOS build OpenSSL 3 into the app (`openssl-src`, from the `vendored` feature of `openssl-sys`). The build
  needs a full Perl: on macOS the system's, on Windows Strawberry Perl, found through `OPENSSL_SRC_PERL` (the Perl of Git
  for Windows is too small). NASM is not needed: without it OpenSSL builds without assembly.
- Linux links the distribution's OpenSSL 3: install `libssl-dev` to build, and the packages depend on `libssl3`.
- `crates/sgd_core/build.rs` fails the build when the OpenSSL found is older than 3.0 or is LibreSSL.
- `third_party/libgit2-sys` holds libgit2-sys with patches to libgit2 (`third_party/libgit2-sys/README.md`).

`.github/workflows/rust.yml` runs the format check, then clippy and the tests of the whole workspace (`--locked
--profile dev-opt`) on Windows x64, Linux x64 and macOS on Apple silicon. `Cargo.lock` must be up to date:
a dependency change commits the lock file with it. Linux and macOS are one job each. Windows is split into jobs that run
side by side: clippy, three shares of `sgd_core`'s test programs, and the other packages with the self-check.
`tools/ci/test-parts.py` takes the programs from `cargo metadata`, so a new one lands in a share by itself, and the
`Every test program in one part` job fails when a program is in no part or in two. A part's log ends with the failed
tests and the 20 slowest programs, also when its test step was cut off.

Two more parts of the workflow guard the network engine and the rule that the app starts no Git program. The gated
network programs (`NETWORK` in `test-parts.py`) run against the fixture servers
(`SIMPLE_GIT_DESKTOP_TRANSPORT_TESTS=1`, one test at a time; the Windows-only tests skip themselves elsewhere; the two
Cancel programs run so on Linux and macOS only, for now), on all three systems. The harness counts the processes a test
starts (a job object on Windows, `/proc` on Linux, a `kqueue` watching for forks on macOS), and its engines have no
saved sign-ins of their own, so no store of the system is read. macOS also clones once more with the engine's own writer.
The
`tripwire` job (Linux) puts a `git` that records every call and fails first on `PATH`, sets no `SIMPLE_GIT_DESKTOP_*`
override for the app, runs all tests (the network ones with the fixture servers) and the `shell` and `history` self-checks, and fails when the tripwire was called once. The
tests that use Git as the oracle, and the self-check fixtures, get the real Git by its full path in
`SIMPLE_GIT_DESKTOP_TEST_GIT`, a variable of the tests only. A test therefore never starts `git` by name, nor does a hook
script it writes (`common::git_in_sh`). Neither job could be run when it was written (no actionlint
and no Linux or macOS machine there): the first run on GitHub is its test.

### Repeated launches

`sgd_app/src/platform/instance` claims a window key before starting Git or loading settings. The key
uses the settings file and an optional normalized checkout directory. The default window has no
directory in its key. Command-line information modes, renders, self-checks and benchmark runs bypass it.
Windows uses a session-local mutex and a window property. Unix uses an owner-only local datagram
socket. The activation message contains no path. Linux scopes the key to the graphical session.
If the platform cannot register the window, the app logs the error and still opens.

### Native window checks

Run `pwsh -NoProfile -File tools/gpui/check-windows-caption.ps1` after a Windows dev-opt build.
The helper uses a private desktop and disposable settings. It starts two processes at once, checks that
a repeat restores the exact minimized window, and checks that a directory launch owns a separate window.
It checks the Windows hit-test result on the title row, the status row, the checkout path, the controls
and the area below the header. It double-clicks each row to maximize and restore, then checks native
minimize, maximize, restore, X and system Close. Only a natural exit counts as a pass.

The Rust workflow runs `tools/gpui/check-titlebar.sh` on hosted Mac and Linux machines. The cold-launch
trace records the window and content heights, the repository selector's left edge and the controls that
were drawn. The Mac check compares the native window frame with the content view. Linux exercises
the negotiated frame, including a request for the system frame, and drives the app on a private Xvfb
display. The older Openbox scenarios in `tools/qa/linux` target the C# edition's geometry.

## Licences

The app is GPL-3.0-or-later (0.34.3 and earlier were Apache-2.0), and every package must carry the licences of what is in it. GPUI is its only UI dependency (Apache-2.0); Zed's `ui`, `theme`, `icons` and `menu` crates are no longer used.

- `python tools/gpui/licences.py audit` reads the dependency graph of `sgd_app` for Windows, macOS and Linux (`cargo metadata` and `cargo tree`; proc macros and build scripts are not linked and are left out) and checks each crate's license expression against GPL-3.0-or-later: it picks the option with the fewest conditions of every `OR`, fails on GPL-2.0-only, OpenSSL/SSLeay, unknown or missing licenses, on crates that must not be linked (`FORBIDDEN_CRATES`: the OpenSSL route of libgit2) and on a crate without a license file that has no template. The script's `REVIEWED` list holds the decisions about the special cases (libgit2, `self_cell`, `ring`, FreeType, MPL-2.0).
- `licenses/THIRD-PARTY-LICENSES.txt` is generated by `python tools/gpui/licences.py generate` and **committed**: it must match `Cargo.lock`, `python tools/gpui/licences.py check` (the `Licences` job in `.github/workflows/rust.yml`) fails when it does not. Committed rather than built with the packages, because the texts are legal evidence that reviewers can diff, the packaging scripts then need neither Cargo nor Python, and a package built in a container or offline still carries exactly what was audited. It lists every crate (name, version, license, platforms, source), and prints each distinct license or notice text once (about 1 MB). A crate that ships no license file gets the standard text of its license with its authors from `Cargo.toml` (`tools/gpui/licence-templates/`); the generated line says so. Dependency changes: commit `Cargo.lock`, then regenerate and commit the bundle.
- **For packaging scripts:** `python tools/gpui/licences.py stage <folder>` copies `LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.md`, `THIRD-PARTY-LICENSES.txt`, `Inter-OFL.txt`, `JetBrainsMono-OFL.txt` and `Lucide-LICENSE.txt` into `<folder>`, the package's licence folder: `licenses` next to the executable on Windows (zip, MSI, MSIX), `Contents/Resources/licenses` in the macOS app, `/opt/simple-git-desktop/app/licenses` on Linux. It needs only Python 3 and the repository, not Cargo.
- The About group's notice text is `SettingsDialog::LICENCE_TEXT` in `sgd_workspace` (the C# app has the same words in `SettingsDialog.cs`).

## Packages

`pwsh packaging/build.ps1 -Edition rust` builds the packages of the system it runs on (zip, MSI and MSIX on Windows;
tar.gz, deb, rpm and Arch on Linux; zip and DMG on macOS) with the names and identities of the C# release, from
`cargo build --profile dist`; `.github/workflows/rust-packages.yml` does it on the three runners. The executable
prints its version with `--version` before GPUI starts. Details: `docs/PACKAGING.md`, "The Rust edition". The
packaging scripts must not run on a loaded machine (a dist build is a full thin-LTO build): ask the lead.

## Commits

One topic per commit, subject in the AGENTS.md style with the area first (`Core: stash list and apply`). Agents end
their commit messages with their model's `Co-Authored-By` trailer. Commit with the repository's configured identity.
