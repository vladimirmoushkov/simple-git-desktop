#requires -Version 7.4
<#
.SYNOPSIS
  Builds the Microsoft Store package (MSIX) of Simple Git Desktop from the portable win-x64 zip.

.DESCRIPTION
  Input: SimpleGitDesktop-<version>-win-x64.zip and its .manifest.json beside it (written by packaging/build.ps1).
  Output in -OutputDirectory:
    SimpleGitDesktop-<version>-win-x64.msix                 unsigned; the Store signs it after certification
    SimpleGitDesktop-<version>-win-x64.msix.manifest.json   size, SHA-256, identity, source zip, added files, checks

  Steps: check the zip against its manifest; unpack it and check every file; add AppxManifest.xml (from
  packaging/windows/msix/AppxManifest.xml, version <major>.<minor>.<patch>.0) and the Assets/ images (each PNG's
  pixel size checked against its name); index the images into resources.pri (makepri); pack with makeappx, which
  validates the manifest against its schemas; unpack the package again and check that it holds exactly the staged
  files, byte for byte, plus makeappx's own AppxBlockMap.xml and [Content_Types].xml; read the identity back from the
  packed manifest. Any failure stops the script with a non-zero exit code.

  The tools come from the Microsoft.Windows.SDK.BuildTools NuGet package (MsixTools.psm1: pinned version, SHA-512 and
  tool hashes), which `dotnet restore` puts in the NuGet global packages folder on first use. Nothing is installed.

  The Store needs no .msixupload for this app: Partner Center takes the .msix as it is; an .msixupload only adds
  symbol files (.appxsym), and the packages ship without symbols.

.EXAMPLE
  pwsh packaging/windows/msix/build-msix.ps1 -Archive artifacts/packages/0.34.0/SimpleGitDesktop-0.34.0-win-x64.zip -OutputDirectory artifacts/packages/0.34.0
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Archive,
    [Parameter(Mandatory)] [string] $OutputDirectory,
    [string] $Manifest,            # default: <archive without .zip>.manifest.json
    [string] $WorkDirectory,       # default: <OutputDirectory>/.stage/msix-win-x64, removed afterwards
    [switch] $KeepWork
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot '../../lib/Packaging.psm1') -Force
Import-Module (Join-Path $PSScriptRoot 'MsixTools.psm1') -Force

# ---------------------------------------------------------------- product identity (Partner Center)
$Identity = [ordered]@{
    Name = 'VladimirMoushkov.SimpleGitDesktop'
    Publisher = 'CN=BFF2600A-C6FB-4F41-AD04-E5641B8CC5D9'
    PublisherDisplayName = 'Vladimir Moushkov'
    PackageFamilyName = 'VladimirMoushkov.SimpleGitDesktop_07c5drsawp5ha'
    StoreId = '9P031ZHR6D4R'
}
$ExeName = 'SimpleGitDesktop.exe'
$Language = 'en-US'
# Files makeappx adds to every package; everything else in the package is one of the staged files.
$PackageFiles = @('AppxBlockMap.xml', '[Content_Types].xml')

$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$template = Join-Path $PSScriptRoot 'AppxManifest.xml'
$assets = Join-Path $PSScriptRoot 'Assets'

function Invoke-Tool([string] $File, [string[]] $Arguments, [string] $Log) {
    # makepri writes UTF-16: drop the NUL bytes PowerShell reads between the characters.
    $output = & $File @Arguments 2>&1 | ForEach-Object { "$_".Replace("`0", '') }
    $code = $LASTEXITCODE
    Add-Content -LiteralPath $Log -Value (@("> $(Split-Path $File -Leaf) $($Arguments -join ' ')") + $output)
    if ($code -ne 0) {
        $output | Select-Object -Last 40 | ForEach-Object { Write-Host "  | $_" }
        throw "$(Split-Path $File -Leaf) failed with exit code $code (see $Log)"
    }
    return $output
}

if (-not $IsWindows) { throw 'Build the MSIX on Windows: makeappx and makepri are Windows programs.' }

