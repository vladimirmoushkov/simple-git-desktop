# The Windows SDK packaging tools (makeappx, makepri, signtool) for packaging/windows/msix/*.ps1, without installing
# the Windows SDK: they come from the Microsoft.Windows.SDK.BuildTools NuGet package, which `dotnet restore` puts in
# the NuGet global packages folder (a PackageDownload of the pinned version). The package must match its pinned
# SHA-512, and each tool its pinned SHA-256 and a valid Microsoft Authenticode signature.
Set-StrictMode -Version Latest

$script:BuildToolsVersion = '10.0.28000.3231'
# packageHash of the nuget.org catalog entry (SHA-512, base64); NuGet writes the same value to <package>.nupkg.sha512
$script:BuildToolsSha512 = 'fjJ0UNwTSh+NLxbmmwEaTjU/cN+FYxR0XanWqGZ5X1IDv0B3MzXiIU/EFTPyb3zq7GLHuGuHV2CzAHBDEg09Nw=='
$script:SdkBin = 'bin/10.0.28000.0/x64'
$script:ToolHashes = [ordered]@{
    'makeappx.exe' = '82ab8af0d40180615ec443ad7fa0b04845135e1cf326b26441803bc60686db37'
    'makepri.exe'  = 'b3af1652c79857fd1596de8b7cc558859348a456dae3fe039cd2e563144eee13'
    'signtool.exe' = 'a96bf5c2ac6152a7a4bc01b02c85fb6f58a6372ef4d145c951aeb4f49e760430'
}

<#
.SYNOPSIS
  Returns the paths of makeappx.exe, makepri.exe and signtool.exe from the NuGet global packages folder, restoring the
  pinned Microsoft.Windows.SDK.BuildTools package there first if it is missing ($WorkDirectory holds the throwaway
  restore project).
#>
function Get-MsixTools([Parameter(Mandatory)] [string] $WorkDirectory) {
    if (-not $IsWindows) { throw 'The MSIX tools run on Windows only.' }
    $id = 'microsoft.windows.sdk.buildtools'
    $listing = (& dotnet nuget locals global-packages --list) -join "`n"
    if ($LASTEXITCODE -ne 0 -or $listing -notmatch 'global-packages:\s*(.+)') { throw "dotnet nuget locals failed: $listing" }
    $package = Join-Path $Matches[1].Trim() "$id/$script:BuildToolsVersion"
    if (-not (Test-Path -LiteralPath (Join-Path $package '.nupkg.metadata'))) {
        $project = Join-Path $WorkDirectory 'msix-tools-restore'
        New-Item -ItemType Directory -Force $project | Out-Null
        $csproj = Join-Path $project 'restore.csproj'
        [System.IO.File]::WriteAllText($csproj, @"
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup>
  <ItemGroup><PackageDownload Include="Microsoft.Windows.SDK.BuildTools" Version="[$script:BuildToolsVersion]" /></ItemGroup>
</Project>
"@)
        Write-Host "[msix] restoring Microsoft.Windows.SDK.BuildTools $script:BuildToolsVersion into the NuGet cache"
        $output = & dotnet restore $csproj -nologo 2>&1
        if ($LASTEXITCODE -ne 0) { $output | Select-Object -Last 20 | ForEach-Object { Write-Host "  | $_" }; throw "dotnet restore of $csproj failed" }
    }
    $sha512File = Join-Path $package "$id.$script:BuildToolsVersion.nupkg.sha512"
    $sha512 = if (Test-Path -LiteralPath $sha512File) { (Get-Content -LiteralPath $sha512File -Raw).Trim() } else { '(missing)' }
    if ($sha512 -ne $script:BuildToolsSha512) { throw "$package has package SHA-512 $sha512, expected $script:BuildToolsSha512" }
    $bin = Join-Path $package $script:SdkBin
    $tools = [ordered]@{ Version = $script:BuildToolsVersion; Directory = $bin }
    foreach ($name in $script:ToolHashes.Keys) {
        $path = Join-Path $bin $name
        if (-not (Test-Path -LiteralPath $path)) { throw "$path is missing" }
        $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant()
        if ($actual -ne $script:ToolHashes[$name]) { throw "$path has SHA-256 $actual, expected $($script:ToolHashes[$name])" }
        $signature = Get-AuthenticodeSignature -LiteralPath $path
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '^CN=Microsoft Corporation,') {
            throw "$path is not signed by Microsoft ($($signature.Status): $($signature.StatusMessage))"
        }
        $tools[[System.IO.Path]::GetFileNameWithoutExtension($name)] = $path
    }
    return [pscustomobject]$tools
}

<# Width and height of a PNG from its IHDR chunk. #>
function Get-PngSize([Parameter(Mandatory)] [string] $Path) {
    $bytes = [byte[]]::new(24)
    $stream = [System.IO.File]::OpenRead($Path)
    try { $read = $stream.Read($bytes, 0, 24) } finally { $stream.Dispose() }
    if ($read -lt 24 -or [Convert]::ToHexString($bytes, 0, 8) -ne '89504E470D0A1A0A' -or [Text.Encoding]::ASCII.GetString($bytes, 12, 4) -ne 'IHDR') {
        throw "$Path is not a PNG file"
    }
    $width = ([int]$bytes[16] -shl 24) -bor ([int]$bytes[17] -shl 16) -bor ([int]$bytes[18] -shl 8) -bor $bytes[19]
    $height = ([int]$bytes[20] -shl 24) -bor ([int]$bytes[21] -shl 16) -bor ([int]$bytes[22] -shl 8) -bor $bytes[23]
    return [pscustomobject]@{ Width = $width; Height = $height }
}

<#
The pixel size an MSIX asset's file name asks for: <Name>.targetsize-N[_altform-…].png is N x N; <Name>.scale-S.png is
the base size (the WxH in the name, or 50 x 50 for StoreLogo) times S/100, rounded half up (150 x 1.25 = 188).
#>
function Get-ExpectedAssetSize([Parameter(Mandatory)] [string] $FileName) {
    if ($FileName -notmatch '^(?<name>[A-Za-z]+?)(?<w>\d+)?(x(?<h>\d+))?Logo\.(?<kind>targetsize|scale)-(?<value>\d+)(_altform-[a-z]+)?\.png$') {
        throw "$FileName is not an MSIX asset name this build knows"
    }
    $value = [int]$Matches.value
    if ($Matches.kind -eq 'targetsize') { return [pscustomobject]@{ Width = $value; Height = $value } }
    $w = if ($Matches.ContainsKey('w') -and $Matches.w) { [int]$Matches.w } else { 50 }
    $h = if ($Matches.ContainsKey('h') -and $Matches.h) { [int]$Matches.h } else { 50 }
    return [pscustomobject]@{
        Width = [int][Math]::Round($w * $value / 100.0, [MidpointRounding]::AwayFromZero)
        Height = [int][Math]::Round($h * $value / 100.0, [MidpointRounding]::AwayFromZero)
    }
}

Export-ModuleMember -Function Get-MsixTools, Get-PngSize, Get-ExpectedAssetSize
