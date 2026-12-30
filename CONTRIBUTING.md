# Contributing

Thanks for helping. Bug reports, macOS test results and focused pull requests are all welcome.

## Reporting a problem

[Open an issue](https://github.com/vladimirmoushkov/simple-git-desktop/issues) with:

- the version and package you installed (for example `0.33.0`, `win-x64.msi`), and your OS version;
- what you did, what you expected, and what happened, as exact steps;
- for slowness: roughly how large the repository is (files, commits) and how long the action took.

Remove anything private (repository names, paths, remote URLs) before posting. For security problems, follow [SECURITY.md](SECURITY.md) instead of opening an issue.

## Building and testing

Follow the [Rust build and test commands](docs/RUST.md#commands). The [README](README.md#build-and-test)
has a short walkthrough. To reproduce the package comparisons, see [Desktop benchmarks](tools/desktop-comparison/README.md).
Release packages and installers are built with `pwsh packaging/build.ps1`; see [docs/PACKAGING.md](docs/PACKAGING.md).

Releases through 0.34.3 were a .NET application. Its sources are on the
[C# branch](https://github.com/vladimirmoushkov/simple-git-desktop/tree/c_sharp/main).

## Continuous integration

Pushes and pull requests run the **Rust** workflow ([`.github/workflows/rust.yml`](.github/workflows/rust.yml)) and the
package builds ([`.github/workflows/rust-packages.yml`](.github/workflows/rust-packages.yml)). A pull request should
pass on all systems.

Each published release is smoke-tested from its downloaded files by the **Release smoke test** workflow ([`.github/workflows/release-smoke.yml`](.github/workflows/release-smoke.yml)): every file against `SHA256SUMS`; on Windows the zip (`packaging/smoke-windows.ps1`) and the MSI, installed for the runner's user, self-checked and uninstalled; on Linux the `.tar.gz` (`packaging/smoke-linux.sh`) and the `.deb`, `.rpm` and Arch packages, installed in clean containers (`packaging/rust/linux-package-test.sh`); on macOS the zip and the DMG (`packaging/smoke-macos.sh`). Each job writes a table of its checks to the run's summary. To test a release by hand, open **Actions › Release smoke test › Run workflow** and enter its tag (empty means the latest release).

## Making a change

- **Read the rules first.** [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) lists the rules the code follows. The most important: nothing blocks the UI thread, the latest request wins, caches are bounded, and OS-specific code stays behind the traits in `sgd_workspace` that `crates/sgd_app/src/platform` implements.
- **Keep the design.** [docs/DESIGN.md](docs/DESIGN.md) defines the three surface levels, colors, spacing and each view's rules. Check UI changes in light and dark, at the minimum window size (1040×608), at 150 % and 200 % scaling, and with long names and paths.
- **Test Git behavior against Git.** A write must leave the repository exactly as the same `git` command would. Use disposable repositories in tests, never a real checkout.
- **Measure performance changes.** If a change could affect responsiveness, compare before and after with the tools in `tools/` and report the median and p95 with the sample count.
- **One topic per pull request**, with a short description of what changed and how you checked it.

Commit subjects are short, in the present tense, and say what the change does for the user, often with the area first, for example `History: a cancelled read clears the commit details`.

## License

By contributing, you agree that your contributions are licensed under the [GNU General Public License, version 3 or later](LICENSE), the same license as the project.
