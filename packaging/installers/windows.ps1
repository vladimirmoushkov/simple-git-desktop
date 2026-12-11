#requires -Version 7.4
<#
.SYNOPSIS
  Builds the per-user Windows installer (MSI) of Simple Git Desktop from the portable win-x64 zip.

.DESCRIPTION
  Input: SimpleGitDesktop-<version>-win-x64.zip and its .manifest.json beside it (written by packaging/build.ps1).
  Output in -OutputDirectory:
    SimpleGitDesktop-<version>-win-x64.msi
    SimpleGitDesktop-<version>-win-x64.msi.manifest.json   size, SHA-256, product code, source zip, checks

  Steps: check the zip against its manifest; unpack it and check every file; list the files for WiX (one component
  per folder, key paths in HKCU); build with WiX Toolset 5.0.2 (repo-local .NET tool, .config/dotnet-tools.json) and
  the UI and Util extensions (pinned SHA-256); run the ICE validation; unpack the MSI with an administrative install
  (msiexec /a, quiet, into the work folder only: nothing is installed or registered) and check that it holds exactly
  the zip's files, byte for byte. Any failure stops the script with a non-zero exit code.

  The installer sources are in packaging/windows/installer/ (Package.wxs, Banner.bmp, Dialog.bmp and the script that
  draws them). A licence page appears when packaging/windows/installer/License.rtf exists.

  The product code and the package code are derived from the version, the zip's SHA-256 and the installer sources,
  and the MSI's timestamps are the commit time, so the same inputs give the same MSI, byte for byte. Installing that
  MSI again finds the product installed (repair or removal); any other build of the same version replaces it.

  -TestVersion builds a test package with another version number and the same payload, named
  SimpleGitDesktop-<version>-win-x64-test.msi, with a product code of its own: for upgrade, same-version and
  downgrade tests only (packaging/windows/INSTALLER.md). Never publish one.

  Needs Windows (msi.dll), PowerShell 7.4+, the .NET SDK, and nuget.org on first use (WiX and its extensions).

.EXAMPLE
  pwsh packaging/installers/windows.ps1 -Archive artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-win-x64.zip -OutputDirectory artifacts/packages/0.33.0
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Archive,
    [Parameter(Mandatory)] [string] $OutputDirectory,
    [string] $Manifest,            # default: <archive without .zip>.manifest.json
    [string] $WorkDirectory,       # default: <OutputDirectory>/.stage/msi-win-x64, removed afterwards
    [string] $TestVersion,         # test packages only, see above
    [switch] $KeepWork
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot '../lib/Packaging.psm1') -Force

# ---------------------------------------------------------------- pinned toolset
$WixVersion = '5.0.2'
$Extensions = [ordered]@{
    'WixToolset.UI.wixext'   = '5ce7f958b6a2b57bcb98c19615c5a3da46976a6e78a6af055fdef99e9e9e8f06'
    'WixToolset.Util.wixext' = 'c76cd00e8800cf785ff3cffd2ed3475915b487c7a3d441a266175cdc326912eb'
}
# ICE validation: every other error or warning fails the build.
$SuppressedIces = [ordered]@{
    ICE91 = 'per-user package: it warns that files in the profile would not reach other users in a per-machine install, which Package.wxs refuses (ALLUSERS launch condition); one warning per file'
}
$AcceptedIceWarnings = [ordered]@{
    ICE61 = 'the upgrade range includes this version on purpose (MajorUpgrade AllowSameVersionUpgrades), so a rebuild of the same version replaces the installed one instead of adding a second entry'
}
$UpgradeCode = '{581FE9CD-B57B-46A2-9B2E-85FF2C05DDF8}'   # also in Package.wxs; never changes
$RegistryKey = 'Software\SimpleGitDesktop'                 # HKCU; the components' key paths (Package.wxs too)
$ExeName = 'SimpleGitDesktop.exe'

$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$sources = Join-Path $root 'packaging/windows/installer'
$iconPath = Join-Path $root 'packaging/windows/SimpleGitDesktop.ico'   # the app icon (the C# project's copy has the same bytes)
$licensePath = Join-Path $sources 'License.rtf'

