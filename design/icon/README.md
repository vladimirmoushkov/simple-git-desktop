# Simple Git Desktop icon

The approved app icon: a Git graph with aligned commit rows. The ivory D stem is the main branch. The amber G has two
commit dots and joins the periwinkle outer arc at the middle merge. The coral S uses mirrored turns. `preview.png` shows
the icon at 16, 24, 32 and 48 px on light and dark backgrounds.

| File | What it is |
| --- | --- |
| `SimpleGitDesktop.svg` | The editable master |
| `SimpleGitDesktop-compact.svg` | The simplified artwork used for the 16–28 px frames |
| `SimpleGitDesktop-512.png` | A 512 px transparent PNG export for general use |
| `preview.png` | The icon at small sizes on light and dark backgrounds |

## Where it is used

| File | Use |
| --- | --- |
| `src/SimpleGit.Desktop/Assets/SimpleGitDesktop.ico` | 11 PNG frames, 16–256 px: the Windows executable (`ApplicationIcon`), the window icon, the MSI's Add/Remove Programs icon, and the Linux packages' hicolor icons (`packaging/build.ps1` writes its 16–256 px frames as `simple-git-desktop.png`) |
| `src/SimpleGit.Desktop/Assets/SimpleGitDesktop.png` | The 256 px image; `packaging/windows/installer/make-bitmaps.ps1` draws it into the installer art |
| `packaging/macos/SimpleGitDesktop.icns` | The macOS bundle icon (`Contents/Resources`, `CFBundleIconFile`), which the DMG also uses as its volume icon: 16–256 px and their @2x forms |
| `packaging/windows/installer/Banner.bmp`, `Dialog.bmp` | The installer wizard art |
| `docs/images/icon.png` | The icon in the README (256 px) |

The `.ico`, `.icns`, Linux PNGs and installer bitmaps came with the approved artwork. The Linux PNGs are the `.ico`'s
frames byte for byte, the `.icns` holds the same images, and `make-bitmaps.ps1` rewrites the two bitmaps from the 256 px
PNG byte for byte. The SVGs are stored with LF line endings. The R32 reference project (`src/SimpleGit.R32`) keeps R32's
own icon.
