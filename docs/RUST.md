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

## Licences

The app is GPL-3.0-or-later (Zed's `ui` and `theme` crates are GPL), and every package must carry the licences of what is in it.

- `python tools/gpui/licences.py audit` reads the dependency graph of `sgd_app` for Windows, macOS and Linux (`cargo metadata` and `cargo tree`; proc macros and build scripts are not linked and are left out) and checks each crate's license expression against GPL-3.0-or-later: it picks the option with the fewest conditions of every `OR`, fails on GPL-2.0-only, OpenSSL/SSLeay, unknown or missing licenses, on crates that must not be linked (`FORBIDDEN_CRATES`: the OpenSSL route of libgit2) and on a crate without a license file that has no template. The script's `REVIEWED` list holds the decisions about the special cases (libgit2, `self_cell`, `ring`, FreeType, MPL-2.0).
- `licenses/THIRD-PARTY-LICENSES.txt` is generated by `python tools/gpui/licences.py generate` and **committed**: it must match `Cargo.lock`, `python tools/gpui/licences.py check` (the `Licences` job in `.github/workflows/rust.yml`) fails when it does not. Committed rather than built with the packages, because the texts are legal evidence that reviewers can diff, the packaging scripts then need neither Cargo nor Python, and a package built in a container or offline still carries exactly what was audited. It lists every crate (name, version, license, platforms, source), and prints each distinct license or notice text once (about 1 MB). A crate that ships no license file gets the standard text of its license with its authors from `Cargo.toml` (`tools/gpui/licence-templates/`); the generated line says so. Dependency changes: commit `Cargo.lock`, then regenerate and commit the bundle.
- **For packaging scripts:** `python tools/gpui/licences.py stage <folder>` copies `LICENSE`, `NOTICE`, `THIRD-PARTY-NOTICES.md`, `THIRD-PARTY-LICENSES.txt`, `Inter-OFL.txt`, `JetBrainsMono-OFL.txt` and `Lucide-LICENSE.txt` into `<folder>`, the package's licence folder: `licenses` next to the executable on Windows (zip, MSI, MSIX), `Contents/Resources/licenses` in the macOS app, `/opt/simple-git-desktop/app/licenses` on Linux. It needs only Python 3 and the repository, not Cargo.
- The About group's notice text is `SettingsDialog::LICENCE_TEXT` in `sgd_workspace` (the C# app has the same words in `SettingsDialog.cs`).

## Commits

One topic per commit, subject in the AGENTS.md style with the area first (`Core: stash list and apply`). Agents end
their commit messages with their model's `Co-Authored-By` trailer. Commit with the repository's configured identity.
