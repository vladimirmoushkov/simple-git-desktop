# Rust edition: known gaps against the C# app

Differences found while porting that are not fixed yet. Each has an owner area; remove an entry in the commit that
closes it. `docs/RUST.md` has the porting rules.

| Gap | Where | Owner area |
| --- | --- | --- |
| Access keys (Alt+underlined letter on dialog buttons and labels) are not ported. | `crates/sgd_app/src/dialogs`, `controls` | keyboard and focus (E) |
| The file picker ignores a Path field's filters and start folder where GPUI's own picker is used. | `crates/sgd_app/src/platform` (`GpuiFilePicker`) | platform |
| The message dialog's details are not selectable text (GPUI has none); a Copy button stands in. | `dialogs/standard_views.rs` | accepted deviation, unless selectable text arrives |
| No test presses Primary+Enter in the commit editor (needs a real checkout in a view test). | `dialogs/commit_editor_view.rs` | view tests (M6) |
| GitHub accounts shows its status line with an empty list; not checked against the C# view. | `dialogs/github_accounts_view.rs` | review |
| `SGD_SHOW_DIALOG` and `SGD_RUN_COMMAND` render hooks ship in every build; fold them into a `--shots` mode. | `dialogs/samples.rs` | self-checks (M6) |
| GPUI's accessibility (rev 72729192) has no setters for live, disabled, modal, required and busy (written through `a11y_synthetic_children`, one hook per element), maps no UIA AcceleratorKey or HeadingLevel, gives help text as FullDescription rather than HelpText, has no text runs for custom inputs, and an `anchored` popup loses its parent in the tree. | `controls/a11y.rs` | upstream GPUI; work-arounds in `controls/a11y.rs` |
| `header` test `cancelling_a_fetch_mid_transfer` failed once on its 15 s timing assertion during a long run on a loaded machine and passed alone. Watch it on CI. | `crates/sgd_workspace/tests/header.rs` | tests |
| On the private desktop under load, the first diff sometimes still shows "Reading changes…" more than 8 s after start (the split's baseline build too); start to usable varied 1.8–6.5 s then. Measure on a quiet machine before calling it a bug. | start-up read, `comparison` | lead (bench) |
| A click made before the repository finishes opening is dropped silently (the commands need an open workspace); check what the C# app does. | `workspace.rs`, commands | keyboard and focus (E) |
| The drawn diff has no text selection, Copy, Select all or context menu (C#: `DiffView.CopySelectionAsync`, `SelectAll`, the pane's `ContextFlyout`). | `crates/sgd_app/src/comparison/view.rs` | diff (speed-critical; the owner of `view.rs`) |
| Shift+Up and Shift+Down do not extend History's selection: `HistoryTab::extend_selection` exists, the window has no binding for it. | `crates/sgd_app/src/workspace.rs` (Keys) | keyboard and focus (E) |
| A context menu opens with the mouse only (C#: also the menu key and Shift+F10). | `controls/menu.rs` callers in `views/history`, `comparison` | keyboard and focus (E) |
| The header's file name and folder shrink together by their widths, not "the widest first" (`ShrinkPanel`). | `comparison/mod.rs` | accepted deviation |
| `capture.cs` cannot render at 150 % scaling (the private desktop is 100 %); the 150 % renders of the C# are not matched. | `tools/gpui/capture.cs` | tools |