# ---------------------------------------------------------------- input
$Archive = (Resolve-Path -LiteralPath $Archive).Path
if (-not $Manifest) { $Manifest = $Archive -replace '\.zip$', '.manifest.json' }
if (-not (Test-Path -LiteralPath $Manifest)) { throw "Manifest not found: $Manifest" }
$Manifest = (Resolve-Path -LiteralPath $Manifest).Path
$facts = Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json
if ($facts.runtime -ne 'win-x64') { throw "$Archive is a $($facts.runtime) package, not win-x64" }
$version = [string]$facts.version
if ($version -notmatch '^(\d+)\.(\d+)\.(\d+)(-[0-9A-Za-z.-]+)?$') { throw "Version '$version' is not major.minor.patch[-suffix]" }
if ([int]$Matches[1] -gt 65535 -or [int]$Matches[2] -gt 65535 -or [int]$Matches[3] -gt 65535) { throw "Version $version does not fit a package version (65535 per part)" }
# The Store reserves the fourth part and requires it to be 0. A -suffix is kept in the file name only.
$msixVersion = "$([int]$Matches[1]).$([int]$Matches[2]).$([int]$Matches[3]).0"
$packageName = "SimpleGitDesktop-$version-win-x64"
$rootName = ($facts.executable -split '/')[0]
if ($facts.executable -ne "$rootName/$ExeName") { throw "Unexpected executable path in the manifest: $($facts.executable)" }
$msixName = "$packageName.msix"

New-Item -ItemType Directory -Force $OutputDirectory | Out-Null
$OutputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path
if (-not $WorkDirectory) { $WorkDirectory = Join-Path $OutputDirectory '.stage/msix-win-x64' }
if (Test-Path -LiteralPath $WorkDirectory) { Remove-Item -Recurse -Force -LiteralPath $WorkDirectory }
New-Item -ItemType Directory -Force $WorkDirectory | Out-Null
$work = (Resolve-Path -LiteralPath $WorkDirectory).Path
$log = Join-Path $work 'build.log'
$msixPath = Join-Path $OutputDirectory $msixName
$sidecarPath = "$msixPath.manifest.json"
foreach ($old in $msixPath, $sidecarPath) { Remove-Item -LiteralPath $old -ErrorAction SilentlyContinue }
Write-Host "Simple Git Desktop $version MSIX ($msixVersion) from $(Split-Path $Archive -Leaf) -> $OutputDirectory"

$problems = Test-PackageAgainstManifest -Package $Archive -ManifestPath $Manifest
if ($problems.Count) { throw "The archive does not match its manifest: $($problems -join '; ')" }

# ---------------------------------------------------------------- payload
Write-Host '[msix] unpack and check the payload'
$unpacked = Join-Path $work 'zip'
[System.IO.Compression.ZipFile]::ExtractToDirectory($Archive, $unpacked)
$problems = Test-PackageAgainstManifest -Package $Archive -ManifestPath $Manifest -ExtractedRoot $unpacked
if ($problems.Count) { throw "$($problems.Count) payload problem(s): $(($problems | Select-Object -First 10) -join '; ')" }
$files = @($facts.files | ForEach-Object {
    if (-not $_.path.StartsWith("$rootName/", [StringComparison]::Ordinal)) { throw "$($_.path) is outside $rootName/" }
    [pscustomobject]@{ Path = $_.path.Substring($rootName.Length + 1); Size = [long]$_.size; Sha256 = $_.sha256 }
})
foreach ($file in $files) {
    if ($file.Path -notmatch '^[\x20-\x7E]+$') { throw "$($file.Path): the Store needs ASCII file names" }
    if ($file.Path -eq 'AppxManifest.xml' -or $file.Path -eq 'resources.pri' -or $file.Path.StartsWith('Assets/', [StringComparison]::OrdinalIgnoreCase)) {
        throw "$($file.Path) in the zip would collide with a file the MSIX adds"
    }
}
$content = Join-Path $work 'content'
Move-Item -LiteralPath (Join-Path $unpacked $rootName) -Destination $content

