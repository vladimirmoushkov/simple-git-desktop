# Contributing

Thanks for helping. Bug reports, macOS test results and focused pull requests are all welcome.

## Reporting a problem

[Open an issue](https://github.com/vladimirmoushkov/simple-git-desktop/issues) with:

- the version and package you installed (for example `0.33.0`, `win-x64.msi`), and your OS version;
- what you did, what you expected, and what happened, as exact steps;
- for slowness: roughly how large the repository is (files, commits) and how long the action took.

Remove anything private (repository names, paths, remote URLs) before posting. For security problems, follow [SECURITY.md](SECURITY.md) instead of opening an issue.

## Building and testing

### Rust edition on `main`

Follow the [Rust build and test commands](docs/RUST.md#commands). The [README](README.md#build-and-test)
has a short walkthrough. To reproduce the package comparisons, see [Desktop benchmarks](tools/desktop-comparison/README.md).

### C# edition through 0.34.3

The [C# branch](https://github.com/vladimirmoushkov/simple-git-desktop/tree/c_sharp/main)
preserves the code before the Rust merge.

You need the [.NET 10 SDK](https://dotnet.microsoft.com/download) and Git. The SDK version is pinned in `global.json`.

```sh
dotnet build SimpleGit.sln -c Release
dotnet run --project src/SimpleGit.Desktop -c Release -- [path/to/checkout]
dotnet test tests/SimpleGit.Core.Tests -c Release
dotnet test tests/SimpleGit.Workspace.Tests -c Release
```

The app also has headless modes that render the real window without showing it. They are useful for UI changes:

```sh
# Drive every area against throwaway fixture repositories and check the result
dotnet run --project src/SimpleGit.Desktop -c Release -- --selfcheck --area all
# Render screenshots of an area in light and dark, at several sizes and scales
dotnet run --project src/SimpleGit.Desktop -c Release -- --shots artifacts/shots --area changes
```

The areas are `shell`, `header`, `changes`, `history` and `settings`; `--shots <dir> --area sync` renders only the sync button's commits card and the Commit button on their own fixture, and `--shots <dir> --area cherrypick` the cherry-pick states. `--shots <dir> --area speedup` renders the "Speed up Git" controls: the status-row notices with their buttons, the Clone checkbox and Repository settings. Release packages and installers are built with `pwsh packaging/build.ps1`; see [docs/PACKAGING.md](docs/PACKAGING.md).

`src/SimpleGit.R32` is the WPF client from R32. It builds on Windows only and is kept as a reference; new work goes into Core, Workspace and Desktop.

## Continuous integration

Every push to `main` and every pull request against it runs the **CI** workflow ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)) on Windows x64, Linux x64 (Ubuntu 24.04) and macOS on Apple silicon (macOS 15): the build, both test suites and `--selfcheck --area all`, with the commands above. A failed job keeps its logs, test results and self-check output as an artifact for 7 days. A pull request should pass on all three.

Each published release is smoke-tested from its downloaded files by the **Release smoke test** workflow ([`.github/workflows/release-smoke.yml`](.github/workflows/release-smoke.yml)): every file against `SHA256SUMS`; on Windows the zip (`packaging/smoke-windows.ps1`) and the MSI, installed for the runner's user, self-checked and uninstalled; on Linux the `.tar.gz` (`packaging/smoke-linux.sh`) and the `.deb`, `.rpm` and Arch packages, installed in clean Ubuntu 24.04, Fedora and Arch Linux containers (`packaging/linux/package-test.sh`); on macOS the zip and the DMG (`packaging/smoke-macos.sh`). Each job writes a table of its checks to the run's summary. To test a release by hand, open **Actions › Release smoke test › Run workflow** and enter its tag (empty means the latest release), or run `gh workflow run release-smoke.yml -f tag=v0.33.0`.

## Making a change

- **Read the rules first.** [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) lists the rules the code follows. The most important: nothing blocks the UI thread, the latest request wins, caches are bounded, and OS-specific code stays behind the interfaces in `Desktop/Platform`.
- **Keep the design.** [docs/DESIGN.md](docs/DESIGN.md) defines the three surface levels, colors, spacing and each view's rules. Check UI changes in light and dark, at the minimum window size (1040×608), at 150 % and 200 % scaling, and with long names and paths.
- **Test Git behavior against Git.** A write must leave the repository exactly as the same `git` command would. Use disposable repositories in tests, never a real checkout.
- **Measure performance changes.** If a change could affect responsiveness, compare before and after with the tools in `tools/` and report the median and p95 with the sample count.
- **One topic per pull request**, with a short description of what changed and how you checked it.

Commit subjects are short, in the present tense, and say what the change does for the user, often with the area first, for example `History: a cancelled read clears the commit details`.

## License

By contributing, you agree that your contributions are licensed under the [GNU General Public License, version 3 or later](LICENSE), the same license as the project.
