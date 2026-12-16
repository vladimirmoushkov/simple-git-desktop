#requires -Version 7.4
<#
.SYNOPSIS
  Builds the Linux installer packages of Simple Git Desktop (.deb, .rpm, Arch .pkg.tar.zst) from the portable
  Linux package, with nFPM in Docker.

.DESCRIPTION
  Reads version, commit and commit time from the portable package's .manifest.json (next to -Archive), checks the
  archive against it, fills in packaging/linux/nfpm.yaml once per format and runs packaging/linux/build-packages.sh
  in the simplegit-nfpm image (packaging/docker/nfpm.Dockerfile, built on first use). The packages install exactly the
  archive's files:

    /opt/simple-git-desktop/app/               the self-contained application (the archive's app/)
    /opt/simple-git-desktop/simple-git-desktop the launcher
    /usr/bin/simple-git-desktop                symlink to the launcher
    /usr/share/applications/simple-git-desktop.desktop
    /usr/share/icons/hicolor/<size>/apps/simple-git-desktop.png
    /usr/share/man/man1/simple-git-desktop.1.gz
    licences: /usr/share/doc/simple-git-desktop/copyright (deb), /usr/share/licenses/simple-git-desktop/ (rpm, Arch)

  Writes into -OutputDirectory, per format, the package and <package without extension>.manifest.json (package
  size and SHA-256, build facts, dependencies, one line per installed file), and build-linux-installers.log.
  Exits non-zero on any failure; a format that failed leaves no package behind.

.PARAMETER License
  The project licence as an SPDX expression for the package metadata. Default: GPL-3.0-or-later.

.PARAMETER LicenseFile
  The project licence text, only for an archive without app/licenses/LICENSE (the app's build puts the project's
  LICENSE and NOTICE there). Installed as /usr/share/licenses/simple-git-desktop/LICENSE (rpm, Arch) and put at the
  top of the Debian copyright file.

.PARAMETER MinimumGitVersion
  The oldest Git the packages accept. 2.36: the app runs "git worktree list --porcelain -z", which older Git rejects
  (Ubuntu 22.04 has 2.34.1 and fails the shell self-check).

.EXAMPLE
  pwsh packaging/installers/linux.ps1 -Archive artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-linux-x64.tar.gz -OutputDirectory artifacts/packages/0.33.0
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Archive,
    [Parameter(Mandatory)] [string] $OutputDirectory,
    [string[]] $Formats = @('deb', 'rpm', 'archlinux'),
    [string] $License = 'GPL-3.0-or-later',
    [string] $LicenseFile,
    [ValidatePattern('^\d+\.\d+(\.\d+)?$')] [string] $MinimumGitVersion = '2.36',
    [string] $Copyright = 'Vladimir Moushkov',
    [string] $Maintainer = 'Vladimir Moushkov <21225376+vladimirmoushkov@users.noreply.github.com>',
    [string] $Homepage = 'https://github.com/vladimirmoushkov/simple-git-desktop',
    [string] $Image = 'simplegit-nfpm:1',
    [switch] $KeepStage
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$packaging = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Import-Module (Join-Path $packaging 'lib/Packaging.psm1') -Force

# Accept 'a,b' as well as @('a','b') (pwsh -File passes a comma list as one string).
$Formats = @($Formats | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
foreach ($format in $Formats) { if ($format -notin 'deb', 'rpm', 'archlinux') { throw "Unknown format '$format' (deb, rpm, archlinux)" } }

# ---------------------------------------------------------------- the portable package and its manifest
$Archive = (Resolve-Path -LiteralPath $Archive).Path
if (-not $Archive.EndsWith('.tar.gz')) { throw "$Archive is not a .tar.gz" }
$sourceManifestPath = $Archive.Substring(0, $Archive.Length - '.tar.gz'.Length) + '.manifest.json'
if (-not (Test-Path -LiteralPath $sourceManifestPath)) { throw "No manifest next to the archive: $sourceManifestPath" }
$sourceText = Get-Content -LiteralPath $sourceManifestPath -Raw
$source = $sourceText | ConvertFrom-Json
# The commit time as written (ConvertFrom-Json turns it into a DateTime whose conversion back depends on the PowerShell
# version and the time zone).
if ($sourceText -notmatch '"commitTimeUtc":\s*"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ)"') { throw "$sourceManifestPath has no commitTimeUtc" }
$commitTimeText = $Matches[1]
if ($source.runtime -ne 'linux-x64') { throw "$sourceManifestPath is for $($source.runtime), not linux-x64" }
if ($source.package.file -ne (Split-Path $Archive -Leaf)) { throw "$sourceManifestPath describes $($source.package.file), not $(Split-Path $Archive -Leaf)" }
$problems = Test-PackageAgainstManifest -Package $Archive -ManifestPath $sourceManifestPath
if ($problems.Count) { throw "$(Split-Path $Archive -Leaf) does not match its manifest: $($problems -join '; ')" }
$root = ($source.executable -split '/')[0]   # the archive's root folder
# "rust" for the GPUI edition (packaging/build.ps1 -Edition rust); older manifests have no edition and are the C# app.
$edition = $source.PSObject.Properties['edition']?.Value ?? 'csharp'
$paths = @($source.files | ForEach-Object { $_.path })
foreach ($required in 'app/SimpleGitDesktop', 'simple-git-desktop', 'share/applications/simple-git-desktop.desktop') {
    if ("$root/$required" -notin $paths) { throw "The archive has no $root/$required" }
}

$version = [string]$source.version
if ($version -notmatch '^(\d+\.\d+\.\d+)(?:-([0-9A-Za-z.-]+))?$') { throw "Version '$version' is not major.minor.patch[-pre-release]" }
$numeric = $Matches[1]
$prerelease = if ($Matches.Count -gt 2) { $Matches[2] } else { $null }
# Pre-releases sort before the release: "~" in Debian and RPM versions; letters straight after the digits for pacman.
$debVersion = if ($prerelease) { "$numeric~$prerelease" } else { $numeric }
$archVersion = if ($prerelease) { "$numeric$($prerelease -replace '-', '.')" } else { $numeric }
$packageRelease = '1'
$glibc = [string]$source.glibcFloor
if ($glibc -notmatch '^\d+\.\d+$') { throw "The manifest has no usable glibcFloor ('$glibc')" }
$commitTime = [DateTimeOffset]::ParseExact($commitTimeText, "yyyy-MM-dd'T'HH:mm:ss'Z'", [Globalization.CultureInfo]::InvariantCulture,
    [Globalization.DateTimeStyles]::AssumeUniversal).UtcDateTime

$targets = [ordered]@{
    deb = [pscustomobject]@{ File = "simple-git-desktop_${debVersion}_amd64.deb"; Version = $debVersion; ConfigVersion = $debVersion; Release = ''; Architecture = 'amd64' }
    rpm = [pscustomobject]@{ File = "simple-git-desktop-$debVersion-$packageRelease.x86_64.rpm"; Version = "$debVersion-$packageRelease"; ConfigVersion = $debVersion; Release = $packageRelease; Architecture = 'x86_64' }
    archlinux = [pscustomobject]@{ File = "simple-git-desktop-$archVersion-$packageRelease-x86_64.pkg.tar.zst"; Version = "$archVersion-$packageRelease"; ConfigVersion = $archVersion; Release = $packageRelease; Architecture = 'x86_64' }
}
function Get-ManifestPath([string] $Directory, [string] $File) {
    $stem = $File -replace '\.(deb|rpm|pkg\.tar\.zst)$', ''
    Join-Path $Directory "$stem.manifest.json"
}

if ($LicenseFile) { $LicenseFile = (Resolve-Path -LiteralPath $LicenseFile).Path }

New-Item -ItemType Directory -Force $OutputDirectory | Out-Null
$out = (Resolve-Path -LiteralPath $OutputDirectory).Path
$log = Join-Path $out 'build-linux-installers.log'
Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
foreach ($format in $Formats) {
    foreach ($old in (Join-Path $out $targets[$format].File), (Get-ManifestPath $out $targets[$format].File)) {
        Remove-Item -LiteralPath $old -ErrorAction SilentlyContinue
    }
}
Write-Host "Simple Git Desktop $version ($($source.commit.Substring(0, 10))) linux installers: $($Formats -join ', ') -> $out"

# ---------------------------------------------------------------- stage: configuration and generated files
$stageParent = Join-Path $out '.stage'
$stage = Join-Path $stageParent 'linux-installers'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null

# Texts of the licence files the archive carries (app/licenses/*).
$licenceEntries = @($source.files | Where-Object { $_.path -match "^$([regex]::Escape($root))/app/licenses/[^/]+$" } | ForEach-Object { $_.path })
if (-not $licenceEntries.Count) { throw 'The archive has no app/licenses/ files' }
$licenceTexts = [ordered]@{}
$fileStream = [System.IO.File]::OpenRead($Archive)
try {
    $gzip = [System.IO.Compression.GZipStream]::new($fileStream, [System.IO.Compression.CompressionMode]::Decompress)
    $reader = [System.Formats.Tar.TarReader]::new($gzip)
    try {
        while ($null -ne ($entry = $reader.GetNextEntry())) {
            if ($entry.Name -notin $licenceEntries) { continue }
            $text = [System.IO.StreamReader]::new($entry.DataStream, [System.Text.UTF8Encoding]::new($false)).ReadToEnd()
            $licenceTexts[($entry.Name -split '/')[-1]] = $text.Replace("`r`n", "`n").TrimEnd()
        }
    } finally { $reader.Dispose(); $gzip.Dispose() }
} finally { $fileStream.Dispose() }

$summary = 'Desktop app for everyday Git work across several worktrees'
$body = @(
    'Simple Git Desktop is a desktop app for everyday Git work across multiple'
    'checkouts (worktrees) of the same repository: stage and review changes with'
    'unified or side-by-side diffs, browse and search the history, and create,'
    'switch and remove worktrees and branches. It uses the installed Git.'
    ''
    'The app is self-contained (it includes the .NET runtime) and is installed in'
    '/opt/simple-git-desktop. It is an X11 client; on Wayland it runs through'
    'Xwayland.'
)
if ($edition -eq 'rust') {
    $body = @(
        $body[0..2]
        'switch and remove worktrees and branches. It reads and writes repositories'
        'itself and needs no Git installation.'
        ''
        'The app is one native executable, installed in /opt/simple-git-desktop. It'
        'draws on the GPU (Vulkan) and runs natively on Wayland and X11.'
    )
}
function Format-YamlBlock([string[]] $Lines) { ($Lines | ForEach-Object { if ($_) { "  $_" } else { '' } }) -join "`n" }
function ConvertTo-YamlString([string] $Value) { $Value | ConvertTo-Json -Compress }

# The application folder: every file of the archive's app/, and each directory explicitly (owned by the package).
$appFiles = @($paths | Where-Object { $_.StartsWith("$root/app/", [StringComparison]::Ordinal) } | ForEach-Object { $_.Substring("$root/app/".Length) })
$appDirs = [System.Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal)
foreach ($file in $appFiles) {
    $parts = $file.Split('/')
    for ($depth = 1; $depth -lt $parts.Length; $depth++) { [void]$appDirs.Add(($parts[0..($depth - 1)] -join '/')) }
}
function Get-AppContent([string] $Payload) {
    foreach ($dir in @('') + @($appDirs)) {
        "  - dst: $(ConvertTo-YamlString ("/opt/simple-git-desktop/app" + $(if ($dir) { "/$dir" })))"
        '    type: dir'
        '    file_info: { mode: 0755 }'
    }
    # Modes as unpacked from the archive (and 0644 shared libraries in payload-deb), read by nFPM from the files.
    foreach ($file in $appFiles) {
        "  - src: $(ConvertTo-YamlString "$Payload/app/$file")"
        "    dst: $(ConvertTo-YamlString "/opt/simple-git-desktop/app/$file")"
    }
}

# Icons: every hicolor PNG of the archive, at the same place under /usr/share/icons.
$icons = @($paths | ForEach-Object { if ($_ -match "^$([regex]::Escape($root))/share/icons/(hicolor/\d+x\d+/apps/simple-git-desktop\.png)$") { $Matches[1] } })
if (-not $icons.Count) { throw 'The archive has no hicolor icons' }
function Get-IconContent([string] $Payload) {
    foreach ($icon in $icons) {
        "  - src: $(ConvertTo-YamlString "$Payload/share/icons/$icon")"
        "    dst: $(ConvertTo-YamlString "/usr/share/icons/$icon")"
        '    file_info: { mode: 0644 }'
    }
}

# Licence files for RPM (marked %license) and Arch (nFPM leaves "type: license" entries out of Arch packages, so
# they are plain files there); Debian has them in the copyright file.
function Get-LicenceContent([string] $Source, [string] $Name) {
    foreach ($packager in 'rpm', 'archlinux') {
        "  - src: $(ConvertTo-YamlString $Source)"
        "    dst: $(ConvertTo-YamlString "/usr/share/licenses/simple-git-desktop/$Name")"
        if ($packager -eq 'rpm') { '    type: license' }
        '    file_info: { mode: 0644 }'
        "    packager: $packager"
    }
}
$licenceLines = @(foreach ($name in $licenceTexts.Keys) { Get-LicenceContent "/work/payload/app/licenses/$name" $name })
# The archive normally carries the project's LICENSE itself; -LicenseFile is only for one that does not.
if ($LicenseFile -and $licenceTexts.Contains('LICENSE')) {
    Write-Host "  -LicenseFile ignored: the archive has app/licenses/LICENSE"
    $LicenseFile = $null
}
if ($LicenseFile) {
    Copy-Item -LiteralPath $LicenseFile -Destination (Join-Path $stage 'LICENSE')
    $licenceLines += Get-LicenceContent '/work/gen/LICENSE' 'LICENSE'
}

$template = Join-Path $packaging $(if ($edition -eq 'rust') { 'rust/nfpm.yaml' } else { 'linux/nfpm.yaml' })
foreach ($format in $Formats) {
    $target = $targets[$format]
    $description = switch ($format) {
        'deb' { Format-YamlBlock (@($summary) + ($body | ForEach-Object { if ($_) { $_ } else { '.' } })) }
        'rpm' { Format-YamlBlock $body }
        'archlinux' { Format-YamlBlock @($summary) }
    }
    $payload = if ($format -eq 'deb') { '/work/payload-deb' } else { '/work/payload' }
    $tokens = @{
        VERSION = $target.ConfigVersion; RELEASE = $target.Release; MAINTAINER = $Maintainer; VENDOR = $Copyright
        HOMEPAGE = $Homepage; LICENSE = $License; MTIME = $commitTime.ToString('yyyy-MM-ddTHH:mm:ssZ')
        DESCRIPTION = $description; SUMMARY = $summary; GLIBC = $glibc; GIT_MIN = $MinimumGitVersion; RPM_ICU = 'libicu'; PAYLOAD = $payload
        CHANGELOG = if ($format -eq 'rpm') { 'changelog: /work/gen/changelog-rpm.yml' } else { '' }
        APP = ((Get-AppContent $payload) -join "`n"); ICONS = ((Get-IconContent $payload) -join "`n"); LICENSE_FILES = ($licenceLines -join "`n")
    }
    Copy-TextTemplate $template (Join-Path $stage "nfpm-$format.yaml") $tokens
}

# Changelogs: one entry for this build. RPM: chglog format, which nFPM turns into %changelog (version-release, as
# rpmlint expects). Debian: the changelog of a package without a Debian revision (build-packages.sh compresses it).
$note = "Simple Git Desktop $version, built from commit $($source.commit.Substring(0, 10))."
$changelog = @(
    "- semver: $(ConvertTo-YamlString "$version-$packageRelease")"
    "  date: $($commitTime.ToString('yyyy-MM-ddTHH:mm:ssZ'))"
    "  packager: $(ConvertTo-YamlString $Maintainer)"
    '  changes:'
    "    - commit: $($source.commit)"
    "      note: $(ConvertTo-YamlString "$note Release notes: $Homepage/releases")"
) -join "`n"
[System.IO.File]::WriteAllText((Join-Path $stage 'changelog-rpm.yml'), "$changelog`n", [System.Text.UTF8Encoding]::new($false))
$debianDate = $commitTime.ToString('ddd, dd MMM yyyy HH:mm:ss', [Globalization.CultureInfo]::InvariantCulture) + ' +0000'
$debianChangelog = @(
    "simple-git-desktop ($debVersion) stable; urgency=medium"
    ''
    "  * $note"
    '    Release notes:'
    "    $Homepage/releases"
    ''
    " -- $Maintainer  $debianDate"
) -join "`n"
[System.IO.File]::WriteAllText((Join-Path $stage 'changelog'), "$debianChangelog`n", [System.Text.UTF8Encoding]::new($false))

# Debian copyright file.
# The project's own texts (LICENSE, NOTICE from app/licenses, or -LicenseFile) first; the rest are third-party.
$projectNames = @('LICENSE', 'NOTICE')
$projectLicence = $null
if ($LicenseFile) { $projectLicence = (Get-Content -LiteralPath $LicenseFile -Raw).Replace("`r`n", "`n").TrimEnd() }
elseif ($licenceTexts.Contains('LICENSE')) { $projectLicence = $licenceTexts['LICENSE'] }
$licenceSection = "Licence: $License"
if ($licenceTexts.Contains('NOTICE')) { $licenceSection += "`n`n$($licenceTexts['NOTICE'])" }
$licenceSection += if ($projectLicence) { "`n`n$projectLicence" } else { "`n`nSee $Homepage for the licence text." }
$thirdPartyNames = @($licenceTexts.Keys | Where-Object { $_ -notin $projectNames })
# The Rust edition's THIRD-PARTY-LICENSES.txt (every crate with its licence text, about 1 MB) is named with its
# installed path instead of being copied into this file; the small texts are inlined.
$largeLicences = @('THIRD-PARTY-LICENSES.txt')
$thirdPartyList = ($thirdPartyNames | ForEach-Object { if ($_ -in $largeLicences) { "  $_ (in full: /opt/simple-git-desktop/app/licenses/$_)" } else { "  $_" } }) -join "`n"
$thirdPartyTexts = ($thirdPartyNames | Where-Object { $_ -notin $largeLicences } | ForEach-Object { "`n---------------------------------------------------------------- $_`n`n$($licenceTexts[$_])" }) -join "`n"
Copy-TextTemplate (Join-Path $packaging 'linux/copyright') (Join-Path $stage 'copyright') @{
    VERSION = $version; HOMEPAGE = $Homepage; ARCHIVE = (Split-Path $Archive -Leaf); COMMIT = $source.commit
    COPYRIGHT = "$($commitTime.Year) $Copyright"; LICENSE_SECTION = $licenceSection
    THIRD_PARTY_LIST = $thirdPartyList; THIRD_PARTY_TEXTS = $thirdPartyTexts
}
Copy-TextTemplate (Join-Path $packaging 'linux/simple-git-desktop.1') (Join-Path $stage 'simple-git-desktop.1') @{
    VERSION = $version; DATE = $commitTime.ToString('yyyy-MM-dd'); HOMEPAGE = $Homepage
}

# ---------------------------------------------------------------- build in Docker
$docker = (Get-Command docker -ErrorAction SilentlyContinue)?.Source
if (-not $docker) { throw 'Docker (Linux containers) is needed to build the Linux installer packages.' }
& $docker image inspect $Image *> $null
if ($LASTEXITCODE -ne 0) {
    Write-Host "Building the $Image image"
    & $docker build -q -t $Image -f (Join-Path $packaging 'docker/nfpm.Dockerfile') (Join-Path $packaging 'docker') 2>&1 | Tee-Object -FilePath $log -Append | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "docker build of $Image failed (see $log)" }
}
$specs = foreach ($format in $Formats) { "$format=$($targets[$format].File)=$($targets[$format].Version)" }
$arguments = @('run', '--rm', '--network', 'none',
    '-v', "$(Split-Path $Archive):/in:ro", '-v', "${stage}:/stage", '-v', "${out}:/out", '-v', "${packaging}:/scripts:ro",
    $Image, 'sh', '/scripts/linux/build-packages.sh', "/in/$(Split-Path $Archive -Leaf)", $source.package.sha256, '/out', '/stage') + $specs
& $docker @arguments 2>&1 | Tee-Object -FilePath $log -Append | ForEach-Object {
    if ("$_" -match '^(===|  ->|  contents:|  depends:|FAIL|nfpm |source:)') { Write-Host "  $_" }
}
$dockerExit = $LASTEXITCODE
# The container runs as root and wrote the stage folder and the packages: hand them back to the user who runs this
# script (on a Linux CI runner nothing else could delete the stage folder). Windows and macOS Docker mounts map the
# owner themselves.
if ($IsLinux) {
    & $docker run --rm --network none -v "${stage}:/stage" -v "${out}:/out" $Image chown -R "$(& id -u):$(& id -g)" /stage /out 2>&1 | Tee-Object -FilePath $log -Append | Out-Null
    if ($LASTEXITCODE -ne 0) { Write-Warning "Could not give $stage and $out back to the current user (exit code $LASTEXITCODE)" }
}
if ($dockerExit -ne 0) { throw "Building the Linux installer packages failed (exit code $dockerExit, see $log)" }
$nfpmVersion = (Select-String -LiteralPath $log -Pattern '^nfpm (\S+)' | Select-Object -First 1).Matches[0].Groups[1].Value

# ---------------------------------------------------------------- manifests
$built = foreach ($format in $Formats) {
    $target = $targets[$format]
    $package = Join-Path $out $target.File
    if (-not (Test-Path -LiteralPath $package)) { throw "$package was not written" }
    $read = { param([string] $Kind) , [string[]]@(Get-Content -LiteralPath (Join-Path $stage "$format.$Kind.txt") | Where-Object { $_ }) }
    $entries = @(Get-Content -LiteralPath (Join-Path $stage "$format.files.tsv") | Where-Object { $_ } | ForEach-Object {
        $f = $_ -split "`t"
        $item = [ordered]@{ path = $f[0]; size = [long]$f[1]; sha256 = $f[2]; mode = $f[3] }
        if ($f[4] -ne 'file') { $item['kind'] = $f[4]; $item['target'] = $f[5] }
        $item
    })
    $header = [ordered]@{
        schema = 'simplegit-package-manifest/1'
        product = $source.product
        version = $version
        runtime = 'linux-x64'
        format = $format
        packageName = 'simple-git-desktop'
        packageVersion = $target.Version
        architecture = $target.Architecture
        commit = $source.commit
        commitDirty = $source.commitDirty
        commitTimeUtc = $commitTimeText
        buildTimeUtc = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
        buildHost = [System.Runtime.InteropServices.RuntimeInformation]::OSDescription
        builtWith = "nFPM $nfpmVersion in Docker ($Image, packaging/docker/nfpm.Dockerfile)"
        source = [ordered]@{ file = $source.package.file; size = $source.package.size; sha256 = $source.package.sha256 }
        dotnetRuntimeVersion = $source.PSObject.Properties['dotnetRuntimeVersion']?.Value
        avaloniaVersion = $source.PSObject.Properties['avaloniaVersion']?.Value
        edition = $edition
        glibcFloor = $glibc
        license = $License
        depends = & $read 'depends'
        recommends = & $read 'recommends'
        suggests = & $read 'suggests'
        package = [ordered]@{ file = $target.File; size = (Get-Item -LiteralPath $package).Length; sha256 = Get-Sha256 $package }
        fileCount = $entries.Count
        unpackedSize = [long](($entries | ForEach-Object { $_.size } | Measure-Object -Sum).Sum)
        files = '__FILES__'
    }
    # The .NET facts exist only for the C# edition.
    foreach ($key in 'dotnetRuntimeVersion', 'avaloniaVersion') { if ($null -eq $header[$key]) { $header.Remove($key) } }
    $lines = foreach ($item in $entries) { '    ' + ($item | ConvertTo-Json -Compress) }
    $json = ($header | ConvertTo-Json -Depth 6).Replace('"__FILES__"', "[`n" + ($lines -join ",`n") + "`n  ]")
    $manifest = Get-ManifestPath $out $target.File
    [System.IO.File]::WriteAllText($manifest, $json.Replace("`r`n", "`n") + "`n", [System.Text.UTF8Encoding]::new($false))
    [pscustomobject]@{ Format = $format; Package = $target.File; Size = $header.package.size; Files = $entries.Count; Sha256 = $header.package.sha256 }
}

if (-not $KeepStage) {
    # Cleanup of temporary files must not fail a build whose packages are done and checked. On Linux, files the
    # container wrote as root are handed back above; if something is still not removable, say what and carry on.
    try {
        Remove-Item -Recurse -Force $stage
        if (-not (Get-ChildItem -LiteralPath $stageParent -Force)) { Remove-Item -LiteralPath $stageParent }
    } catch {
        Write-Warning "Could not remove the stage folder: $($_.Exception.Message)"
        if (-not $IsWindows) { & ls -ldn $out $stageParent $stage 2>&1 | ForEach-Object { Write-Host "  $_" }; & id 2>&1 | ForEach-Object { Write-Host "  $_" } }
    }
}
$built | Format-Table Format, Package, @{ n = 'MB'; e = { '{0:N1}' -f ($_.Size / 1MB) } }, Files, Sha256 -AutoSize | Out-String -Width 220 | Write-Host
