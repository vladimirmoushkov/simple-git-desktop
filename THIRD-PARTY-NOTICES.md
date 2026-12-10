# Third-party notices

Simple Git Desktop is licensed under the [GNU General Public License, version 3 or later](LICENSE) (GPL-3.0-or-later). The release packages include the components below, each under its own license. The license texts that the packages must carry are in the package's `licenses` folder (`app/licenses` on Linux, `Contents/MacOS/licenses` inside the macOS app, `licenses` on Windows).

## Components in the release packages

| Component | Used for | License | Source |
| --- | --- | --- | --- |
| .NET runtime 10 | Runtime, included in every package | MIT (with the third-party notices of the runtime) | [dotnet/runtime](https://github.com/dotnet/runtime) |
| Avalonia 12.2 (Avalonia, Desktop, Themes.Fluent, Skia, HarfBuzz, Win32, X11, Native, FreeDesktop, Remote.Protocol, Headless) | User interface | MIT | [AvaloniaUI/Avalonia](https://github.com/AvaloniaUI/Avalonia) |
| ANGLE (Avalonia.Angle.Windows.Natives) | OpenGL ES on Direct3D, Windows | BSD-3-Clause | [google/angle](https://github.com/google/angle) |
| SkiaSharp 3.119 and Skia | 2D graphics | MIT (SkiaSharp), BSD-3-Clause (Skia) | [mono/SkiaSharp](https://github.com/mono/SkiaSharp) |
| HarfBuzzSharp 8.3 and HarfBuzz | Text shaping | MIT (HarfBuzzSharp), MIT "Old MIT" (HarfBuzz) | [mono/SkiaSharp](https://github.com/mono/SkiaSharp), [harfbuzz/harfbuzz](https://github.com/harfbuzz/harfbuzz) |
| MicroCom.Runtime 0.11 | COM interop used by Avalonia | MIT | [kekekeks/MicroCom](https://github.com/kekekeks/MicroCom) |
| Tmds.DBus.Protocol 0.94 | D-Bus on Linux, used by Avalonia | MIT | [tmds/Tmds.DBus](https://github.com/tmds/Tmds.DBus) |
| LibGit2Sharp 0.32 | In-process Git reads | MIT | [libgit2/libgit2sharp](https://github.com/libgit2/libgit2sharp) |
| libgit2 (LibGit2Sharp.NativeBinaries 2.0.324) | Native Git library | GPL-2.0 with the linking exception | [libgit2/libgit2](https://github.com/libgit2/libgit2) |
| TextMateSharp 2.0 and TextMateSharp.Grammars 2.0 | Syntax coloring in diffs | MIT; each bundled grammar keeps its own license, as listed in the TextMateSharp repository | [danipen/TextMateSharp](https://github.com/danipen/TextMateSharp) |
| Onigwrap 1.0 and Oniguruma | Regular expressions for the grammars | MIT (Onigwrap), BSD-2-Clause (Oniguruma) | [aikawayataro/Onigwrap](https://github.com/aikawayataro/Onigwrap), [kkos/oniguruma](https://github.com/kkos/oniguruma) |
| Markdig 1.6 | Markdown rendering | BSD-2-Clause | [xoofx/markdig](https://github.com/xoofx/markdig) |
| Inter (Avalonia.Fonts.Inter) | Interface font | SIL Open Font License 1.1 | [rsms/inter](https://github.com/rsms/inter) |
| JetBrains Mono | Diff and code font | SIL Open Font License 1.1 ([text](src/SimpleGit.Desktop/Assets/Fonts/JetBrainsMono-OFL.txt)) | [JetBrains/JetBrainsMono](https://github.com/JetBrains/JetBrainsMono) |
| Lucide | Icon geometry (generated into the app by `design/generate_icons.py`) | ISC ([text](design/LUCIDE-LICENSE.txt)) | [lucide-icons/lucide](https://github.com/lucide-icons/lucide) |

## Source-only components

These are used by projects in this repository that are not part of the release packages.

| Component | Used by | License | Source |
| --- | --- | --- | --- |
| AvalonEdit 6.3 | `src/SimpleGit.R32`, the WPF client (R32) kept as the Windows reference | MIT | [icsharpcode/AvalonEdit](https://github.com/icsharpcode/AvalonEdit) |
| xUnit v3 and the .NET test SDK | Tests | Apache-2.0 / MIT | [xunit/xunit](https://github.com/xunit/xunit), [microsoft/vstest](https://github.com/microsoft/vstest) |
| Microsoft.Diagnostics.Tracing.TraceEvent | Benchmark tools in `tools/` | MIT | [microsoft/perfview](https://github.com/microsoft/perfview) |

## The Rust edition (in development)

The GPUI edition in `crates/` is not in a release yet. Its full list is written with its packages; its main
components so far:

| Component | Used for | License | Source |
| --- | --- | --- | --- |
| GPUI | User interface framework | Apache-2.0 | [zed-industries/gpui](https://github.com/zed-industries/gpui) |
| Zed's `ui`, `theme`, `icons` and `menu` crates | Interface components | GPL-3.0-or-later | [zed-industries/zed](https://github.com/zed-industries/zed) |
| libgit2 (through the `git2` crate) | In-process Git reads | GPL-2.0 with the linking exception (libgit2), MIT or Apache-2.0 (`git2`) | [libgit2/libgit2](https://github.com/libgit2/libgit2), [rust-lang/git2-rs](https://github.com/rust-lang/git2-rs) |
| tree-sitter and its grammars | Syntax colours | MIT | [tree-sitter/tree-sitter](https://github.com/tree-sitter/tree-sitter) |
| ureq, rustls, ring, rustls-platform-verifier | The update check's HTTPS request | MIT or Apache-2.0 (ring: Apache-2.0 and ISC) | [algesten/ureq](https://github.com/algesten/ureq), [rustls/rustls](https://github.com/rustls/rustls) |
