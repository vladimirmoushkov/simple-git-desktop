#requires -Version 7.4
<#
.SYNOPSIS
  Builds the macOS disk image (DMG) of Simple Git Desktop from the signed portable zip.

.DESCRIPTION
  Reads version, commit and commit time from the zip's .manifest.json (beside it) and checks the zip against it.
  In the simplegit-dmg Docker image (packaging/docker/dmg.Dockerfile, built on first use) it then
    1. builds the image without mounting anything (packaging/macos/make-dmg.sh): an HFS+ volume
       "Simple Git Desktop" holding "Simple Git Desktop.app" exactly as signed in the zip, an Applications link,
       the app's icon as the volume icon and a .DS_Store for the window, compressed into a read-only UDIF image
       (UDZO, zlib level 9); every date in the volume is the commit time;
    2. reads it back in a fresh container with tools that did not write it (packaging/macos/verify-dmg.sh):
       read-dmg.py, dmg2img + fsck.hfsplus, 7-Zip; compares every entry with the zip and checks the signature and
       seal of the bundle as it comes out of the image.
  Writes, into -OutputDirectory:
    SimpleGitDesktop-<version>-osx-arm64.dmg
    SimpleGitDesktop-<version>-osx-arm64.dmg.manifest.json   size, SHA-256, build facts, one line per entry
    SimpleGitDesktop-<version>-osx-arm64.dmg.verify.txt      the build and read-back report
  Exits non-zero on any failure; the DMG is moved into place only after it has been verified.

.EXAMPLE
  pwsh packaging/installers/macos.ps1 -Archive artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-osx-arm64.zip -OutputDirectory artifacts/packages/0.33.0
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Archive,
    [Parameter(Mandatory)] [string] $OutputDirectory,
    [string] $Image = 'simplegit-dmg:1',
    [string] $VolumeName = 'Simple Git Desktop'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$packaging = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Import-Module (Join-Path $packaging 'lib/Packaging.psm1') -Force

function Invoke-Docker([string[]] $Arguments) {
    & $script:docker @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "docker $($Arguments[0..1] -join ' ') ... failed with exit code $LASTEXITCODE" }
}

# ---------------------------------------------------------------- source package
$archivePath = (Resolve-Path -LiteralPath $Archive).Path
$archiveDir = Split-Path $archivePath
$archiveFile = Split-Path $archivePath -Leaf
if ($archiveFile -notmatch '^SimpleGitDesktop-(.+)-osx-arm64\.zip$') { throw "$archiveFile is not a SimpleGitDesktop-<version>-osx-arm64.zip" }
$fileVersion = $Matches[1]
$sourceManifestPath = Join-Path $archiveDir ($archiveFile -replace '\.zip$', '.manifest.json')
if (-not (Test-Path -LiteralPath $sourceManifestPath)) { throw "$sourceManifestPath is missing" }
$source = Get-Content -LiteralPath $sourceManifestPath -Raw | ConvertFrom-Json
$archiveSha = Get-Sha256 $archivePath
$archiveSize = (Get-Item -LiteralPath $archivePath).Length
if ($source.runtime -ne 'osx-arm64' -or $source.package.file -ne $archiveFile) { throw "$sourceManifestPath does not describe $archiveFile" }
if ($source.package.sha256 -ne $archiveSha -or $source.package.size -ne $archiveSize) { throw "$archiveFile does not match its manifest (SHA-256 $archiveSha, $archiveSize bytes)" }
$version = [string]$source.version
if ($fileVersion -ne $version) { throw "$archiveFile names version $fileVersion, its manifest says $version" }
$commit = [string]$source.commit
# ConvertFrom-Json turns ISO dates into [datetime]; accept either form.
$commitTime = if ($source.commitTimeUtc -is [datetime]) { [DateTimeOffset]::new($source.commitTimeUtc.ToUniversalTime()) }
              else { [DateTimeOffset]::Parse([string]$source.commitTimeUtc, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AssumeUniversal) }
$epoch = $commitTime.ToUnixTimeSeconds()

$name = "SimpleGitDesktop-$version-osx-arm64"
$dmgFile = "$name.dmg"
# The volume UUID is derived from the image name and commit: the same commit gives the same image bytes.
$uuidBytes = [System.Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes("$dmgFile $commit"))
$volumeUuid = [Convert]::ToHexString($uuidBytes, 0, 8).ToLowerInvariant()
if ($volumeUuid.Substring(0, 8) -eq '00000000' -or $volumeUuid.Substring(8) -eq '00000000') { $volumeUuid = [Convert]::ToHexString($uuidBytes, 8, 8).ToLowerInvariant() }

New-Item -ItemType Directory -Force $OutputDirectory | Out-Null
$out = (Resolve-Path -LiteralPath $OutputDirectory).Path
$work = Join-Path $out ".dmg-work-$name"
if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
New-Item -ItemType Directory $work | Out-Null
foreach ($old in "$dmgFile", "$dmgFile.manifest.json", "$dmgFile.verify.txt") {
    $path = Join-Path $out $old
    if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Force }
}
Write-Host "Simple Git Desktop $version ($($commit.Substring(0, 10))): $archiveFile -> $dmgFile"

