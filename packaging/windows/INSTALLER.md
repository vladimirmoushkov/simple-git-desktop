# Windows installer (MSI)

A per-user MSI of the portable `win-x64` package, built with WiX Toolset 5.0.2.

A statement or command marked *not tried* was read from the scripts and has not been run as written here.

| File | What it is |
| --- | --- |
| `packaging/installers/windows.ps1` | Builds, validates and checks the MSI from the portable zip |
| `packaging/windows/installer/Package.wxs` | The package: folders, shortcut, Add/Remove Programs, upgrades, wizard |
| `packaging/windows/installer/Banner.bmp`, `Dialog.bmp` | Wizard art (493 × 58, 493 × 312), drawn by `make-bitmaps.ps1` |
| `packaging/windows/installer/make-bitmaps.ps1` | Draws the two bitmaps from the app icon's 40 px and 96 px frames (`SimpleGitDesktop.ico`) and `design/palette.json`; `-Preview` renders mock pages |
| `packaging/windows/installer/Read-MsiTables.ps1` | Prints what an MSI says about itself (read-only), for review and QA |
| `.config/dotnet-tools.json` | Pins the `wix` .NET tool to 5.0.2 for this repository |

The Microsoft Store package (MSIX) is built from the same zip; see [Microsoft Store (MSIX)](#microsoft-store-msix) at
the end.

## Build

```powershell
pwsh packaging/installers/windows.ps1 -Archive artifacts/packages/<v>/SimpleGitDesktop-<v>-win-x64.zip -OutputDirectory artifacts/packages/<v>
```

Writes `SimpleGitDesktop-<version>-win-x64.msi` and `SimpleGitDesktop-<version>-win-x64.msi.manifest.json` (size,
SHA-256, product and package codes, source zip, validation result). Needs Windows, PowerShell 7.4+, the .NET SDK and,
on first use, nuget.org (*not tried*). Exit code non-zero on
any failure. The script:

1. checks the zip against its `.manifest.json` (hash, size), unpacks it and checks every file;
2. writes `Files.wxs`: every file of the zip at the same relative path, one component per folder;
3. `dotnet tool restore` (WiX 5.0.2), then the UI and Util extensions 5.0.2 into `artifacts/tools/wix/.wix/` with
   `wix extension add`; their DLLs must match the SHA-256 values pinned in the script (checked against nuget.org);
4. `wix build`; any WiX warning fails the build;
5. sets the package code (derived from the inputs) and the MSI's timestamps (commit time), see Reproducibility;
6. `wix msi validate` (all ICEs); an error, or a warning not accepted in the script, fails the build;
7. `msiexec /a <msi> /qn TARGETDIR=<work folder>`: an administrative install only unpacks the files, it registers
   nothing and writes nothing outside the work folder. Every file must match the zip (path, size, SHA-256), with no
   extra file and nothing outside the install folder.

`-TestVersion <other version>` builds a test package from the same zip with another version number
(`SimpleGitDesktop-<version>-win-x64-test.msi`, its own product code) for upgrade and downgrade tests. Never publish one.
`-KeepWork` keeps the work folder (`<OutputDirectory>/.stage/msi-win-x64`: `Files.wxs`, build log, administrative
image and its log).

## Decisions

**WiX 5.0.2.** WiX 5 is MS-RL, with no other terms. WiX 6 and 7 ship the binaries under the Open Source Maintenance Fee
EULA (`OSMFEULA.txt` in the NuGet packages, which set `requireLicenseAcceptance`): the source stays MS-RL, but users
of the binaries pay a monthly fee when they generate revenue with the software (v6), or when they use it in
revenue-generating activities and have US$10,000 or more of annual gross revenue (v7). Whether that applies to this
project depends on how it will be distributed and funded, which is not decided, and the project would not get anything
it needs from 6 or 7. 5.0.2 is the last 5.x release, so it will not get fixes; the build uses no Burn bundle and no
custom code beyond WiX's own UI and launch actions. Moving to WiX 6 or 7 later means changing the version in
`.config/dotnet-tools.json` and the extension version and hashes in `windows.ps1`; the source is v4 schema and should
not need changes.

**Per user, no elevation.** `Scope="perUser"` (summary word count 10: compressed, no elevation). Default folder
`%LOCALAPPDATA%\Programs\Simple Git Desktop`, changeable in the wizard or with `INSTALLFOLDER=...`. The chosen folder
is stored in `HKCU\Software\SimpleGitDesktop\InstallFolder` and read back on upgrade, repair and removal, so a custom
folder is kept. `ALLUSERS` on the command line is refused (a launch condition), because a per-machine install of
files in a profile folder would be broken for other users.

**Components.** One component per folder (two: the top folder and `licenses\`), each with a value under
`HKCU\Software\SimpleGitDesktop` as its key path, which is what ICE38 asks of files in a profile folder; plus one for the
shortcut and one for the folder record. Component GUIDs are derived from the folder name and stay the same across
versions. Upgrades remove the old version completely before installing the new one (`RemoveExistingProducts` after
`InstallValidate`), so a component whose file list changes between versions is not a problem. Each profile folder has a
`RemoveFolder` entry (ICE64), which removes it on uninstall only when it is empty: `%LOCALAPPDATA%\Programs` goes only
if nothing else is in it.

**What uninstall removes.** The installed files, both folders, the shortcut, the `HKCU\Software\SimpleGitDesktop`
values and, once empty, the key (expected Windows Installer behaviour; QA step 6 checks it), the Add/Remove Programs entry (for a per-user
product Windows Installer keeps it under `HKLM\…\Installer\UserData\<user SID>\Products`, not under
`HKCU\…\Uninstall`) and its cached icon.
It does not touch `%LOCALAPPDATA%\SimpleGitDesktop` (settings) or anything the app writes elsewhere. Files someone
adds to the install folder stay, with the folder; the installer never deletes folders recursively, because the folder
can be one the user picked.

**Start menu.** "Simple Git Desktop" directly under the user's Start menu Programs folder, not advertised, target
`[INSTALLFOLDER]SimpleGitDesktop.exe`, working folder the install folder; its icon is the executable's own (the app
icon). No desktop shortcut.

**Add/Remove Programs.** Name "Simple Git Desktop", publisher "Vladimir Moushkov", version, icon (`ARPPRODUCTICON`,
the app's `.ico`), help, about and update links to `https://github.com/vladimirmoushkov/simple-git-desktop` (update:
`/releases`), install location, no Modify button (WixUI_InstallDir sets `ARPNOMODIFY`); Repair and Uninstall stay.

**Upgrades.** UpgradeCode `{581FE9CD-B57B-46A2-9B2E-85FF2C05DDF8}`: never change it. `MajorUpgrade` with
`AllowSameVersionUpgrades`: a newer version, or another build of the same version, replaces the installed one in place.
A newer installed version stops an older package with "A newer version of Simple Git Desktop is already installed…"
(exit code 1603 when quiet). The product code is derived from the inputs, so installing the same MSI again finds the
product installed: the wizard offers Repair and Remove, and a quiet `/i` changes nothing.

**Files in use.** Windows Installer's Restart Manager support, unchanged: WixUI includes the files-in-use page that
offers to close the app; quiet installs use the default behaviour.

**Wizard.** WixUI_InstallDir: Welcome, folder, ready, progress, finish; maintenance: Repair, Remove. No licence page:
two navigation events with a higher order override WixUI's Welcome → licence and folder → licence steps (Windows
Installer runs only the NewDialog event with the largest order). **To add the licence**, put the RTF at
`packaging/windows/installer/License.rtf`; the build then passes it to WixUI and the stock licence page appears.
(Without it the unused licence dialog still exists in the MSI, holding WiX's placeholder text.) The finish page offers
"Launch Simple Git Desktop", ticked, after a first install or an upgrade only; quiet installs never start the app.

**Bitmaps.** White banner with a 40 px icon at the right (the page title and description are drawn in black over the
left part); the dialog bitmap has a 164 px near-white band (`PanelBg`, edge `Line`) with a 96 px icon, and white where
WixUI draws its text (from x = 180 px). No gradients, no text. Windows Installer stretches them with the dialog
(2× at 200 %), so they are flat by design. `make-bitmaps.ps1 -Preview <folder>` renders the Welcome, folder and Finish
pages at 100, 150 and 200 % with WixUI's positions and fonts, the bitmaps stretched by nearest neighbour; the layout
values are at the top of the script.

**Payload.** Exactly the zip's files (the executable, `README.txt` and `licenses/`) at the same paths, checked on every
build through the administrative image. `README.txt` is the zip's and speaks of both the installed and the unpacked
copy.

**Reproducibility.** Product code and package code are name-based GUIDs over the version, the zip's SHA-256, the WiX
version and the installer sources (text sources with LF line endings, so the checkout's line endings do not matter).
WiX writes the cabinet with the files' times (set to the commit time; stored as UTC, so the build machine's time zone
does not matter) and is otherwise deterministic, except for three summary fields and the compound file's root time,
which the script sets to the derived package code and the commit time. (*Not tried*: two builds with the same bytes.)

## Not tried

- A real install, upgrade, repair or removal with these files, except what the release smoke test does (install,
  `--version`, self-check, removal).
- The wizard on screen.
- Windows 10, a non-English Windows, a roaming profile.
- Signing: the MSI is unsigned, so SmartScreen warns on download.

## Install test by hand (needs the user's permission; changes the current user's profile)

*Not tried.* Run in PowerShell 7 as the user, not elevated. Every `msiexec` call is quiet (`/qn`): no window. Do not start the app
normally (it would use the real settings); the self-check runs headless with its own repository and temporary settings. Skip the
files-in-use case on the user's machine: when Windows Installer cannot close a headless process it schedules the
replacement for the next reboot (exit 3010).

```powershell
# --- inputs: the MSI under test and two test packages from the same zip ---
$repo  = (git rev-parse --show-toplevel)                           # this repository's checkout
$v     = '1.0.0'; $lower = '1.0.0'; $newer = '1.0.1'      # the version under test, and two for the test packages
$zip   = "$repo\artifacts\packages\$v\SimpleGitDesktop-$v-win-x64.zip"   # the zip under test
$work  = Join-Path $env:LOCALAPPDATA "Temp\simplegit-msi-qa-$([Guid]::NewGuid().ToString('N').Substring(0, 8))"
New-Item -ItemType Directory $work | Out-Null
Copy-Item $zip, ($zip -replace '\.zip$', '.manifest.json') $work   # never build inside the release folder
$zipCopy = Join-Path $work (Split-Path $zip -Leaf)
pwsh $repo\packaging\installers\windows.ps1 -Archive $zipCopy -OutputDirectory $work\msi
pwsh $repo\packaging\installers\windows.ps1 -Archive $zipCopy -OutputDirectory $work\msi -TestVersion $lower
pwsh $repo\packaging\installers\windows.ps1 -Archive $zipCopy -OutputDirectory $work\msi -TestVersion $newer
$msi  = "$work\msi\SimpleGitDesktop-$v-win-x64.msi"          # record its SHA-256 (sidecar .manifest.json)
$same = "$work\msi\SimpleGitDesktop-$lower-win-x64-test.msi"     # same version, other product code
$up   = "$work\msi\SimpleGitDesktop-$newer-win-x64-test.msi"     # newer version

$installer = New-Object -ComObject WindowsInstaller.Installer
$dir  = Join-Path $env:LOCALAPPDATA 'Programs\Simple Git Desktop'
$lnk  = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Simple Git Desktop.lnk'
$key  = 'HKCU:\Software\SimpleGitDesktop'
$sid  = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$codes = [ordered]@{}; foreach ($m in $msi, $same, $up) { $codes[(Split-Path $m -Leaf)] = (Get-Content "$m.manifest.json" -Raw | ConvertFrom-Json).msi.productCode }
function Invoke-Msi([string] $Arguments) { (Start-Process msiexec.exe -ArgumentList $Arguments -Wait -PassThru -NoNewWindow).ExitCode }
function Show-State {                         # 5 = installed for this user, -1 = not installed
    foreach ($name in $codes.Keys) { '{0,-44} {1} {2}' -f $name, $codes[$name], $installer.ProductState($codes[$name]) } }
function Get-Entries {                        # Add/Remove Programs entries named Simple Git Desktop (this user, per machine)
    # Per-user MSI products keep their properties under UserData\<user SID>; Windows Installer also writes the usual
    # HKLM\...\Uninstall\{product code} key for Add/Remove Programs (seen on Windows 11 26300). Both go on uninstall.
    foreach ($s in $sid, 'S-1-5-18') {
        Get-ChildItem "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Installer\UserData\$s\Products" -ErrorAction SilentlyContinue |
            ForEach-Object { Get-ItemProperty "$($_.PSPath)\InstallProperties" -ErrorAction SilentlyContinue } |
            Where-Object DisplayName -eq 'Simple Git Desktop' |
            Select-Object DisplayName, DisplayVersion, Publisher, InstallLocation, DisplayIcon, HelpLink, URLInfoAbout, URLUpdateInfo, NoModify, UninstallString }
    foreach ($u in 'HKCU:', 'HKLM:', 'HKLM:\SOFTWARE\WOW6432Node' | ForEach-Object { "$_\Software\Microsoft\Windows\CurrentVersion\Uninstall" }) {
        Get-ChildItem $u -ErrorAction SilentlyContinue | Get-ItemProperty | Where-Object DisplayName -eq 'Simple Git Desktop' |
            Select-Object PSPath, DisplayName, DisplayVersion }
}
function Test-Files([string] $Folder) {      # the installed files against the zip's manifest
    $m = Get-Content ($zipCopy -replace '\.zip$', '.manifest.json') -Raw | ConvertFrom-Json
    $bad = foreach ($f in $m.files) { $p = Join-Path $Folder ($f.path -replace '^[^/]+/', '')
        if (-not (Test-Path -LiteralPath $p) -or (Get-FileHash -LiteralPath $p).Hash -ne $f.sha256.ToUpper()) { $f.path } }
    $extra = (Get-ChildItem -LiteralPath $Folder -Recurse -File).Count - $m.files.Count
    "missing or different: $(@($bad).Count); extra: $extra"
}

# --- 0. before: record the state ---
Show-State; Get-Entries                                   # expect: -1 for all three; no entries
Test-Path $dir, $lnk, $key                                # expect: False False False
$programsBefore = Test-Path (Join-Path $env:LOCALAPPDATA 'Programs')
$settings = Get-ChildItem -Recurse -File (Join-Path $env:LOCALAPPDATA 'SimpleGitDesktop') -ErrorAction SilentlyContinue | Get-FileHash

# --- 1. install ---
Invoke-Msi "/i `"$msi`" /qn /l*v `"$work\1-install.log`""                 # expect 0, and no UAC prompt
Show-State                                                # expect 5 for the release MSI only
Get-Entries                                               # the UserData entry ($v, publisher, links, InstallLocation
                                                          #   "$dir\", NoModify 1) and the HKLM Uninstall key of the same product
$installer.ProductInfo($codes["SimpleGitDesktop-$v-win-x64.msi"], 'ProductIcon')   # %APPDATA%\Microsoft\Installer\{code}\AppIcon.ico,
                                                          #   which exists (DisplayIcon stays empty: Apps reads the product icon)
Test-Files $dir                                           # expect 0 and 0
$s = (New-Object -ComObject WScript.Shell).CreateShortcut($lnk); $s.TargetPath; $s.WorkingDirectory; $s.Description
Get-ItemProperty $key                                     # InstallFolder = "$dir\", StartMenuShortcut, Files:., Files:licenses
# headless self-check from the installed folder (nothing is written into $dir)
# a GUI-subsystem exe: PowerShell's & does not wait for it, Start-Process -Wait does
(Start-Process "$dir\SimpleGitDesktop.exe" -ArgumentList '--selfcheck','--area','all' -Wait -PassThru -NoNewWindow).ExitCode   # expect 0

# --- 2. the same MSI again, then a repair ---
Invoke-Msi "/i `"$msi`" /qn /l*v `"$work\2-again.log`""                   # expect 0; Show-State and Get-Entries unchanged
Remove-Item "$dir\README.txt"
Invoke-Msi "/fa `"$msi`" /qn /l*v `"$work\2-repair.log`""                 # expect 0
Test-Files $dir                                           # expect 0 and 0 (README.txt restored)

# --- 3. same version, other build: replaces ---
Invoke-Msi "/i `"$same`" /qn /l*v `"$work\3-same-version.log`""           # expect 0
Show-State; Get-Entries                                   # 5 for the $lower test package only; one entry
Test-Files $dir                                           # expect 0 and 0

# --- 4. upgrade ---
Invoke-Msi "/i `"$up`" /qn /l*v `"$work\4-upgrade.log`""                  # expect 0
Show-State; Get-Entries                                   # 5 for the $newer test package only; one entry, $newer
Test-Files $dir                                           # expect 0 and 0, same folder

# --- 5. downgrade is refused ---
Invoke-Msi "/i `"$msi`" /qn /l*v `"$work\5-downgrade.log`""               # expect 1603
Select-String 'A newer version of Simple Git Desktop is already installed' "$work\5-downgrade.log"
Show-State                                                # still 5 for the $newer one only

# --- 6. uninstall and check that nothing remains ---
$code = $codes["SimpleGitDesktop-$newer-win-x64-test.msi"]
Invoke-Msi "/x `"$up`" /qn /l*v `"$work\6-uninstall.log`""                # expect 0
Show-State; Get-Entries                                   # expect -1 for all three; no entries
Test-Path $dir, $lnk, $key, "$env:APPDATA\Microsoft\Installer\$code"      # expect False False False False
Test-Path (Join-Path $env:LOCALAPPDATA 'Programs')        # as before ($programsBefore), unless it held nothing else
$after = Get-ChildItem -Recurse -File (Join-Path $env:LOCALAPPDATA 'SimpleGitDesktop') -ErrorAction SilentlyContinue | Get-FileHash
Compare-Object @($settings) @($after) -Property Path, Hash # expect no output: settings untouched

# --- 7. a custom folder is kept across an upgrade and removed on uninstall ---
$custom = Join-Path $work 'SimpleGitDesktop Custom'
Invoke-Msi "/i `"$msi`" /qn INSTALLFOLDER=`"$custom`" /l*v `"$work\7-custom.log`""   # expect 0
Test-Files $custom; Test-Path $dir                        # 0 and 0; False
Invoke-Msi "/i `"$up`" /qn /l*v `"$work\7-custom-upgrade.log`""           # expect 0
Test-Files $custom; Test-Path $dir                        # still in $custom; False
Invoke-Msi "/x `"$up`" /qn /l*v `"$work\7-custom-uninstall.log`""         # expect 0
Test-Path $custom, $lnk, $key; Show-State; Get-Entries    # False False False; -1 for all; no entries
```

Keep the logs in `$work` with the report; remove `$work` afterwards.

## Microsoft Store (MSIX)

The same zip makes the Store package: [docs/PACKAGING.md](../../docs/PACKAGING.md#microsoft-store-msix).

| File | What it is |
| --- | --- |
| `packaging/windows/msix/build-msix.ps1` | Builds the unsigned `.msix`; `build.ps1` runs it after the MSI |
| `packaging/windows/msix/AppxManifest.xml` | The package manifest; `{{VERSION}}` becomes `<major>.<minor>.<patch>.0` |
| `packaging/windows/msix/Assets/`, `make-assets.cs` | The Start, taskbar, tile and Store images and the script that draws them |
| `packaging/windows/msix/MsixTools.psm1` | makeappx, makepri and signtool from the pinned NuGet package |
| `packaging/windows/msix/Test-MsixInstall.ps1`, `Test-MsixChildWrite.ps1` | Local install test, and where a child process writes |