function Invoke-Tool([string] $File, [string[]] $Arguments, [string] $Log, [string] $WorkingDirectory) {
    Push-Location $(if ($WorkingDirectory) { $WorkingDirectory } else { $root })
    try {
        $output = & $File @Arguments 2>&1 | ForEach-Object { "$_" }
        $code = $LASTEXITCODE
    } finally { Pop-Location }
    if ($Log) { Add-Content -LiteralPath $Log -Value (@("> $File $($Arguments -join ' ')") + $output) }
    if ($code -ne 0) {
        $output | Select-Object -Last 40 | ForEach-Object { Write-Host "  | $_" }
        throw "$File $($Arguments -join ' ') failed with exit code $code$(if ($Log) { " (see $Log)" })"
    }
    return $output
}

<# A name-based GUID (RFC 4122 version 5 layout over SHA-256) from text: same text, same GUID. #>
function New-DerivedGuid([string] $Text) {
    $hash = [System.Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Text))
    $bytes = $hash[0..15]
    $bytes[6] = ($bytes[6] -band 0x0F) -bor 0x50
    $bytes[8] = ($bytes[8] -band 0x3F) -bor 0x80
    $hex = [Convert]::ToHexString([byte[]]$bytes)
    return '{' + "$($hex.Substring(0, 8))-$($hex.Substring(8, 4))-$($hex.Substring(12, 4))-$($hex.Substring(16, 4))-$($hex.Substring(20, 12))" + '}'
}

<# A WiX identifier from a path: letters, digits, '_' and '.', at most 72 characters, unique. #>
function Get-WixId([string] $Prefix, [string] $Path, [System.Collections.Generic.HashSet[string]] $Used) {
    $id = $Prefix + ($Path -replace '[^A-Za-z0-9_.]', '_')
    if ($id.Length -gt 72 -or -not $Used.Add($id)) {
        $id = $Prefix + [Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Path))).Substring(0, 24)
        if (-not $Used.Add($id)) { throw "duplicate WiX identifier $id for $Path" }
    }
    return $id
}

function ConvertTo-XmlText([string] $Text) { [System.Security.SecurityElement]::Escape($Text) }

