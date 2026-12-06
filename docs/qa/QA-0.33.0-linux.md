# QA 0.33.0: Linux package

Independent QA of the packaged Linux build, in Docker containers on a Windows 11 host (Docker Desktop 29.8.0, Linux
containers, WSL 2 VM with 8 CPUs, no GPU). In progress; this file is updated as checks complete.

## What was tested

| | |
| --- | --- |
| Package | `GitWorktreeClient-0.33.0-linux-x64.tar.gz`, 68,573,403 bytes |
| SHA-256 | `e16acf2f57a861f75108411a30d16c788fffa8d3f212a6427c310f4bcd05db13`: matches `SHA256SUMS` and the manifest; built from `853de78694abc84c835bbc6d2547235aef5a471c` (clean tree) |
| Evidence | `artifacts/qa/linux/` (git-ignored) |
| Scripts | `tools/qa/linux/` |

Methods: **A** real input (xdotool) on a real window under a window manager, screenshots with ImageMagick `import`;
**C** headless from the package (`--selfcheck`, `--shots`); **D** comparison with the Git command line.

## Results

(in progress)