# ---------------------------------------------------------------- manifest and assets
$tokens = @{ VERSION = $msixVersion }
Copy-TextTemplate $template (Join-Path $content 'AppxManifest.xml') $tokens "`r`n"
$manifestXml = [xml](Get-Content -LiteralPath (Join-Path $content 'AppxManifest.xml') -Raw)
foreach ($key in 'Name', 'Publisher') {
    if ($manifestXml.Package.Identity.$key -cne $Identity[$key]) { throw "AppxManifest.xml: Identity $key is '$($manifestXml.Package.Identity.$key)', expected '$($Identity[$key])'" }
}
if ($manifestXml.Package.Properties.PublisherDisplayName -cne $Identity.PublisherDisplayName) { throw 'AppxManifest.xml: PublisherDisplayName differs from Partner Center' }

$assetFiles = @(Get-ChildItem -LiteralPath $assets -File | Sort-Object Name)
if ($assetFiles.Count -eq 0) { throw "No assets in $assets (run make-assets.cs)" }
New-Item -ItemType Directory -Force (Join-Path $content 'Assets') | Out-Null
$assetFacts = foreach ($asset in $assetFiles) {
    $size = Get-PngSize $asset.FullName
    $expected = Get-ExpectedAssetSize $asset.Name
    if ($size.Width -ne $expected.Width -or $size.Height -ne $expected.Height) {
        throw "$($asset.Name) is $($size.Width) x $($size.Height) px; its name asks for $($expected.Width) x $($expected.Height)"
    }
    Copy-Item -LiteralPath $asset.FullName -Destination (Join-Path $content "Assets/$($asset.Name)")
    [ordered]@{ path = "Assets/$($asset.Name)"; width = $size.Width; height = $size.Height }
}
# Every image the manifest names must have at least one variant.
$references = @($manifestXml.SelectNodes('//@*') | Where-Object { $_.Value -match '^Assets\\[^\\]+\.png$' } | ForEach-Object Value) +
              @($manifestXml.Package.Properties.Logo)
foreach ($reference in $references | Sort-Object -Unique) {
    $base = [System.IO.Path]::GetFileNameWithoutExtension(($reference -split '\\')[-1])
    if (-not ($assetFiles | Where-Object { $_.Name.StartsWith("$base.", [StringComparison]::Ordinal) })) { throw "No image for $reference" }
}
Write-Host ("[msix] {0} payload files, {1} assets, identity {2} {3}" -f $files.Count, $assetFiles.Count, $Identity.Name, $msixVersion)

# ---------------------------------------------------------------- tools
$tools = Get-MsixTools $work
Add-Content -LiteralPath $log -Value "Microsoft.Windows.SDK.BuildTools $($tools.Version): $($tools.Directory)"
Write-Host "[msix] Microsoft.Windows.SDK.BuildTools $($tools.Version)"

# ---------------------------------------------------------------- resources.pri
# Only the images are indexed (from a folder that holds just Assets/), so the payload's DLLs and folders are never
# read as resources. The index lets Windows pick the scale-, targetsize- and altform- variants of each image.
Write-Host '[msix] resources.pri'
$priRoot = Join-Path $work 'pri'
New-Item -ItemType Directory -Force (Join-Path $priRoot 'Assets') | Out-Null
foreach ($asset in $assetFiles) { Copy-Item -LiteralPath $asset.FullName -Destination (Join-Path $priRoot "Assets/$($asset.Name)") }
$priConfig = Join-Path $work 'priconfig.xml'
Invoke-Tool $tools.makepri @('createconfig', '/cf', $priConfig, '/dq', $Language, '/pv', '10.0.0', '/o') $log | Out-Null
# One resources.pri for one package: without this, makepri splits the scales into resources.scale-*.pri files, which
# only resource packages in a bundle use.
$config = [xml](Get-Content -LiteralPath $priConfig -Raw)
$packaging = $config.SelectSingleNode('/resources/packaging')
if ($packaging) { [void]$packaging.ParentNode.RemoveChild($packaging) }
$config.Save($priConfig)
Invoke-Tool $tools.makepri @('new', '/pr', $priRoot, '/cf', $priConfig, '/mn', (Join-Path $content 'AppxManifest.xml'),
    '/of', (Join-Path $content 'resources.pri'), '/o') $log | Out-Null
