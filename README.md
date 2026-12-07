# Git Worktree Client

Git Worktree Client is a desktop app for everyday Git work across multiple checkouts of the same repository. It runs on Windows x64, Linux x64 and macOS on Apple silicon, and uses your installed Git.

## Run it

Build the packages with `pwsh packaging/build.ps1`. They are written to `artifacts/packages/0.33.0/`, and each one includes the .NET runtime.

| System | Package | Start |
| --- | --- | --- |
| Windows 10 or 11, x64 | `GitWorktreeClient-0.33.0-win-x64.zip` | Extract, then open `GitWorktreeClient.exe` |
| Linux x64 (X11 or XWayland) | `GitWorktreeClient-0.33.0-linux-x64.tar.gz` | Extract, then run `./git-worktree-client`, or `./install.sh` for a menu entry |
| macOS 14 or later, Apple silicon | `GitWorktreeClient-0.33.0-osx-arm64.zip` | Extract, then open `Git Worktree Client.app` |

Each package has a `README.txt` with its requirements and first-run steps. [Packaging](docs/PACKAGING.md) lists what was tested on each system; the macOS package has not been started on a Mac.

The previous Windows-only release, R32, is kept for comparison in `artifacts/qa-fix-review/win-x64-r32/`. Both can be installed and run at the same time. The new app keeps its own settings file and imports R32's settings once, read-only.

## Use it

1. The title holds the repository, worktree and branch selectors. Each opens a searchable list with its **New**, **Add**, **Clone** and **Delete** actions. Drag the empty part of the title to move the window.
2. The sync button shows the next useful action (Fetch, Pull or Push) with the commit counts. Its chevron opens the other actions, including **Rewrite remote branch**. Progress and **Cancel** appear in the status row.
3. **Changes** lists unstaged and staged files. Select a file to see its diff; stage and unstage from the row buttons, the context menu or the keyboard. **F5** refreshes.
4. The diff has unified, side-by-side and stacked layouts, syntax colors, word-level marks inside changed lines, a whitespace toggle, and linked scrolling on both axes. Shift plus the mouse wheel scrolls sideways.
5. **History** shows commits with the ones not yet pushed marked. Search by commit ID or message, filter the changed files, and compare a merge with any of its parents. Undo the newest commit or squash consecutive commits from the list.
6. **Settings** holds the theme, commit identities, Git and editor choices, and per-repository remotes and sign-in (Git defaults, Git Credential Manager, an OpenSSH key or agent, or Plink with Pageant).

## Build from source

Use the .NET 10 SDK.

```powershell
dotnet build GitWorktreeClient.sln -c Release
dotnet run --project src/GitWorktreeClient.Desktop -c Release
dotnet test tests/GitWorktreeClient.Core.Tests -c Release
dotnet test tests/GitWorktreeClient.Workspace.Tests -c Release
```

`src/GitWorktreeClient.App` is the WPF client that R32 was built from. It builds on Windows only and is kept as the reference.

## Documents

- [Architecture decision](docs/ARCHITECTURE.md): the projects, why Avalonia, and the rules the code follows.
- [Design](docs/DESIGN.md): the three surface levels, colors, spacing, and each view's rules.
- [Performance](docs/perf/FINAL.md): final timings against R32, with the [R32 baseline](docs/perf/BASELINE-R32.md).
- [Packaging](docs/PACKAGING.md): the build, publish configuration, package contents and smoke tests.
- [Parity](docs/PARITY.md): every R32 behavior and where it lives in the new client.
- QA reports for the packaged builds: [Windows](docs/qa/QA-0.33.0-windows.md), [Linux and macOS](docs/qa/QA-0.33.0-linux.md).
