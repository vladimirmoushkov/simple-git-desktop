# Simple Git Desktop icon

The approved app icon is the split-and-merge mark: four commits on a pale blue main line (`#A8C6F1`) and a coral
branch (`#ECA5A1`) that splits off and merges back, on a dark navy tile (`#111C2E` to `#253550`). It came from the
Simple Git Desktop brand kit (December 2026), which replaced the earlier SGD-initials icon. `preview.png` is the kit's
handoff sheet: the icon, its sizes on light and dark backgrounds, the wordmarks and the palette.

Each size band has its own master, so the mark stays legible small:

| Sizes | Master | Drawing |
| --- | --- | --- |
| 16, 20, 24 px | `SimpleGitDesktop-small.svg` | Heaviest lines (18.8) and largest commit dots |
| 28, 32, 40, 48 px | `SimpleGitDesktop-medium.svg` | Lines 18.0, slightly smaller dots |
| 64, 96, 128, 256 px and above | `SimpleGitDesktop-large.svg` | Lines and dots as drawn large, each dot with a dark centre |

`SimpleGitDesktop-512.png` is a 512 px export of the large master for general use. The wordmarks (the mark with
"Simple Git Desktop" in outlined Inter) are in `design/logo/`: `-light` has dark type for light surfaces, `-dark` light
type for dark surfaces, each as SVG and transparent PNG.

## Where it is used

| File | Use |
| --- | --- |
| `src/SimpleGit.Desktop/Assets/SimpleGitDesktop.ico` | 11 PNG frames, 16–256 px, each from its size band: the Windows executable (`ApplicationIcon`), the window icon, the MSI's Add/Remove Programs icon, the Linux packages' hicolor icons (`packaging/build.ps1` writes its 16–256 px frames as `simple-git-desktop.png`), the installer bitmaps and the Microsoft Store package's taskbar and Start images |
| `src/SimpleGit.Desktop/Assets/SimpleGitDesktop.png` | The 256 px frame as a separate file |
| `packaging/macos/SimpleGitDesktop.icns` | The macOS bundle icon (`Contents/Resources`, `CFBundleIconFile`), which the DMG also uses as its volume icon: 16–256 px and their @2x forms |
| `packaging/windows/installer/Banner.bmp`, `Dialog.bmp` | The installer wizard art: the banner holds the 40 px frame, the dialog the 96 px frame |
| `packaging/windows/msix/Assets/` | The Store package's images, drawn by `dotnet run packaging/windows/msix/make-assets.cs` from the `.ico` and the masters |
| `docs/images/icon.png` | The icon in the README (256 px) |

The `.ico`, `.icns`, Linux PNGs and installer bitmaps came with the brand kit. The Linux PNGs are the `.ico`'s frames
byte for byte, and each `.icns` entry equals the `.ico` frame of the same pixel size. `make-bitmaps.ps1` draws the
`.ico`'s 40 px and 96 px frames 1:1 and rewrites the two bitmaps byte for byte, and `make-assets.cs -- --check` finds
no difference in the Store images. The SVGs are stored with LF line endings. The R32 reference project
(`src/SimpleGit.R32`) keeps R32's own icon.
