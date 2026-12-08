# Simple Git Desktop icon

The approved app icon is drawn differently per size, so each size stays legible. The D has one blue stroke from stem to
bowl, and the G includes its own amber lower-right stroke. `preview.png` shows the three bands enlarged and at their
native sizes on light and dark backgrounds.

| Sizes | Artwork | Master |
| --- | --- | --- |
| 16, 20, 24 px | Vertical SGD initials beside a commit line | `SimpleGitDesktop-small.svg`; the 16 px frame has its own pixel-aligned `SimpleGitDesktop-small-16.svg` |
| 28, 32, 40, 48 px | Compact fused Git graph with three shared commit dots | `SimpleGitDesktop-medium.svg` |
| 64, 96, 128, 256 px and above | Full Git graph with the amber commit on the G elbow | `SimpleGitDesktop-large.svg` |

`SimpleGitDesktop-512.png` is a 512 px transparent export of the full graph for general use.

## Where it is used

| File | Use |
| --- | --- |
| `src/SimpleGit.Desktop/Assets/SimpleGitDesktop.ico` | 11 PNG frames, 16–256 px, each from its size band: the Windows executable (`ApplicationIcon`), the window icon, the MSI's Add/Remove Programs icon, the Linux packages' hicolor icons (`packaging/build.ps1` writes its 16–256 px frames as `simple-git-desktop.png`), and the installer bitmaps |
| `src/SimpleGit.Desktop/Assets/SimpleGitDesktop.png` | The 256 px frame as a separate file |
| `packaging/macos/SimpleGitDesktop.icns` | The macOS bundle icon (`Contents/Resources`, `CFBundleIconFile`), which the DMG also uses as its volume icon: 16–256 px and their @2x forms |
| `packaging/windows/installer/Banner.bmp`, `Dialog.bmp` | The installer wizard art: the banner holds the 40 px compact graph, the dialog the 96 px full graph |
| `docs/images/icon.png` | The icon in the README (256 px) |

The `.ico`, `.icns`, Linux PNGs and installer bitmaps came with the approved artwork. The Linux PNGs are the `.ico`'s
frames byte for byte, and each `.icns` entry equals the `.ico` frame of the same pixel size. `make-bitmaps.ps1` draws the
`.ico`'s 40 px and 96 px frames 1:1 and rewrites the two bitmaps byte for byte. The SVGs are stored with LF line
endings. The R32 reference project (`src/SimpleGit.R32`) keeps R32's own icon.
