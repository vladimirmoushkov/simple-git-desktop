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