# ---------------------------------------------------------------- Docker image
$script:docker = (Get-Command docker -ErrorAction SilentlyContinue)?.Source
if (-not $script:docker) { throw 'Docker (Linux containers) is needed to build the macOS disk image.' }
& $script:docker image inspect $Image *> $null
if ($LASTEXITCODE -ne 0) {
    Write-Host "Building the $Image image"
    Invoke-Docker @('build', '-q', '-t', $Image, '-f', (Join-Path $packaging 'docker/dmg.Dockerfile'), (Join-Path $packaging 'docker'))
}
$mounts = @('-v', "${packaging}:/scripts:ro", '-v', "${archiveDir}:/in:ro", '-v', "${work}:/out")

# ---------------------------------------------------------------- build, then read back in a fresh container
Write-Host '[dmg] build'
Invoke-Docker (@('run', '--rm') + $mounts + @($Image, 'sh', '/scripts/macos/make-dmg.sh',
    "/in/$archiveFile", "/out/$dmgFile", "$epoch", $VolumeName, $volumeUuid, '/out/make.txt'))
Write-Host '[dmg] verify'
Invoke-Docker (@('run', '--rm') + $mounts + @($Image, 'sh', '/scripts/macos/verify-dmg.sh',
    "/out/$dmgFile", "/in/$archiveFile", "$epoch", $VolumeName, '/out/listing.json', '/out/verify.txt'))

# ---------------------------------------------------------------- manifest
$listing = Get-Content -LiteralPath (Join-Path $work 'listing.json') -Raw | ConvertFrom-Json
if (@($listing.problems).Count) { throw "read-dmg reported problems: $($listing.problems -join '; ')" }
$entries = @($listing.entries | Where-Object { $_.kind -in 'file', 'symlink' } | ForEach-Object {
    if ($_.kind -eq 'symlink') {
        $bytes = [Text.Encoding]::UTF8.GetBytes($_.target)
        $hash = [Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
        [ordered]@{ path = $_.path; size = $bytes.Length; sha256 = $hash; mode = $_.mode; kind = 'symlink' }
    } else {
        [ordered]@{ path = $_.path; size = [long]$_.size; sha256 = $_.sha256; mode = $_.mode }
    }
})
[string[]] $keys = @($entries | ForEach-Object { $_.path })
[object[]] $sorted = $entries
[Array]::Sort($keys, $sorted, [StringComparer]::Ordinal)

$makeReport = Get-Content -LiteralPath (Join-Path $work 'make.txt')
$dmgPath = Join-Path $work $dmgFile
$header = [ordered]@{
    schema = 'simplegit-package-manifest/1'
    product = 'Simple Git Desktop'
    version = $version
    runtime = 'osx-arm64'
    commit = $commit
    commitDirty = $source.commitDirty
    commitTimeUtc = $commitTime.UtcDateTime.ToString('yyyy-MM-ddTHH:mm:ssZ')
    buildTimeUtc = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    buildHost = [System.Runtime.InteropServices.RuntimeInformation]::OSDescription
    format = 'UDIF read-only, zlib-compressed (UDZO); one HFS+ volume (case-insensitive, not journaled)'
    volumeName = $VolumeName
    volumeUuid = $listing.hfs.volumeUuid
    dmgTools = (($makeReport | Where-Object { $_ -like 'tools: *' } | Select-Object -First 1) -replace '^tools: ', '')
    sourcePackage = [ordered]@{ file = $archiveFile; size = $archiveSize; sha256 = $archiveSha }
    executable = 'Simple Git Desktop.app/Contents/MacOS/SimpleGitDesktop'
    bundleIdentifier = $source.bundleIdentifier
    signature = $source.signature
    staticVerification = "$dmgFile.verify.txt"
    package = [ordered]@{ file = $dmgFile; size = (Get-Item -LiteralPath $dmgPath).Length; sha256 = (Get-Sha256 $dmgPath) }
    fileCount = $sorted.Count
    unpackedSize = [long](($sorted | ForEach-Object { $_.size } | Measure-Object -Sum).Sum)
    files = '__FILES__'
}
$lines = foreach ($entry in $sorted) { '    ' + ($entry | ConvertTo-Json -Compress) }
$json = ($header | ConvertTo-Json -Depth 6).Replace('"__FILES__"', "[`n" + ($lines -join ",`n") + "`n  ]")

# ---------------------------------------------------------------- outputs (only after verification)
$report = @($makeReport) + @('') + @(Get-Content -LiteralPath (Join-Path $work 'verify.txt'))
[System.IO.File]::WriteAllText((Join-Path $out "$dmgFile.verify.txt"), (($report -join "`n") + "`n"), [System.Text.UTF8Encoding]::new($false))
[System.IO.File]::WriteAllText((Join-Path $out "$dmgFile.manifest.json"), $json.Replace("`r`n", "`n") + "`n", [System.Text.UTF8Encoding]::new($false))
Move-Item -LiteralPath $dmgPath -Destination (Join-Path $out $dmgFile)
Remove-Item -LiteralPath $work -Recurse -Force
Write-Host ("[dmg] {0}  {1:N1} MB (zip {2:N1} MB)  {3} entries  sha256 {4}" -f $dmgFile, ($header.package.size / 1MB),
    ($archiveSize / 1MB), $sorted.Count, $header.package.sha256)