$dump = Join-Path $work 'resources.pri.xml'
Invoke-Tool $tools.makepri @('dump', '/if', (Join-Path $content 'resources.pri'), '/of', $dump, '/dt', 'detailed', '/o') $log | Out-Null
$indexed = @(([xml](Get-Content -LiteralPath $dump -Raw)).SelectNodes('//Candidate/Value') | ForEach-Object { $_.InnerText.Replace('\', '/') })
foreach ($asset in $assetFiles) {
    if ("Assets/$($asset.Name)" -notin $indexed) { throw "resources.pri does not index Assets/$($asset.Name)" }
}
if ($indexed.Count -ne $assetFiles.Count) { throw "resources.pri indexes $($indexed.Count) candidates, expected $($assetFiles.Count)" }

# ---------------------------------------------------------------- pack
# File times are the commit time, as in the zip.
$commitTime = [DateTimeOffset]::Parse($facts.commitTimeUtc, [Globalization.CultureInfo]::InvariantCulture).UtcDateTime
foreach ($relative in Get-RelativeFiles $content) { [System.IO.File]::SetLastWriteTimeUtc((Join-Path $content $relative), $commitTime) }
$staged = foreach ($relative in Get-RelativeFiles $content) {
    $path = Join-Path $content $relative
    [pscustomobject]@{ Path = $relative; Size = (Get-Item -LiteralPath $path).Length; Sha256 = Get-Sha256 $path }
}
Write-Host '[msix] makeappx pack (validates the manifest)'
$built = Join-Path $work "out/$msixName"
New-Item -ItemType Directory -Force (Split-Path $built) | Out-Null
Invoke-Tool $tools.makeappx @('pack', '/d', $content, '/p', $built, '/h', 'SHA256', '/o') $log | Out-Null

# ---------------------------------------------------------------- unpack and compare
Write-Host '[msix] makeappx unpack and comparison with the staged files'
$roundTrip = Join-Path $work 'unpacked'
Invoke-Tool $tools.makeappx @('unpack', '/p', $built, '/d', $roundTrip, '/o') $log | Out-Null
$mismatch = [System.Collections.Generic.List[string]]::new()
$expected = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
foreach ($file in $staged) {
    [void]$expected.Add($file.Path)
    $path = Join-Path $roundTrip $file.Path
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { $mismatch.Add("missing: $($file.Path)"); continue }
    if ((Get-Item -LiteralPath $path).Length -ne $file.Size) { $mismatch.Add("size differs: $($file.Path)"); continue }
    if ((Get-Sha256 $path) -ne $file.Sha256) { $mismatch.Add("SHA-256 differs: $($file.Path)") }
}
foreach ($relative in Get-RelativeFiles $roundTrip) {
    if (-not $expected.Contains($relative) -and $relative -notin $PackageFiles) { $mismatch.Add("extra: $relative") }
}
# makeappx unpack writes the block map but not [Content_Types].xml: list the package's entries as well.
$zip = [System.IO.Compression.ZipFile]::OpenRead($built)
try { $entries = @($zip.Entries | ForEach-Object { [Uri]::UnescapeDataString($_.FullName) }) } finally { $zip.Dispose() }
foreach ($entry in $entries) { if (-not $expected.Contains($entry) -and $entry -notin $PackageFiles) { $mismatch.Add("extra entry: $entry") } }
foreach ($name in $PackageFiles) { if ($name -notin $entries) { $mismatch.Add("makeappx did not write $name") } }
if ($entries.Count -ne $staged.Count + $PackageFiles.Count) { $mismatch.Add("$($entries.Count) entries, expected $($staged.Count + $PackageFiles.Count)") }
# The zip's files are in the package unchanged.
foreach ($file in $files) {
    $match = $staged | Where-Object Path -ceq $file.Path
    if (-not $match -or $match.Sha256 -ne $file.Sha256) { $mismatch.Add("not the zip's file: $($file.Path)") }
}
if ($mismatch.Count) { throw "The MSIX does not hold exactly the staged files ($($mismatch.Count)): $(($mismatch | Select-Object -First 10) -join '; ')" }

$packed = [xml](Get-Content -LiteralPath (Join-Path $roundTrip 'AppxManifest.xml') -Raw)
$application = $packed.Package.Applications.Application
$capabilities = @($packed.Package.Capabilities.ChildNodes | Where-Object NodeType -eq 'Element' | ForEach-Object { "$(if ($_.Prefix) { "$($_.Prefix):" })$($_.GetAttribute('Name'))" })
$family = $packed.Package.Dependencies.TargetDeviceFamily
$aliases = @($packed.SelectNodes("//*[local-name()='ExecutionAlias']") | ForEach-Object { $_.GetAttribute('Alias') })
if ($packed.Package.Identity.Version -ne $msixVersion -or $packed.Package.Identity.ProcessorArchitecture -ne 'x64' -or
    $application.Executable -ne $ExeName -or $application.EntryPoint -ne 'Windows.FullTrustApplication') {
    throw 'The packed AppxManifest.xml does not have the expected version, architecture or entry point'
}
Write-Host ("[msix] {0} staged files identical after unpacking (path, size, SHA-256), plus {1}" -f $staged.Count, ($PackageFiles -join ', '))

# ---------------------------------------------------------------- output
Copy-Item -LiteralPath $built -Destination $msixPath
$added = foreach ($file in $staged | Where-Object { $_.Path -notin $files.Path }) { [ordered]@{ path = $file.Path; size = $file.Size; sha256 = $file.Sha256 } }
$sourceCommit = (& git -C $root rev-parse HEAD 2>$null) ?? 'unknown'
$sourceDirty = [bool](& git -C $root status --porcelain --untracked-files=no -- packaging 2>$null)
$sidecar = [ordered]@{
    schema = 'simplegit-installer-manifest/1'
    product = 'Simple Git Desktop'
    version = $version
    runtime = 'win-x64'
    kind = 'msix (Microsoft Store, unsigned)'
    commit = $facts.commit
    commitDirty = $facts.commitDirty
    commitTimeUtc = $facts.commitTimeUtc
    buildTimeUtc = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    buildHost = [System.Runtime.InteropServices.RuntimeInformation]::OSDescription
    installerSources = [ordered]@{ commit = $sourceCommit; uncommittedChanges = $sourceDirty }
    toolset = [ordered]@{ 'Microsoft.Windows.SDK.BuildTools' = $tools.Version; makeappx = (Get-Item $tools.makeappx).VersionInfo.FileVersion }
    msix = [ordered]@{
        identityName = $packed.Package.Identity.Name
        publisher = $packed.Package.Identity.Publisher
        publisherDisplayName = $packed.Package.Properties.PublisherDisplayName
        packageFamilyName = $Identity.PackageFamilyName
        storeId = $Identity.StoreId
        version = $packed.Package.Identity.Version
        architecture = $packed.Package.Identity.ProcessorArchitecture
        displayName = $packed.Package.Properties.DisplayName
        applicationId = $application.Id
        executable = $application.Executable
        entryPoint = $application.EntryPoint
        executionAliases = $aliases
        capabilities = $capabilities
        targetDeviceFamily = [ordered]@{ name = $family.Name; minVersion = $family.MinVersion; maxVersionTested = $family.MaxVersionTested }
        language = $Language
        signed = $false
    }
    source = [ordered]@{ file = $facts.package.file; size = $facts.package.size; sha256 = $facts.package.sha256 }
    payload = [ordered]@{ fileCount = $files.Count; unpackedSize = [long](($files | Measure-Object Size -Sum).Sum); identicalToSource = $true }
    added = @($added)
    assets = @($assetFacts)
    validation = [ordered]@{ makeappxPack = 'passed (schema and semantic validation)'; unpackMatchesStaged = $true; resourcesPriCandidates = $indexed.Count }
    package = [ordered]@{ file = $msixName; size = (Get-Item -LiteralPath $msixPath).Length; sha256 = Get-Sha256 $msixPath }
}
$json = $sidecar | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($sidecarPath, $json.Replace("`r`n", "`n") + "`n", [System.Text.UTF8Encoding]::new($false))
if (-not $KeepWork) { Remove-Item -Recurse -Force -LiteralPath $work }
else { Write-Host "[msix] work folder kept: $work" }
$stageRoot = Join-Path $OutputDirectory '.stage'
if (-not $KeepWork -and (Test-Path $stageRoot) -and -not (Get-ChildItem -Force $stageRoot | Select-Object -First 1)) { Remove-Item -LiteralPath $stageRoot }
Write-Host ("[msix] {0}  {1:N1} MB  sha256 {2}" -f $msixName, ($sidecar.package.size / 1MB), $sidecar.package.sha256)
