# macOS installer (DMG)

A drag-to-install disk image for Macs with Apple silicon, `SimpleGitDesktop-<version>-osx-arm64.dmg`, built on Linux
in Docker from the portable package `SimpleGitDesktop-<version>-osx-arm64.zip`. It carries the zip's signed
`Simple Git Desktop.app` byte for byte, next to a link to `/Applications`. Nothing is rebuilt or re-signed. No Mac was
available: **the image has not been opened on macOS** (see [Not tested](#not-tested)).

| File | What it is |
| --- | --- |
| `packaging/installers/macos.ps1` | Checks the zip, builds the DMG in one container, reads it back in another, writes the DMG and its sidecars |
| `packaging/docker/dmg.Dockerfile` | The `simplegit-dmg:1` image: the writers, the readers, every source pinned |
| `packaging/macos/make-dmg.sh` | Builds the image (runs in the container) |
| `packaging/macos/hfs-finish.py` | Sets the volume UUID and the symlink modes in the finished HFS+ volume |
| `packaging/macos/dmg-layout.py` | Writes the `.DS_Store` (the Finder window) |
| `packaging/macos/verify-dmg.sh` | Reads the image back with other tools and checks it (runs in a fresh container) |
| `packaging/macos/read-dmg.py` | An independent UDIF + HFS+ reader (standard-library Python, no code shared with the writers) |
| `packaging/macos/check-dmg.py` | Compares what the readers saw with the zip |

## Build

```powershell
pwsh packaging/installers/macos.ps1 -Archive artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-osx-arm64.zip -OutputDirectory artifacts/packages/0.33.0
```

`build.ps1` runs this after the portable packages. Writes:

- `SimpleGitDesktop-<version>-osx-arm64.dmg`;
- `SimpleGitDesktop-<version>-osx-arm64.dmg.manifest.json` (schema `simplegit-package-manifest/1`): format, volume name and
  UUID, tool versions, the source zip's name/size/SHA-256, the image's size and SHA-256, and one line per entry of the
  volume (`path` relative to the volume root, `size`, `sha256`, `mode`; symlinks `kind`, hashed over the target). The
  sidecars carry the full image name because `<name>.manifest.json` already belongs to the zip;
- `SimpleGitDesktop-<version>-osx-arm64.dmg.verify.txt`: the build and read-back report.

Needs PowerShell 7.4+ and Docker (Linux containers); network only to build the image. Both containers together take
2 to 2.5 minutes on the (heavily loaded) development machine. Exit code non-zero on any failure. The `.dmg` is moved
into the output folder only after it has been verified, and old outputs of the same name are deleted first, so a
failed build leaves no image there (its working folder `.dmg-work-<name>` stays for inspection). The script:

1. checks the zip's size and SHA-256 against its `.manifest.json`, and reads version, commit and commit time from it;
2. builds the `simplegit-dmg:1` image on first use from `packaging/docker/dmg.Dockerfile` (about 5 minutes; after changing
   the Dockerfile, remove the image or raise the tag): Ubuntu 24.04 pinned by digest; Mozilla's
   [libdmg-hfsplus](https://github.com/mozilla/libdmg-hfsplus) built from commit `e18579b` (the archive's SHA-256
   pinned); hfsprogs 540.1.linux3 (`mkfs.hfsplus`, `fsck.hfsplus`), libfaketime, 7-Zip, dmg2img from Ubuntu;
   `ds_store` 1.3.4 and `mac_alias` 2.2.4 wheels and rcodesign 0.29.0, each pinned by SHA-256;
3. runs `make-dmg.sh` in a container: unpacks the zip with Info-ZIP (modes and symlinks kept); stages the app, the
   volume icon and the `.DS_Store`; makes an empty HFS+ volume file with `mkfs.hfsplus`; adds every folder, file and
   symlink with libdmg-hfsplus's `hfsplus` tool in byte order of the path, setting each mode; adds the Applications
   link and the root's custom-icon flag; runs `hfs-finish.py` and `fsck.hfsplus`; compresses the volume with
   libdmg-hfsplus's `dmg build` (zlib level 9). The clock is frozen at the commit time (libfaketime) throughout;
4. runs `verify-dmg.sh` in a fresh container: `read-dmg.py` (UDIF structure and every checksum, the partition map, the
   HFS+ volume, then extracts it); dmg2img decompresses the image on its own, and its HFS+ partition must be
   byte-identical to `read-dmg.py`'s; `fsck.hfsplus` on that partition; `7z t`, a 7-Zip listing and extraction;
   `check-dmg.py` compares the zip with both listings and both extracted trees (kind, mode, size, SHA-256, link
   target, dates, owners, the `.DS_Store` values); `check-seal.py` on the app as each reader extracted it, and
   `rcodesign print-signature-info` on the main executable;
5. writes the manifest and the report, then moves the image into place.

**Reproducibility.** The same zip gives the same image bytes. Every date in the volume is the commit time, entries
are added in a fixed order, and the volume UUID, which `mkfs.hfsplus` makes random, is set to the first 8 bytes of
SHA-256(`"<image file name> <commit>"`). libdmg-hfsplus has no other source of variation: its UDIF segment ID comes
from an unseeded `rand()`, the same on every run. To check a published image, rebuild it from the published zip and
compare the SHA-256 with `SHA256SUMS`.

## Layout

| Entry | What |
| --- | --- |
| `Simple Git Desktop.app` | the zip's bundle, unchanged: every file's bytes and mode, the 212 relative symlinks in `Contents/MacOS`, `_CodeSignature` |
| `Applications` | symlink to `/Applications` (the drag target) |
| `.VolumeIcon.icns` | the app's icon (the bundle's `SimpleGitDesktop.icns`, 16 to 256 px); the volume root has the custom-icon flag |
| `.DS_Store` | the Finder window (below) |

Finder hides the two dot files. The zip's `README.txt` is not carried: the window shows only the app and the link.

**The Finder window**, as the `.DS_Store` describes it: icon view; 640 x 280 points at (100, 100) on screen; no
toolbar, sidebar, path bar, status bar or tab bar; 128 px icons with 12 pt labels below them; arranged by nothing (free
positions); the app's icon centred at (140, 120) and the Applications link at (500, 120), side by side. No background
image (`backgroundType` 0, Finder's default background). The volume shows the app's icon on the desktop and in the
sidebar.

- **Format:** read-only UDIF, zlib level 9 (UDZO), 256 KiB chunks. Disk layout as libdmg-hfsplus writes it: driver
  descriptor map, Apple partition map, ATAPI driver partition, one `Apple_HFSX` partition, free space (as in Firefox's
  Linux-built images).
- **Volume:** HFS+ "Simple Git Desktop", case-insensitive, not journaled, 4 KiB blocks, sized to its contents plus
  2 % and 16 MiB (0.33.0: a 198 MiB volume with 15 MiB free). Root folder `drwxr-xr-x`, every entry owned by 0:0; a
  copy dragged out of the image belongs to the user who makes it.
- **Modes:** the zip's, entry for entry: folders `0755`, the 20 Mach-O files `0755`, other files `0644`, symlinks
  `0777`. The volume icon and `.DS_Store` are `0644`.
- **Dates:** each entry's creation, modification, attribute, access and backup date, the root folder's creation and
  modification date, and the volume's creation and modification date are the commit time (`mkfs.hfsplus` leaves the
  root folder's other three dates at 0, "never").

## Decisions

**Writer: Mozilla's libdmg-hfsplus** (`hfsplus` and `dmg`), the tools Firefox's Linux-built DMGs are made with, at the
revision Firefox's build fetches (`e18579b`, 2026-10-14, `taskcluster/kinds/fetch/toolchains.yml` in Firefox; the
default branch is ahead of it only by a CI workflow change). `hfsplus` writes into an HFS+ volume file entry by entry,
with no mount and no privileges; `dmg build` compresses it into UDIF. The empty volume comes from `mkfs.hfsplus`
(hfsprogs 540.1.linux3, the Linux port of Apple's `newfs_hfs`, the same source version Firefox builds its
`mkfs.hfsplus` from; Ubuntu 24.04 still packages it, Debian 12 does not). The other routes need a Mac (`hdiutil`, and
`dmgbuild`, `create-dmg` and `appdmg`, which drive it) or a privileged container (an HFS+ mount through the kernel);
`genisoimage -hfs` writes classic HFS, which has no Unix modes and no symlinks.

**Entry by entry, in path order** (`mkdir`, `add`, `chmod`, `symlink`), rather than `hfsplus addall`: `addall` walks the
folder in directory-listing order, which depends on the filesystem, and with it the catalog layout and the image bytes.

**Two in-place fixes after libdmg-hfsplus** (`hfs-finish.py`; fixed-size fields only, then `fsck.hfsplus`): the volume
UUID (see Reproducibility), and the symlink modes. libdmg-hfsplus writes every symlink as `0644` and its `chmod` follows
the link, so the 213 symlinks are set to `0777` afterwards, as the zip has them.

**UDZO.** Every macOS version reads it, and zlib is libdmg-hfsplus's oldest compression path. Sizes for the 0.33.0
volume: UDZO 62.7 MB, ULFO (LZFSE) 62.8 MB, UDBZ (bzip2) 58.8 MB, ULMO (LZMA level 5, 1 MiB chunks, what Firefox ships)
44.1 MB. ULMO would save 18.6 MB per download, and macOS 10.15 and later read it (the app needs 14.0), but neither
dmg2img 1.6.7 (it exits 0 and writes 5 KB) nor 7-Zip 23.01 ("Unsupported Method") reads it, which would leave
`read-dmg.py` as the only decompressor in the read-back. Switching is `-c lzma -l 5 -r 2048` in `make-dmg.sh`, plus a
second reader.

**`.DS_Store`.** Written with `ds_store` (pure Python, from the dmgbuild project), with the records dmgbuild writes for
every image (`vSrn`, `bwsp`, `icvp`, `icvl`, `Iloc`) and the window, icon size and positions of dmgbuild's documented
example; labels 12 pt (Finder's default size) instead of dmgbuild's 16. `read-dmg.py` parses it back with its own code
and `check-dmg.py` checks every value. If Finder ignores it, the image opens in the user's default view, which is still
usable.

**Volume icon.** `.VolumeIcon.icns` plus the custom-icon flag on the root folder, as Firefox and dmgbuild set it. The
largest image in the icon is 256 px: the approved `packaging/macos/SimpleGitDesktop.icns` has nothing larger.

**Not included:** a background image (its look cannot be checked without a Mac), a license agreement, a code signature
on the image, notarization (both need an Apple Developer ID), `README.txt` (the window holds only the app and the link;
the first-start steps are in [docs/INSTALL.md](../../docs/INSTALL.md) and below).

## What was verified (0.33.0 zip `bb61f331…`, commit `7935f9f`)

Written before the project was renamed from Git Worktree Client to Simple Git Desktop; names are as they were then.

- `GitWorktreeClient-0.33.0-osx-arm64.dmg`: 62,705,213 bytes (59.8 MiB, against 59.4 MiB for the zip, +0.6 %),
  SHA-256 `c17960cc35301ac4dbacd507c5b813cced0f61aa85fef919c028ab5aa0d83e0e`, volume UUID `8567495f5741e2ae`.
- Reproducible: six builds through `macos.ps1` gave the same bytes (three with libdmg-hfsplus `38476dd`, three with
  `e18579b`; their source is the same), into two different output folders.
- `read-dmg.py`: koly trailer version 4, data fork and master CRC-32, 5 blkx tables each with its CRC-32 over the
  decompressed data, every sector covered once, the partition map, both volume headers, the extents, catalog and
  attributes B-trees, every catalog record and thread, folder valences, file and folder counts, every fork's extents
  against the allocation bitmap: 0 problems.
- dmg2img 1.6.7: its HFS+ partition is byte-identical to `read-dmg.py`'s. `fsck.hfsplus` 540.1: "The volume Git
  Worktree Client appears to be OK" (before compression and on dmg2img's partition).
- 7-Zip 23.01 (container): `7z t` "Everything is Ok" (451 files, 8 folders). 7-Zip 26.04 on the Windows host
  (read only): `7z t` "Everything is Ok", and its listing equals 23.01's (459 entries: kind, mode, size).
- Against the zip: 458 entries (7 folders, 238 files, 213 symlinks), 0 differences in kind, mode, size, SHA-256 or
  link target in `read-dmg.py`'s listing and tree and in 7-Zip's listing and tree; every date the commit time
  (2026-12-07 00:53:21 UTC); owners 0:0; root `drwxr-xr-x` with the custom-icon flag; `Applications` ->
  `/Applications`; `.VolumeIcon.icns` equal to the app's icon; the `.DS_Store` values as written.
- Signature: `check-seal.py` on the app as extracted by `read-dmg.py` and by 7-Zip: every code page of the 20 Mach-O
  files, Info.plist and CodeResources bound by the main executable, 213 resource files, 19 nested Mach-O cdhashes, 212
  symlinks, 0 problems. `rcodesign print-signature-info` reads the main executable (`ADHOC`,
  `org.gitworktreeclient.GitWorktreeClient`). `rcodesign verify` is not used: it cannot check ad-hoc signatures (see
  [docs/PACKAGING.md](../../docs/PACKAGING.md)).
- Negative tests: an image whose main executable is `0644`, one with one byte of `Info.plist` changed, and one with a
  flipped byte in the compressed data all fail verification (the mode in all four views; the changed byte by SHA-256
  in three views and by the seal check; the flipped byte in `read-dmg.py`).

## Not tested

All runtime behaviour on a Mac. In particular, what a user would see:

- **Opening the image:** that macOS accepts and mounts it. A downloaded image is normally verified ("Verifying…")
  before it mounts; its checksums were verified here by `read-dmg.py` and 7-Zip, never by macOS.
- **The window:** whether Finder opens it by itself, whether it honours the size, position and hidden toolbar, where
  exactly the two icons land, how the labels look, and the background in Light and Dark Mode. Whether the
  Applications link shows the Applications folder icon with an alias arrow.
- **The volume icon** on the desktop and in the sidebar (256 px at most).
- **Dragging** the app to Applications (Finder copies the 212 symlinks as symlinks), ejecting, and running the copy.
- **Gatekeeper** on first start (below): the exact dialogs, and whether macOS treats the ad-hoc signature as "cannot
  be verified" or "damaged".
- That the app starts at all (see the macOS items in [docs/PACKAGING.md](../../docs/PACKAGING.md)).
- `hdiutil verify`, `hdiutil imageinfo`, `codesign --verify --deep --strict` and `spctl --assess` on a Mac; any macOS
  version (the app needs 14.0); Intel Macs (the image mounts there, but the app is arm64 only).

## First start on a Mac (for users)

The app is ad-hoc signed (no Apple Developer ID) and not notarized. Browsers mark downloads as quarantined, and macOS
checks a quarantined app the first time it opens; apps that are not notarized are blocked until the user allows them.

1. Open the downloaded `.dmg` and drag **Simple Git Desktop** onto **Applications**. Eject the disk image.
2. Open Simple Git Desktop from Applications. The first time, macOS refuses ("Apple cannot check “Simple Git
   Desktop” for malicious software", or similar). Click **Done** (or **OK**), not **Move to Trash**.
3. Open **System Settings › Privacy & Security**, scroll down to **Security** and click **Open Anyway** next to the
   message about Simple Git Desktop. The warning appears again: click **Open** (macOS may ask for your password).
   macOS keeps the app as an exception, and it opens normally from then on.

On macOS 14 and earlier, Control-click (or right-click) the app in Finder › **Open** › **Open** does the same; macOS 15
removed that shortcut. On any version, removing the quarantine flag in Terminal also works, then open the app normally:

```sh
xattr -dr com.apple.quarantine "/Applications/Simple Git Desktop.app"
```

- Open the app from Applications, not from the mounted image: a quarantined app opened where it was downloaded runs
  from a hidden, randomized read-only location (App Translocation).
- If macOS says the app "is damaged and can’t be opened", it does not accept the signature: please report it with the
  macOS version. The `xattr` command skips the download check and starts the app in that case.
- Sources: Apple Support, "Safely open apps on your Mac" (support.apple.com/102445, published 2026-05-27): Open Anyway
  in Privacy & Security, the warning appears again with **Open**, the app is saved as an exception. Apple Developer
  News, "Updates to runtime protection in macOS Sequoia" (2024-08-06): Control-click no longer overrides Gatekeeper.
- Not confirmed: the exact dialog wording for this app on macOS 14 and 15, the password prompt, how long the Open
  Anyway button stays, which message an ad-hoc-signed app gets, and the behaviour after macOS 15.

## QA on a Mac (first test)

`sh packaging/smoke-macos.sh SimpleGitDesktop-<version>-osx-arm64.dmg` runs the scripted part of this list (checksums,
attach, the Applications link and the volume icon, `codesign`, `spctl`, the self-checks and one start); the release
smoke-test workflow runs it on GitHub's macOS runners. What only a person can judge stays below.

On a Mac with Apple silicon, as a normal user, with the image downloaded through a browser so that it is quarantined:

```sh
shasum -a 256 SimpleGitDesktop-0.33.0-osx-arm64.dmg            # against SHA256SUMS
xattr -l SimpleGitDesktop-0.33.0-osx-arm64.dmg                 # com.apple.quarantine present
hdiutil imageinfo SimpleGitDesktop-0.33.0-osx-arm64.dmg | head -n 20   # Format: UDZO
hdiutil verify SimpleGitDesktop-0.33.0-osx-arm64.dmg           # checksums
```

Then double-click the image and record: whether the window opens by itself and matches [the layout](#layout) (take a
screenshot), the volume icon, and the Applications link's icon. Drag the app to Applications, eject, and check the copy:

```sh
codesign --verify --deep --strict --verbose=2 "/Applications/Simple Git Desktop.app"
spctl --assess --type execute --verbose "/Applications/Simple Git Desktop.app"   # expected: rejected (not notarized)
ls -l "/Applications/Simple Git Desktop.app/Contents/MacOS" | head               # symlinks kept, SimpleGitDesktop -rwxr-xr-x
```

Open the app and follow [First start](#first-start-on-a-mac-for-users), recording each dialog's text. Report the macOS
version, the image's SHA-256 and every message seen.
