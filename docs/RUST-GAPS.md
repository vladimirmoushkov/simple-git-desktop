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
