# Rust edition: known gaps against the C# app

Differences found while porting that are not fixed yet. Each has an owner area; remove an entry in the commit that
closes it. `docs/RUST.md` has the porting rules.

| Gap | Where | Owner area |
| --- | --- | --- |
| Access keys of field labels (`Label.field` with a `Target`: Alt+letter focuses the field) are not ported; buttons and check boxes have theirs. | `crates/sgd_app/src/dialogs`, `controls/field.rs` | keyboard and focus |
| F6 does not reach the title bar until its chips take focus (`TitleBar::focus_target` is missing; `Workspace::title_target` returns none). | `views/title_bar`, `workspace.rs` | title bar (A) |
| The no-Git panel of the welcome view is covered by tests and the UI Automation dump but not rendered: this machine's Git discovery finds Git however the environment is changed. | `target/render.ps1` idea | review |
| The file picker ignores a Path field's filters and start folder where GPUI's own picker is used. | `crates/sgd_app/src/platform` (`GpuiFilePicker`) | platform |
| The message dialog's details are not selectable text (GPUI has none); a Copy button stands in. | `dialogs/standard_views.rs` | accepted deviation, unless selectable text arrives |
| GitHub accounts shows its status line with an empty list; not checked against the C# view. | `dialogs/github_accounts_view.rs` | review |
| GPUI's accessibility (rev 72729192) has no setters for live, disabled, modal, required and busy (written through `a11y_synthetic_children`, one hook per element), maps no UIA AcceleratorKey or HeadingLevel, gives help text as FullDescription rather than HelpText, has no text runs for custom inputs, and an `anchored` popup loses its parent in the tree. | `controls/a11y.rs` | upstream GPUI; work-arounds in `controls/a11y.rs` |
| `header` test `cancelling_a_fetch_mid_transfer` failed once on its 15 s timing assertion during a long run on a loaded machine and passed alone. Watch it on CI. | `crates/sgd_workspace/tests/header.rs` | tests |
| Access keys of the sync menu and the flyouts' footer commands (the underlined letter) are not drawn; the sync menu's letters do not choose an item. | `views/title_bar`, `controls/menu.rs` | keyboard and focus (E) |
| A flyout row's action buttons are in the accessibility tree while the row is not highlighted or hovered (they are only invisible). | `views/title_bar/selector.rs` | accessibility |
| The macOS traffic lights' position and the Linux client-decoration chrome (move, maximize, resize edges, caption clicks) are written from the GPUI API and the C# adapter but were not run: there is no Mac or Linux desktop here. | `views/title_bar/chrome.rs` | platform |
| On the private desktop under load, the first diff sometimes still shows "Reading changes…" more than 8 s after start (the split's baseline build too); start to usable varied 1.8–6.5 s then. Measure on a quiet machine before calling it a bug. | start-up read, `comparison` | lead (bench) |
| Shift+Up and Shift+Down do not extend History's selection: `HistoryTab::extend_selection` exists, the window has no binding for it. | `crates/sgd_app/src/workspace.rs` (Keys) | keyboard and focus (E) |
| A context menu opens with the mouse only (C#: also the menu key and Shift+F10). | `controls/menu.rs` callers in `views/history`, `comparison` | keyboard and focus (E) |
| The diff's context menu items (Copy, Select all) show no gesture text (C#: Ctrl+C, Ctrl+A at the right): `MenuItemSpec` has no gesture field, so the tooltip carries it. | `comparison/mod.rs`, `controls/menu.rs` | menu control |
| The drawn diff and its selection are not in the accessibility tree (C# exposed only the control's name, "Comparison"; the diff has no id and role yet). | `comparison/view.rs` | accessibility |
| The header's file name and folder shrink together by their widths, not "the widest first" (`ShrinkPanel`). | `comparison/mod.rs` | accepted deviation |
| `capture.cs` cannot render at 150 % scaling (the private desktop is 100 %); the 150 % renders of the C# are not matched. | `tools/gpui/capture.cs` | tools |
| The stash row and the Submodules row are not in the tab order, and Enter or Space on them does nothing: the window's root owns the lists' focus, so a keyboard user opens them only through the commands. After a pane opens or closes, focus is not moved to a list row or back to the row (C#: `StashView.FocusList`, `FocusRow`). The lists' rows are announced as options but the active descendant is not set. | `views/stash`, `views/submodules`, `workspace.rs` keys | keyboard and focus (E) |
| The stash comparison and a submodule's detail are not in F6's cycle (F6 moves between the root and the active comparison pane only), and a comparison option change (`OptionsChanged`) does not re-read the stash file. | `workspace.rs` (`move_pane_focus`), `comparison/` | keyboard and focus (E), comparison (D) |
| The package smoke tests' self-check and render steps print `WAIT`: once the Rust app has `--selfcheck` and `--shots`, run `smoke-windows.ps1 -WithSelfCheck` and `smoke-linux.sh` / `smoke-macos.sh --with-selfcheck`, and fill in the `--shots` step. | `packaging/smoke-*` | self-checks (M6) |
| A row's tooltip stays on screen under an open file or menu popup (Avalonia hides it). | `views/stash/stash_pane.rs` | accepted until GPUI can hide a tooltip when a popup opens |
| The drawn diff has no text selection, Copy, Select all or context menu; the C# diff view has them. | `comparison/view.rs` | comparison (follow-up task) |
| The commit list has no menu key or Shift+F10 for its context menu, Down from the search box does not enter the list, the list's accessible active descendant is not set, and context menus open on right-button release (a press moves focus to the window root). | `views/history`, `workspace.rs` | keyboard and focus (E) |
| History: entering a commit measured about 3 ms slower than the Dec 11 build in a loaded-machine smoke (`history.enter.first` 20.3 vs 17.2 ms best). Confirm with an interleaved bench on a quiet machine before acting. | `views/history` | lead (bench) |
| Menus draw no access-key letters and typing a letter does not choose an item (the sync menu, the flyouts' footer commands). | `controls/menu.rs`, `views/title_bar` | keyboard and focus (E) |
| A selector row's action buttons stay in the accessibility tree while the row is neither highlighted nor hovered (they are only invisible). | `views/title_bar/selector.rs` | accessibility |
| Selector row titles, details and tags shrink by flex, not longest-first as in C#; chips are about 1 px wider than C# (whole pixels plus 1). | `views/title_bar` | review |
| The close guard (a write running) is GPUI's single `on_window_should_close` slot, set by `TitleBar::new`: another registration would replace it. | `views/title_bar/mod.rs` | app shell |
| The Changes section menu's Select all, Clear selection and Invert selection show no icons (C#: `IconSelectAll` and the like); `controls::menu`'s custom items carry no icon and `menu_icon` has no select-all asset. | `views/changes/lists.rs`, `controls/menu.rs` | Changes (B) |
| Status-row icons do not brighten on hover (`group_hover` on the icon drew nothing); only the background changes. | `views/status_bar` | review |
| `--shots` cannot read a Linux window back as an image (GPUI's real Linux windows have no `render_to_image`), so it exits with 2 there; its renders are at the machine's display scale, not at 1.0, 1.5 and 2.0 as in C#. | `selfcheck/shots` | upstream GPUI, or a headless wgpu renderer on Linux |
| The C# self-checks' timed budgets (a dialog visible within 150 ms of its command while `SlowGit` slows the read) are not in `--selfcheck`: the test platform's clock is virtual. `dialogs::host` checks that a dialog is in the window in the update that opens it. | `selfcheck/` | bench |
| `--selfcheck --repo` and `--large` (a checkout or a large read-only checkout you supply) are refused. | `selfcheck/mod.rs` | bench |
