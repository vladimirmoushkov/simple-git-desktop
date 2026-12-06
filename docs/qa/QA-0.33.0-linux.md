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

(in progress; interim)

- `packaging/test-linux.ps1` as-is: Ubuntu 24.04, Debian 12, Fedora 42 all passed (`artifacts/qa/linux/test-linux/`).
- Repeated packaged self-check (`--selfcheck --area all`): Ubuntu 24.04 10/10 passed, Debian 12 in progress
  (`artifacts/qa/linux/selfcheck/`).
- Workflows (method A+D, two runs): 19/19 checks passed (`workflows-run1/`, `workflows-run2/`).
- Rules (method A+D, two runs): 23/23 passed (`rules-run1/`, `rules-run2/`).
- Shapes, content, large fixture: see `shapes-run1/`, `content-base/`, `content-fonts/`, `large/`.

Defects found so far (details to follow): unpushed strip says "Not pushed" after a push; conflicted files show
"No textual changes"; bare repository reaches a Changes view with a composer; default Cancel focus ring drawn
partially; Clone dialog validation text clipped; "No newline at end of file" drawn as an empty "…" band.
