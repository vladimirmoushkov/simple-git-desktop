# Rust edition: known gaps against the C# app

Physical macOS and Linux testing, including live assistive technology and real authentication, is still pending. See [the checklist](RUST-REAL-MACHINES.md). The automated tests cover GPUI focus and the accessibility tree.

Remaining differences and measurements follow. Each has an owner area; remove an entry in the commit that
closes it. `docs/RUST.md` has the porting rules.

| Gap | Where | Owner area |
| --- | --- | --- |
| The file picker ignores a Path field's filters and start folder where GPUI's own picker is used. | `crates/sgd_app/src/platform` (`GpuiFilePicker`) | platform |
| The message dialog's details are not selectable text (GPUI has none); a Copy button stands in. | `dialogs/standard_views.rs` | accepted deviation, unless selectable text arrives |
| GPUI's accessibility (0.3.0) has no setters for live, disabled, modal, required and busy (written through `a11y_synthetic_children`, one hook per element), maps no UIA AcceleratorKey or HeadingLevel, gives help text as FullDescription rather than HelpText, has no text runs for custom inputs, and an `anchored` popup loses its parent in the tree. | `controls/a11y.rs` | upstream GPUI; work-arounds in `controls/a11y.rs` |
| `header` test `cancelling_a_fetch_mid_transfer` failed once on its 15 s timing assertion during a long run on a loaded machine and passed alone. Watch it on CI. | `crates/sgd_workspace/tests/header.rs` | tests |
| The native CI probes cover the Mac title area and Linux window controls. Hands-on traffic-light placement, gestures, fractional scaling and compositor variations remain on the [physical checklist](RUST-REAL-MACHINES.md). | `views/title_bar/chrome.rs` | platform |
| On the private desktop under load, the first diff sometimes still shows "Reading changes…" more than 8 s after start (the split's baseline build too); start to usable varied 1.8–6.5 s then. Measure on a quiet machine before calling it a bug. | start-up read, `comparison` | lead (bench) |
| The header's file name and folder shrink together by their widths, not "the widest first" (`ShrinkPanel`). | `comparison/mod.rs` | accepted deviation |
| `capture.cs` cannot render at 150 % scaling (the private desktop is 100 %); the 150 % renders of the C# are not matched. | `tools/gpui/capture.cs` | tools |
| History: entering a commit measured about 3 ms slower than the Dec 11 build in a loaded-machine smoke (`history.enter.first` 20.3 vs 17.2 ms best). Confirm with an interleaved bench on a quiet machine before acting. | `views/history` | lead (bench) |
| Selector row titles, details and tags shrink by flex, not longest-first as in C#; chips are about 1 px wider than C# (whole pixels plus 1). | `views/title_bar` | review |
| The close guard (a write running) is GPUI's single `on_window_should_close` slot, set by `TitleBar::new`: another registration would replace it. | `views/title_bar/mod.rs` | app shell |
| The close guard is not asked when the system ends the app: Quit in the Dock's menu and logging out on macOS, logging out and shutting down on Windows (from the code: GPUI 0.3.0 answers `WM_QUERYENDSESSION` itself and has only `applicationWillTerminate`). A commit that runs then gets 100 ms to end by itself and is cancelled after that: all of it is there or nothing, and no lock file (`crates/sgd_app/tests/quit_during_a_write.rs`). A write that hangs is left after 160 ms, and its lock file can stay. | `operations/mod.rs` (`settle_at_quit`) | platform |
| The window's place from the last run: on X11 the app knows only the whole screen (GPUI tells no monitors and no free area), so a window can come back in a corner that no monitor shows; the way out is the window manager's own keys. On macOS GPUI tells a place only within the window's own screen, so a window closed on a second screen comes back at the same spot of the primary one. | `window_place` | upstream GPUI |
| `--shots` cannot read a Linux window back as an image (GPUI's real Linux windows have no `render_to_image`), so it exits with 2 there; its renders are at the machine's display scale, not at 1.0, 1.5 and 2.0 as in C#. | `selfcheck/shots` | upstream GPUI, or a headless wgpu renderer on Linux |
| The C# self-checks' timed budgets (a dialog visible within 150 ms of its command while `SlowGit` slows the read) are not in `--selfcheck`: the test platform's clock is virtual. `dialogs::host` checks that a dialog is in the window in the update that opens it. | `selfcheck/` | bench |
| `--selfcheck --repo` and `--large` (a checkout or a large read-only checkout you supply) are refused. | `selfcheck/mod.rs` | bench |
| The Windows smoke test (release-smoke.yml, smoke-windows.ps1) starts the app on a private desktop with `src/SimpleGit.Desktop/Bench/Run-PrivateDesktop.ps1`: move that script out of the C# tree (for example to `tools/` or `packaging/`) before the C# projects are removed. | `packaging`, `.github/workflows/release-smoke.yml` | C# removal |

## For the rename command: a rename that a crash left half-way

The app cannot rename a branch yet. The engine can (`native_write::rename_branch`), and `x` to `x/y` goes through a temporary
name (`refs/heads/sgd-renaming-<process>-<n>`), which a crash leaves. `interrupted_rename` finds it and
`finish_interrupted_rename` finishes it or takes it back; nothing in the app calls them. They come in together with the command:

- **It asks, and never starts by itself.** Finishing runs the repository's `reference-transaction` hook, moves references and
  removes lock files, so opening somebody else's repository must not do it.
- **Where.** The background read of `WorkspaceController::open` looks, after its first read is there (so that the read at
  start-up is covered), and `OpenRead` carries the answer. `apply_opened` shows the sentence with its button. The button runs a
  normal write: a new `WriteKind::FinishRename`, `in_write_lock`, then a refresh.
- **Locks.** It looks again under the write lock, and does not begin while a `HEAD.lock`, `config.lock`, `packed-refs.lock` or
  lock of one of the references is there that is not proven to be the dead rename's (`stale_locks`).
- **Cost at an open.** One listing of `<common folder>/logs/refs/heads`, not of the folders in it, for a name that begins with
  `sgd-renaming-`. Only when there is one, `interrupted_rename` runs, which goes through the references. To be measured.
- **Texts.** "Renaming the branch x to x/y was interrupted. The branch is safe under a temporary name." [Finish]; when the old
  name is still there, "Renaming the branch x to x/y was interrupted before x was changed." [Clean up]. Afterwards "Finished
  renaming the branch x to x/y." or "Removed what the interrupted rename of x left; x is as it was.", and the notes that
  `finish_interrupted_rename` returns. A failure shows its reason, which names the temporary name.
