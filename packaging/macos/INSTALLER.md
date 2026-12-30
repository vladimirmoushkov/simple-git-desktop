# macOS disk image

`SimpleGitDesktop-<version>-osx-arm64.dmg` holds the app of the portable zip for Apple silicon, an Applications link
and the app icon as the volume icon. It opens as a plain list.

Nothing here has been run as written: the statements are read from the scripts (*not tried*).

## Build

On a Mac with Apple silicon:

```sh
pwsh packaging/build.ps1                    # the zip and the DMG, into artifacts/packages/<version>/
```

`packaging/build.ps1` runs two scripts with the Mac's own tools; no Docker.

**`packaging/rust/macos-sign-and-zip.sh`**

1. checks that the bundle holds exactly one Mach-O, `Contents/MacOS/SimpleGitDesktop`, arm64 only;
2. sets `LSMinimumSystemVersion` to its `minos` and sets the file modes;
3. signs the bundle ad hoc with `codesign` and verifies it (`--deep --strict`);
4. zips it with every time set to the commit time, unpacks the zip with `ditto`, verifies the signature again and runs
   `--version`. The report is `SimpleGitDesktop-<version>-osx-arm64.verify.txt`.

**`packaging/rust/macos-dmg.sh`** `<signed zip> <dmg> <epoch> "Simple Git Desktop" <report>`

1. makes an HFS+ image with `hdiutil` from the app of the zip, the Applications link and `.VolumeIcon.icns`, and sets
   the volume's custom-icon flag;
2. converts it to a compressed read-only image (UDZO) and verifies it;
3. attaches it read-only, checks the link and the icon, verifies the signature and runs `--version` from the image.

The DMG's manifest (`<dmg>.manifest.json`) names the source zip and both SHA-256 values; the report is
`<dmg>.verify.txt`.

## The bundle

| Path | What |
| --- | --- |
| `Contents/Info.plist` | bundle id: `$BundleId` in `packaging/build.ps1` |
| `Contents/MacOS/SimpleGitDesktop` | the one executable |
| `Contents/Resources/SimpleGitDesktop.icns` | the icon, `packaging/macos/SimpleGitDesktop.icns` |
| `Contents/Resources/licenses/` | the licences |

## Signing

The signature is ad hoc and the app is not notarized, so macOS blocks a downloaded copy until the person allows it; the
steps are in `packaging/rust/README.macos.txt`, which the zip carries.

## Test

```sh
sh packaging/smoke-macos.sh artifacts/packages/<v>/SimpleGitDesktop-<v>-osx-arm64.zip
sh packaging/smoke-macos.sh artifacts/packages/<v>/SimpleGitDesktop-<v>-osx-arm64.dmg
```

The smoke test checks the package's SHA-256, for the DMG its format, link and icon, then the bundle's version,
architecture and signature, `--version`, the self-check and one start on the desktop. Gatekeeper's verdict is reported
and not judged.