<#
WiX 5 fills three summary-information fields with a random package code and the build time; everything else in its
output is the same for the same inputs. This sets them from the inputs (package code) and the commit time (created,
last saved), through msi.dll, so the same inputs give the same MSI bytes.
#>
function Set-MsiSummaryStamp([string] $Path, [string] $PackageCode, [DateTime] $TimeUtc) {
    if (-not ('SgMsiSummary' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class SgMsiSummary {
    [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiOpenDatabaseW(string path, IntPtr persist, out IntPtr db);
    [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiGetSummaryInformationW(IntPtr db, string path, uint updates, out IntPtr summary);
    [DllImport("msi.dll", CharSet = CharSet.Unicode)] static extern uint MsiSummaryInfoSetPropertyW(IntPtr summary, uint property, uint type, int value, ref long fileTime, string text);
    [DllImport("msi.dll")] static extern uint MsiSummaryInfoPersist(IntPtr summary);
    [DllImport("msi.dll")] static extern uint MsiDatabaseCommit(IntPtr db);
    [DllImport("msi.dll")] static extern uint MsiCloseHandle(IntPtr handle);
    const uint VT_LPSTR = 30, VT_FILETIME = 64, PID_REVNUMBER = 9, PID_CREATE_DTM = 12, PID_LASTSAVE_DTM = 13;
    static void Check(uint code, string what) { if (code != 0) throw new InvalidOperationException(what + " failed with " + code); }
    public static void Stamp(string path, string packageCode, long fileTimeUtc) {
        IntPtr db, summary;
        Check(MsiOpenDatabaseW(path, (IntPtr)1 /* MSIDBOPEN_TRANSACT */, out db), "MsiOpenDatabase");
        try {
            Check(MsiGetSummaryInformationW(db, null, 3, out summary), "MsiGetSummaryInformation");
            try {
                long none = 0, time = fileTimeUtc;
                Check(MsiSummaryInfoSetPropertyW(summary, PID_REVNUMBER, VT_LPSTR, 0, ref none, packageCode), "package code");
                Check(MsiSummaryInfoSetPropertyW(summary, PID_CREATE_DTM, VT_FILETIME, 0, ref time, null), "created");
                Check(MsiSummaryInfoSetPropertyW(summary, PID_LASTSAVE_DTM, VT_FILETIME, 0, ref time, null), "last saved");
                Check(MsiSummaryInfoPersist(summary), "MsiSummaryInfoPersist");
            } finally { MsiCloseHandle(summary); }
            Check(MsiDatabaseCommit(db), "MsiDatabaseCommit");
        } finally { MsiCloseHandle(db); }
    }
}
'@
    }
    [SgMsiSummary]::Stamp($Path, $PackageCode, $TimeUtc.ToFileTimeUtc())

    # msi.dll also writes the commit time of the database into the root entry of the compound file (structured
    # storage header -> first directory sector -> entry 0, "Root Entry", modified time at offset 0x6C).
    $stream = [System.IO.File]::Open($Path, 'Open', 'ReadWrite')
    try {
        $reader = [System.IO.BinaryReader]::new($stream, [Text.Encoding]::Unicode, $true)
        $stream.Position = 0
        if ([Convert]::ToHexString($reader.ReadBytes(8)) -ne 'D0CF11E0A1B11AE1') { throw "$Path is not a compound file" }
        $stream.Position = 0x1E; $sectorSize = 1 -shl $reader.ReadUInt16()
        $stream.Position = 0x30; $directory = $reader.ReadUInt32()
        $entry = ([long]$directory + 1) * $sectorSize
        $stream.Position = $entry; $name = [Text.Encoding]::Unicode.GetString($reader.ReadBytes(20))
        $stream.Position = $entry + 0x42; $type = $reader.ReadByte()
        if ($name -ne 'Root Entry' -or $type -ne 5) { throw "Unexpected root entry in $Path ('$name', type $type)" }
        $stream.Position = $entry + 0x6C
        $stream.Write([BitConverter]::GetBytes($TimeUtc.ToFileTimeUtc()), 0, 8)
    } finally { $stream.Dispose() }
}

if (-not $IsWindows) { throw 'Build the MSI on Windows: WiX validation and the administrative install use msi.dll.' }

# ---------------------------------------------------------------- input
$Archive = (Resolve-Path -LiteralPath $Archive).Path
if (-not $Manifest) { $Manifest = $Archive -replace '\.zip$', '.manifest.json' }
if (-not (Test-Path -LiteralPath $Manifest)) { throw "Manifest not found: $Manifest" }
$Manifest = (Resolve-Path -LiteralPath $Manifest).Path
$facts = Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json
if ($facts.runtime -ne 'win-x64') { throw "$Archive is a $($facts.runtime) package, not win-x64" }
$version = if ($TestVersion) { $TestVersion } else { [string]$facts.version }
if ($version -notmatch '^(\d+)\.(\d+)\.(\d+)(-[0-9A-Za-z.-]+)?$') { throw "Version '$version' is not major.minor.patch[-suffix]" }
if ([int]$Matches[1] -gt 255 -or [int]$Matches[2] -gt 255 -or [int]$Matches[3] -gt 65535) { throw "Version $version does not fit an MSI ProductVersion (255.255.65535)" }
$msiVersion = "$($Matches[1]).$($Matches[2]).$($Matches[3])"   # a -suffix is kept in the file name only
$packageName = "SimpleGitDesktop-$version-win-x64"
$rootName = ($facts.executable -split '/')[0]
if ($facts.executable -ne "$rootName/$ExeName") { throw "Unexpected executable path in the manifest: $($facts.executable)" }
$msiName = if ($TestVersion) { "$packageName-test.msi" } else { "$packageName.msi" }

New-Item -ItemType Directory -Force $OutputDirectory | Out-Null
$OutputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path
if (-not $WorkDirectory) { $WorkDirectory = Join-Path $OutputDirectory '.stage/msi-win-x64' }
if (Test-Path -LiteralPath $WorkDirectory) { Remove-Item -Recurse -Force -LiteralPath $WorkDirectory }
New-Item -ItemType Directory -Force $WorkDirectory | Out-Null
$work = (Resolve-Path -LiteralPath $WorkDirectory).Path
$log = Join-Path $work 'build.log'
$msiPath = Join-Path $OutputDirectory $msiName
$sidecarPath = "$msiPath.manifest.json"
foreach ($old in $msiPath, $sidecarPath) { Remove-Item -LiteralPath $old -ErrorAction SilentlyContinue }
Write-Host "Simple Git Desktop $version MSI from $(Split-Path $Archive -Leaf) -> $OutputDirectory"

$problems = Test-PackageAgainstManifest -Package $Archive -ManifestPath $Manifest
if ($problems.Count) { throw "The archive does not match its manifest: $($problems -join '; ')" }

# ---------------------------------------------------------------- payload
Write-Host '[msi] unpack and check the payload'
$unpacked = Join-Path $work 'zip'
[System.IO.Compression.ZipFile]::ExtractToDirectory($Archive, $unpacked)
$problems = Test-PackageAgainstManifest -Package $Archive -ManifestPath $Manifest -ExtractedRoot $unpacked
if ($problems.Count) { throw "$($problems.Count) payload problem(s): $(($problems | Select-Object -First 10) -join '; ')" }
$payload = Join-Path $unpacked $rootName
$files = @($facts.files | ForEach-Object {
    if (-not $_.path.StartsWith("$rootName/", [StringComparison]::Ordinal)) { throw "$($_.path) is outside $rootName/" }
    [pscustomobject]@{ Path = $_.path.Substring($rootName.Length + 1); Size = [long]$_.size; Sha256 = $_.sha256 }
})
# The cabinet stores each file's time: use the commit time, not the unpack time.
$commitTime = [DateTimeOffset]::Parse($facts.commitTimeUtc, [Globalization.CultureInfo]::InvariantCulture).UtcDateTime
foreach ($file in $files) { [System.IO.File]::SetLastWriteTimeUtc((Join-Path $payload $file.Path), $commitTime) }

# ---------------------------------------------------------------- Files.wxs (one component per folder)
$usedIds = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($reserved in 'INSTALLFOLDER', 'UserProgramsFolder', 'AppExe') { [void]$usedIds.Add($reserved) }
$folders = [ordered]@{ '' = 'INSTALLFOLDER' }
$byFolder = [ordered]@{ '' = [System.Collections.Generic.List[object]]::new() }
[string[]] $paths = @($files.Path)
[Array]::Sort($paths, [StringComparer]::Ordinal)
foreach ($path in $paths) {
    $folder = if ($path.Contains('/')) { $path.Substring(0, $path.LastIndexOf('/')) } else { '' }
    $parts = @(if ($folder) { $folder.Split('/') })
    for ($depth = 1; $depth -le $parts.Count; $depth++) {
        $partial = $parts[0..($depth - 1)] -join '/'
        if (-not $folders.Contains($partial)) {
            $folders[$partial] = Get-WixId 'd_' $partial $usedIds
            $byFolder[$partial] = [System.Collections.Generic.List[object]]::new()
        }
    }
    $byFolder[$folder].Add($path)
}
function Write-DirectoryTree([System.Text.StringBuilder] $Out, [string] $Parent, [string] $Indent) {
    foreach ($folder in $folders.Keys) {
        if (-not $folder) { continue }
        $parentOf = if ($folder.Contains('/')) { $folder.Substring(0, $folder.LastIndexOf('/')) } else { '' }
        if ($parentOf -ne $Parent) { continue }
        $leaf = $folder.Split('/')[-1]
        [void]$Out.AppendLine("$Indent<Directory Id=`"$($folders[$folder])`" Name=`"$(ConvertTo-XmlText $leaf)`">")
        Write-DirectoryTree $Out $folder "$Indent  "
        [void]$Out.AppendLine("$Indent</Directory>")
    }
}
$xml = [System.Text.StringBuilder]::new()
[void]$xml.AppendLine('<?xml version="1.0" encoding="utf-8"?>')
[void]$xml.AppendLine("<!-- Generated by packaging/installers/windows.ps1 from $(Split-Path $Manifest -Leaf); do not edit. -->")
[void]$xml.AppendLine('<Wix xmlns="http://wixtoolset.org/schemas/v4/wxs">')
[void]$xml.AppendLine('  <Fragment>')
[void]$xml.AppendLine('    <DirectoryRef Id="INSTALLFOLDER">')
Write-DirectoryTree $xml '' '      '
[void]$xml.AppendLine('    </DirectoryRef>')
[void]$xml.AppendLine('    <ComponentGroup Id="Payload">')
foreach ($folder in $folders.Keys) {
    $label = if ($folder) { $folder } else { '.' }
    $componentId = Get-WixId 'c_' "files:$label" $usedIds
    $guid = New-DerivedGuid "$UpgradeCode|component|$label"
    [void]$xml.AppendLine("      <Component Id=`"$componentId`" Directory=`"$($folders[$folder])`" Guid=`"$guid`">")
    [void]$xml.AppendLine("        <RegistryValue Root=`"HKCU`" Key=`"$RegistryKey`" Name=`"Files:$(ConvertTo-XmlText $label)`" Type=`"integer`" Value=`"1`" KeyPath=`"yes`" />")
    if ($folder) { [void]$xml.AppendLine("        <RemoveFolder Id=`"$(Get-WixId 'rf_' $folder $usedIds)`" Directory=`"$($folders[$folder])`" On=`"uninstall`" />") }
    foreach ($path in $byFolder[$folder]) {
        $id = if ($path -eq $ExeName) { 'AppExe' } else { Get-WixId 'f_' $path $usedIds }
        $source = '!(bindpath.Payload)\' + $path.Replace('/', '\')
        [void]$xml.AppendLine("        <File Id=`"$id`" Source=`"$(ConvertTo-XmlText $source)`" />")
    }
    [void]$xml.AppendLine('      </Component>')
}
[void]$xml.AppendLine('    </ComponentGroup>')
[void]$xml.AppendLine('  </Fragment>')
[void]$xml.AppendLine('</Wix>')
$filesWxs = Join-Path $work 'Files.wxs'
[System.IO.File]::WriteAllText($filesWxs, $xml.ToString().Replace("`r`n", "`n"), [System.Text.UTF8Encoding]::new($false))
if (-not $byFolder[''].Contains($ExeName)) { throw "$ExeName is not at the top of the package" }
Write-Host ("[msi] {0} files in {1} folder(s)" -f $files.Count, $folders.Count)

# ---------------------------------------------------------------- toolset
Write-Host "[msi] WiX $WixVersion"
Invoke-Tool 'dotnet' @('tool', 'restore') $log | Out-Null
$reported = (Invoke-Tool 'dotnet' @('tool', 'run', 'wix', '--', '--version') $log | Select-Object -Last 1).Trim()
if (-not $reported.StartsWith("$WixVersion+")) { throw "wix reports version '$reported', expected $WixVersion (.config/dotnet-tools.json)" }
$extensionCache = Join-Path $root 'artifacts/tools/wix'
New-Item -ItemType Directory -Force $extensionCache | Out-Null
$extensionArguments = @()
$extensionFacts = [ordered]@{}
foreach ($extension in $Extensions.Keys) {
    $dll = Join-Path $extensionCache ".wix/extensions/$extension/$WixVersion/wixext5/$extension.dll"
    if (-not (Test-Path -LiteralPath $dll)) {
        Invoke-Tool 'dotnet' @('tool', 'run', 'wix', '--', 'extension', 'add', "$extension/$WixVersion") $log $extensionCache | Out-Null
    }
    $hash = Get-Sha256 $dll
    if ($hash -ne $Extensions[$extension]) { throw "$dll has SHA-256 $hash, expected $($Extensions[$extension])" }
    $extensionArguments += @('-ext', $dll)
    $extensionFacts[$extension] = $WixVersion
}

# ---------------------------------------------------------------- build
$inputs = [System.Collections.Generic.List[string]]::new()
$inputs.Add("wix $WixVersion"); $inputs.Add("msi version $msiVersion"); $inputs.Add("archive $($facts.package.sha256)")
if ($TestVersion) { $inputs.Add("test package $TestVersion") }
$sourceFiles = @((Join-Path $sources 'Package.wxs'), (Join-Path $sources 'Banner.bmp'), (Join-Path $sources 'Dialog.bmp'), $iconPath, $PSCommandPath)
$license = Test-Path -LiteralPath $licensePath
if ($license) { $sourceFiles += $licensePath }
foreach ($file in $sourceFiles) {
    # Text sources with LF line endings, so a CRLF checkout (core.autocrlf) gives the same codes.
    $hash = if ($file -match '\.(wxs|ps1)$') {
        $text = [Text.Encoding]::UTF8.GetBytes([System.IO.File]::ReadAllText($file).Replace("`r`n", "`n"))
        [Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($text)).ToLowerInvariant()
    } else { Get-Sha256 $file }
    $inputs.Add("$(Split-Path $file -Leaf) $hash")
}
$productCode = New-DerivedGuid "$UpgradeCode|product|$($inputs -join '|')"
$sourceCommit = (& git -C $root rev-parse HEAD 2>$null) ?? 'unknown'
$sourceDirty = [bool](& git -C $root status --porcelain --untracked-files=no -- packaging .config 2>$null)

$built = Join-Path $work "out/$msiName"
$pdb = Join-Path $work "out/$packageName.wixpdb"
$arguments = @('tool', 'run', 'wix', '--', 'build', '-nologo', '-arch', 'x64') + $extensionArguments + @(
    '-d', "Version=$msiVersion", '-d', "ProductCode=$productCode", '-d', "AppIcon=$iconPath",
    '-bindpath', "Payload=$payload", '-intermediatefolder', (Join-Path $work 'obj'), '-pdb', $pdb, '-o', $built)
if ($license) { $arguments += @('-d', "LicenseRtf=$licensePath") }
$arguments += @((Join-Path $sources 'Package.wxs'), $filesWxs)
Write-Host "[msi] build (product code $productCode$(if ($license) { ', licence page' }))"
$buildOutput = Invoke-Tool 'dotnet' $arguments $log
$warnings = @($buildOutput | Where-Object { $_ -match 'warning' })
if ($warnings) { throw "WiX build warnings (fix them or document why they are acceptable):`n$($warnings -join "`n")" }
$packageCode = New-DerivedGuid "$UpgradeCode|package|$($inputs -join '|')"
Set-MsiSummaryStamp $built $packageCode $commitTime

# ---------------------------------------------------------------- ICE validation
Write-Host '[msi] ICE validation'
$arguments = @('tool', 'run', 'wix', '--', 'msi', 'validate', '-nologo', '-pdb', $pdb, '-intermediateFolder', (Join-Path $work 'validate'))
foreach ($ice in $SuppressedIces.Keys) { $arguments += @('-sice', $ice) }
$validation = Invoke-Tool 'dotnet' ($arguments + $built) $log
$iceWarnings = [ordered]@{}
foreach ($line in $validation | Where-Object { $_ -match 'warning' }) {
    $ice = if ($line -match '\b(ICE\d+):') { $Matches[1] } else { $line }
    if (-not $AcceptedIceWarnings.Contains($ice)) { throw "Unexpected validation warning (fix it, or accept it in windows.ps1 with a reason):`n$line" }
    $iceWarnings[$ice] = $AcceptedIceWarnings[$ice]
}
foreach ($ice in $iceWarnings.Keys) { Write-Host "  $ice warning (accepted: $($iceWarnings[$ice]))" }
foreach ($ice in $SuppressedIces.Keys) { Write-Host "  $ice not run ($($SuppressedIces[$ice]))" }

# ---------------------------------------------------------------- administrative install and comparison
# msiexec /a only unpacks the package into TARGETDIR (an administrative image): no registration, no shortcuts,
# nothing outside TARGETDIR. Quiet (/qn), so no window either.
Write-Host '[msi] administrative install into the work folder and comparison with the zip'
$image = Join-Path $work 'admin'
$adminLog = Join-Path $work 'admin-install.log'
$start = [System.Diagnostics.ProcessStartInfo]::new((Join-Path $env:SystemRoot 'System32\msiexec.exe'))
$start.Arguments = "/a `"$built`" /qn TARGETDIR=`"$image`" /l*v `"$adminLog`""
$start.UseShellExecute = $false
$process = [System.Diagnostics.Process]::Start($start)
if (-not $process.WaitForExit([TimeSpan]::FromMinutes(20))) { $process.Kill(); throw "msiexec /a did not finish in 20 minutes (see $adminLog)" }
if ($process.ExitCode -ne 0) { throw "msiexec /a failed with exit code $($process.ExitCode) (see $adminLog)" }
$exe = @(Get-ChildItem -LiteralPath $image -Recurse -File -Filter $ExeName)
if ($exe.Count -ne 1) { throw "The administrative image has $($exe.Count) copies of $ExeName" }
$installed = $exe[0].DirectoryName
$mismatch = [System.Collections.Generic.List[string]]::new()
foreach ($file in $files) {
    $path = Join-Path $installed $file.Path
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { $mismatch.Add("missing: $($file.Path)"); continue }
    if ((Get-Item -LiteralPath $path).Length -ne $file.Size) { $mismatch.Add("size differs: $($file.Path)"); continue }
    if ((Get-Sha256 $path) -ne $file.Sha256) { $mismatch.Add("SHA-256 differs: $($file.Path)") }
}
$expected = [System.Collections.Generic.HashSet[string]]::new([string[]]$files.Path, [StringComparer]::Ordinal)
foreach ($relative in Get-RelativeFiles $installed) { if (-not $expected.Contains($relative)) { $mismatch.Add("extra: $relative") } }
$layout = [System.IO.Path]::GetRelativePath($image, $installed).Replace('\', '/')
$outside = @(Get-RelativeFiles $image | Where-Object { -not $_.StartsWith("$layout/", [StringComparison]::Ordinal) -and $_ -ne $msiName })
foreach ($relative in $outside) { $mismatch.Add("outside the install folder: $relative") }
if ($mismatch.Count) { throw "The MSI does not hold exactly the zip's files ($($mismatch.Count)): $(($mismatch | Select-Object -First 10) -join '; ')" }
Write-Host ("[msi] {0} files identical to the zip (path, size, SHA-256), none extra; image folder {1}" -f $files.Count, $layout)

# ---------------------------------------------------------------- output
Copy-Item -LiteralPath $built -Destination $msiPath
$sidecar = [ordered]@{
    schema = 'simplegit-installer-manifest/1'
    product = 'Simple Git Desktop'
    version = $version
    runtime = 'win-x64'
    kind = if ($TestVersion) { 'msi (test package: version changed, payload from the source zip)' } else { 'msi' }
    commit = $facts.commit
    commitDirty = $facts.commitDirty
    commitTimeUtc = $facts.commitTimeUtc
    buildTimeUtc = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    buildHost = [System.Runtime.InteropServices.RuntimeInformation]::OSDescription
    installerSources = [ordered]@{ commit = $sourceCommit; uncommittedChanges = $sourceDirty }
    toolset = [ordered]@{ wix = $WixVersion; extensions = $extensionFacts }
    msi = [ordered]@{
        productName = 'Simple Git Desktop'
        manufacturer = 'Vladimir Moushkov'
        productVersion = $msiVersion
        productCode = $productCode
        packageCode = $packageCode
        upgradeCode = $UpgradeCode
        scope = 'perUser'
        defaultInstallFolder = '%LOCALAPPDATA%\Programs\Simple Git Desktop'
        licensePage = $license
    }
    source = [ordered]@{ file = $facts.package.file; size = $facts.package.size; sha256 = $facts.package.sha256 }
    payload = [ordered]@{ fileCount = $files.Count; unpackedSize = [long](($files | Measure-Object Size -Sum).Sum); adminImageMatchesSource = $true }
    validation = [ordered]@{ ice = 'passed'; acceptedWarnings = $iceWarnings; suppressed = $SuppressedIces }
    package = [ordered]@{ file = $msiName; size = (Get-Item -LiteralPath $msiPath).Length; sha256 = Get-Sha256 $msiPath }
}
$json = $sidecar | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($sidecarPath, $json.Replace("`r`n", "`n") + "`n", [System.Text.UTF8Encoding]::new($false))
if (-not $KeepWork) { Remove-Item -Recurse -Force -LiteralPath $work }
else { Write-Host "[msi] work folder kept: $work" }
$stageRoot = Join-Path $OutputDirectory '.stage'
if (-not $KeepWork -and (Test-Path $stageRoot) -and -not (Get-ChildItem -Force $stageRoot | Select-Object -First 1)) { Remove-Item -LiteralPath $stageRoot }
Write-Host ("[msi] {0}  {1:N1} MB  sha256 {2}" -f $msiName, ($sidecar.package.size / 1MB), $sidecar.package.sha256)
