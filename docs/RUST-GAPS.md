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
| The sync menu (`controls::CommandMenu`) draws no command icons (C#: Fetch, Pull, Push show theirs), is 180 px wide where C# is about 300 px, and opens with nothing highlighted (C# focuses the first enabled item). | `controls/menu.rs` | menus (D) |
| Access keys of the sync menu and the flyouts' footer commands (the underlined letter) are not drawn; the sync menu's letters do not choose an item. | `views/title_bar`, `controls/menu.rs` | keyboard and focus (E) |
| A flyout row's action buttons are in the accessibility tree while the row is not highlighted or hovered (they are only invisible). | `views/title_bar/selector.rs` | accessibility |
| The macOS traffic lights' position and the Linux client-decoration chrome (move, maximize, resize edges, caption clicks) are written from the GPUI API and the C# adapter but were not run: there is no Mac or Linux desktop here. | `views/title_bar/chrome.rs` | platform |
| Window commands whose handler does `weak_workspace.update(..)` (`attach_view_commands`: next and previous pane, search, next and previous change) panic when a shortcut runs them, because the key handler already updates the window. The title bar's own commands do not (they update the title bar only). | `workspace.rs` | keyboard and focus (E) |
| On the private desktop under load, the first diff sometimes still shows "Reading changes…" more than 8 s after start (the split's baseline build too); start to usable varied 1.8–6.5 s then. Measure on a quiet machine before calling it a bug. | start-up read, `comparison` | lead (bench) |
| A click made before the repository finishes opening is dropped silently (the commands need an open workspace); check what the C# app does. | `workspace.rs`, commands | keyboard and focus (E) |
| The drawn diff has no text selection, Copy, Select all or context menu (C#: `DiffView.CopySelectionAsync`, `SelectAll`, the pane's `ContextFlyout`). | `crates/sgd_app/src/comparison/view.rs` | diff (speed-critical; the owner of `view.rs`) |
| Shift+Up and Shift+Down do not extend History's selection: `HistoryTab::extend_selection` exists, the window has no binding for it. | `crates/sgd_app/src/workspace.rs` (Keys) | keyboard and focus (E) |
| A context menu opens with the mouse only (C#: also the menu key and Shift+F10). | `controls/menu.rs` callers in `views/history`, `comparison` | keyboard and focus (E) |
| The header's file name and folder shrink together by their widths, not "the widest first" (`ShrinkPanel`). | `comparison/mod.rs` | accepted deviation |
| `capture.cs` cannot render at 150 % scaling (the private desktop is 100 %); the 150 % renders of the C# are not matched. | `tools/gpui/capture.cs` | tools |
| The stash row and the Submodules row are not in the tab order, and Enter or Space on them does nothing: the window's root owns the lists' focus, so a keyboard user opens them only through the commands. After a pane opens or closes, focus is not moved to a list row or back to the row (C#: `StashView.FocusList`, `FocusRow`). The lists' rows are announced as options but the active descendant is not set. | `views/stash`, `views/submodules`, `workspace.rs` keys | keyboard and focus (E) |
| The stash comparison and a submodule's detail are not in F6's cycle (F6 moves between the root and the active comparison pane only), and a comparison option change (`OptionsChanged`) does not re-read the stash file. | `workspace.rs` (`move_pane_focus`), `comparison/` | keyboard and focus (E), comparison (D) |
| A row's tooltip stays on screen under an open file or menu popup (Avalonia hides it). | `views/stash/stash_pane.rs` | accepted until GPUI can hide a tooltip when a popup opens |
| The package smoke tests' self-check and render steps print `WAIT`: once the Rust app has `--selfcheck` and `--shots`, run `smoke-windows.ps1 -WithSelfCheck` and `smoke-linux.sh` / `smoke-macos.sh --with-selfcheck`, and fill in the `--shots` step. | `packaging/smoke-*` | self-checks (M6) |
| The drawn diff has no text selection, Copy, Select all or context menu; the C# diff view has them. | `comparison/view.rs` | comparison (follow-up task) |
| The commit list has no menu key or Shift+F10 for its context menu, Down from the search box does not enter the list, the list's accessible active descendant is not set, and context menus open on right-button release (a press moves focus to the window root). | `views/history`, `workspace.rs` | keyboard and focus (E) |
| History: entering a commit measured about 3 ms slower than the Dec 11 build in a loaded-machine smoke (`history.enter.first` 20.3 vs 17.2 ms best). Confirm with an interleaved bench on a quiet machine before acting. | `views/history` | lead (bench) |
