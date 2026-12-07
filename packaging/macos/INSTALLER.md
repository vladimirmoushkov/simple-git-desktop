# macOS disk image (DMG)

`GitWorktreeClient-<version>-osx-arm64.dmg` is the drag-to-install download for Macs with Apple silicon. It carries
the signed `Git Worktree Client.app` from the portable zip, byte for byte, next to a link to `/Applications`. It is
built and checked on Linux in Docker. No Mac was available: **nothing about it has been tried on macOS** (see
[Untested](#untested)).

## Build

```powershell
pwsh packaging/installers/macos.ps1 -Archive artifacts/packages/0.33.0/GitWorktreeClient-0.33.0-osx-arm64.zip -OutputDirectory artifacts/packages/0.33.0
```

Needs PowerShell 7.4+ and Docker (Linux containers). The script reads version, commit and commit time from the zip's
`.manifest.json` beside it and stops if the zip does not match that manifest. It builds the `gwc-dmg:1` image on
first use (`packaging/docker/dmg.Dockerfile`; after changing the Dockerfile, remove the image or raise the tag), builds
the DMG in one container (`packaging/macos/make-dmg.sh`), reads it back in a fresh one (`packaging/macos/verify-dmg.sh`),
and only then writes into `-OutputDirectory`:

| File | Content |
| --- | --- |
| `GitWorktreeClient-<version>-osx-arm64.dmg` | the image |
| `GitWorktreeClient-<version>-osx-arm64.dmg.manifest.json` | size, SHA-256, build facts, tool versions, and one line per entry relative to the volume root (`path`, `size`, `sha256`, `mode`; `kind` for symlinks, hashed over the link target) |
| `GitWorktreeClient-<version>-osx-arm64.dmg.verify.txt` | the build and read-back report |

The sidecars carry the full image name (`.dmg.manifest.json`), because `<name>.manifest.json` already belongs to the
zip. Any failure exits non-zero and leaves no `.dmg` in the output folder (the working folder
`.dmg-work-<name>` stays for inspection). Both containers together took 2 to 2.5 minutes on this machine under heavy load.

## What is in the image

| Entry | Content |
| --- | --- |
| `Git Worktree Client.app` | the bundle from the zip, unchanged: every file's bytes and mode, the 212 relative symlinks in `Contents/MacOS`, `_CodeSignature` |
| `Applications` | symlink to `/Applications`, the drag target |
| `.VolumeIcon.icns` | the app's icon (the bundle's `GitWorktreeClient.icns`, 16 to 256 px); the volume root carries the custom-icon flag |
| `.DS_Store` | the window: icon view, 128 px icons, 12 pt labels, a 640 x 280 window at (100, 100) without toolbar, sidebar, path bar or status bar, the app at (140, 120) and Applications at (500, 120) |

Finder hides the two dot files. The zip's `README.txt` is not carried, so the window shows only the app and the link;
its first-start text belongs in the release notes ([below](#first-open-on-a-mac-gatekeeper)).

- **Format:** read-only UDIF, zlib level 9 (UDZO), 256 KiB chunks. Disk layout as libdmg-hfsplus writes it: driver
  descriptor map, Apple partition map, ATAPI driver partition, one `Apple_HFSX` partition, free space.
- **Volume:** HFS+ "Git Worktree Client", case-insensitive, not journaled, 4 KiB blocks, sized to its contents plus
  2 % and 16 MiB (0.33.0: a 198 MiB volume with 15 MiB free). Root folder `drwxr-xr-x`; every entry owned by 0:0 (a
  copy dragged out of the image belongs to the user who copies it).
- **Modes:** every folder, file and symlink has the zip's mode: folders `0755`, the 20 Mach-O files `0755`, other
  files `0644`, symlinks `0777`. The icon and `.DS_Store` are `0644`.
- **Dates:** each entry's creation, modification, attribute, access and backup date, the root folder's creation and
  modification date, and the volume's creation and modification date are the commit time (`mkfs.hfsplus` leaves the
  root folder's other three dates at 0, "never").
- **Reproducible:** a rebuild from the same zip gives the same bytes. The clock is frozen at the commit time with
  libfaketime while the volume is written, entries are added in byte order of their paths, and the volume UUID
  (random from `mkfs.hfsplus`) is set to the first 8 bytes of SHA-256(`"<image file name> <commit>"`).

## Decisions

**Writer: Mozilla's libdmg-hfsplus** (`hfsplus` and `dmg`), the tools Firefox's Linux-built DMGs are made with, at
the revision Firefox's build fetches (`e18579b`, 2026-10-14; `taskcluster/kinds/fetch/toolchains.yml` in Firefox),
with the SHA-256 of GitHub's archive of that commit pinned. `hfsplus` writes into an HFS+ volume file entry by entry,
with no mount and no privileges; `dmg build` compresses it into UDIF. The empty volume comes from `mkfs.hfsplus`
(hfsprogs 540.1.linux3, the Linux port of Apple's `newfs_hfs`, the same source version Firefox builds its
`mkfs.hfsplus` from; Ubuntu 24.04 still packages it, Debian 12 does not). The other routes need a Mac (`hdiutil`, and
`dmgbuild`, `create-dmg` and `appdmg`, which drive it) or a privileged container (an HFS+ mount through the kernel);
`genisoimage -hfs` writes classic HFS, which has no Unix modes and no symlinks.

**Entry by entry in path order** (`mkdir`, `add`, `chmod`, `symlink`) rather than `hfsplus addall`: `addall` walks the
folder in directory-listing order, which depends on the filesystem, and with it the catalog layout and the image bytes.

**Two in-place fixes after libdmg-hfsplus** (`packaging/macos/hfs-finish.py`; fixed-size fields only, then
`fsck.hfsplus`): the volume UUID (above), and the symlink modes. libdmg-hfsplus writes every symlink as `0644` and its
`chmod` follows the link, so the 213 symlinks are set to `0777` afterwards, as the zip has them.

**UDZO.** Every macOS version reads it, and zlib is libdmg-hfsplus's oldest compression path. Sizes for the 0.33.0
volume: UDZO 62.7 MB, ULFO (LZFSE) 62.8 MB, UDBZ (bzip2) 58.8 MB, ULMO (LZMA level 5, 1 MiB chunks, what Firefox
ships) 44.1 MB. ULMO would save 18.6 MB per download and macOS 10.15 and later read it (this app needs 14.0), but
neither dmg2img 1.6.7 (it exits 0 and writes 5 KB) nor 7-Zip 23.01 ("Unsupported Method") reads it, which would leave
`read-dmg.py` as the read-back's only decompressor. Switching is `-c lzma -l 5 -r 2048` in `make-dmg.sh`, plus a
second reader.

**`.DS_Store`:** written by `packaging/macos/dmg-layout.py` with `ds_store` 1.3.4 (pure Python, from the dmgbuild
project), with the records dmgbuild writes for every image (`vSrn`, `bwsp`, `icvp`, `icvl`, `Iloc`) and the window,
icon size and positions of dmgbuild's documented example. It is read back by an independent parser in `read-dmg.py`
and checked value by value. Whether Finder shows the window this way is untested; if Finder ignores the file, the
image opens in the user's default view, which is still usable.

**Volume icon:** `.VolumeIcon.icns` plus the custom-icon flag on the root folder, as Firefox and dmgbuild set it. The
largest image in the icon is 256 px (the source `.ico` has nothing larger).

Not included: a background image (it cannot be checked without a Mac), a license agreement, a code signature on the
image, notarization (both need an Apple Developer ID).

## Verification (0.33.0)

Built from `GitWorktreeClient-0.33.0-osx-arm64.zip` (62,312,610 bytes, sha256 `bb61f331…6fde`, commit `24a769c`):

| Check | Result |
| --- | --- |
| Image | `GitWorktreeClient-0.33.0-osx-arm64.dmg`: 62,705,213 bytes (59.8 MiB; the zip is 59.4 MiB, +0.6 %), sha256 `c17960cc35301ac4dbacd507c5b813cced0f61aa85fef919c028ab5aa0d83e0e` |
| Reproducible | five builds through `macos.ps1` (three with libdmg-hfsplus `38476dd`, two with `e18579b`: the same source), byte-identical |
| `read-dmg.py` (this folder, standard-library Python, no shared code with the writers) | koly trailer v4, data fork and master CRC-32, 5 blkx tables with their CRC-32, partition map, both volume headers, the B-trees, every catalog record, extents against the allocation bitmap: 0 problems |
| dmg2img 1.6.7 | its HFS+ partition is byte-identical to `read-dmg.py`'s (two decompressors agree) |
| fsck.hfsplus 540.1 | "The volume Git Worktree Client appears to be OK" (run before compression and on dmg2img's partition) |
| 7-Zip 23.01 (container) | `7z t`: Everything is Ok, 451 files, 8 folders; listing and extraction |
| 7-Zip 26.04 (Windows host, read only) | `7z t`: Everything is Ok; its listing equals 23.01's (459 entries: kind, mode, size) |
| Against the zip | 458 entries (7 folders, 238 files, 213 symlinks), 0 differences in kind, mode, size, SHA-256 or link target in `read-dmg.py`'s listing and tree, 7-Zip's listing and 7-Zip's tree; every date 2026-12-07 00:53:21 UTC; owners 0:0; `Applications` -> `/Applications`; `.VolumeIcon.icns` equals the app icon; `.DS_Store` values as written |
| Signature and seal | `check-seal.py` on the bundle as extracted by `read-dmg.py` and by 7-Zip: 20 Mach-O files with every code page, Info.plist and CodeResources bound, 213 resource files, 19 nested Mach-O cdhashes, 212 symlinks, 0 problems; `rcodesign print-signature-info` reads the main executable (`ADHOC`, `org.gitworktreeclient.GitWorktreeClient`) |
| Negative tests | an image whose main executable is `0644`, one with one byte of `Info.plist` changed, and one with a flipped byte in the compressed data all fail verification (the mode in all four views; the byte by SHA-256, and the seal check; the flipped byte in `read-dmg.py`) |

`rcodesign verify` is not used: it cannot check ad-hoc signatures (see `docs/PACKAGING.md`).

## Untested

No Mac was available, so all runtime behaviour is untested:

- that macOS opens the image and mounts the volume (macOS normally verifies a downloaded image's checksums the first
  time it is opened; the checksums were verified here by `read-dmg.py` and 7-Zip);
- that Finder shows the window as laid out, the volume icon, and the Applications link with the Applications icon;
- dragging the app to Applications, and Gatekeeper's reaction when it is first opened (below);
- that the app then starts (see the macOS items in `docs/PACKAGING.md`);
- `hdiutil verify`, `hdiutil imageinfo`, `codesign --verify --deep --strict` and `spctl --assess` on a Mac;
- any macOS version (the bundle's minimum is 14.0) and Intel Macs (the bundle is arm64 only; the README says so).

## First open on a Mac (Gatekeeper)

The app is ad-hoc signed (no Apple Developer ID) and not notarized. Browsers mark downloads as quarantined, and macOS
checks a quarantined app the first time it is opened; apps that are not notarized are blocked until the user allows
them. Text for the release notes:

1. Open the downloaded `.dmg` and drag **Git Worktree Client** onto **Applications**. Eject the disk image.
2. Open Git Worktree Client from Applications. The first time, macOS refuses ("Apple cannot check “Git Worktree
   Client” for malicious software", or a similar message). Click **Done** (or **OK**), not **Move to Trash**.
3. Open **System Settings > Privacy & Security**, scroll down to **Security** and click **Open Anyway** next to the
   message about Git Worktree Client. The warning appears again: click **Open** (macOS may ask for your password).
   macOS keeps the app as an exception, and it opens normally from then on.

   On macOS 14 and earlier, Control-click (or right-click) the app in Finder, choose **Open**, then **Open** in the
   dialog, which does the same. macOS 15 no longer allows this shortcut.

Or, in Terminal (any version), remove the download mark, then open the app normally:

```sh
xattr -dr com.apple.quarantine "/Applications/Git Worktree Client.app"
```

Notes:

- Open the app from Applications, not from the mounted image: a quarantined app opened where it was downloaded runs
  from a hidden, randomized read-only location (App Translocation).
- If macOS says the app "is damaged and can’t be opened", it does not accept the signature. Please report it (with the
  macOS version). The `xattr` command above skips the download check and is the way to start the app in that case.
- Sources: Apple Support, "Safely open apps on your Mac" (support.apple.com/102445, published 2026-05-27: Open Anyway
  in Privacy & Security, the warning appears again with **Open**, the app is saved as an exception); Apple Developer
  News, "Updates to runtime protection in macOS Sequoia" (2024-08-06: Control-click no longer overrides Gatekeeper,
  users go to System Settings > Privacy & Security).
- Not confirmed (no Mac): the exact dialog wording for this app on macOS 14 and 15, whether macOS asks for a password,
  how long the Open Anyway button stays, which message an ad-hoc-signed (rather than unsigned) app gets, and the
  behaviour on macOS versions after 15.
