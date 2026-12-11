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
