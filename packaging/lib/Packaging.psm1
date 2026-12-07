# Helpers shared by packaging/build.ps1 and packaging/smoke-windows.ps1 (PowerShell 7.4+, any OS).
# Archives are written with a fixed entry order (ordinal by path), fixed timestamps and explicit Unix modes, so the
# same publish output gives the same archive bytes.
Set-StrictMode -Version Latest

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Get-Sha256([Parameter(Mandatory)] [string] $Path) {
    (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Get-BytesSha256([byte[]] $Bytes) {
    [Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($Bytes)).ToLowerInvariant()
}

<# Files under $Root as forward-slash relative paths, ordinal order. #>
function Get-RelativeFiles([Parameter(Mandatory)] [string] $Root) {
    $full = (Resolve-Path -LiteralPath $Root).Path.TrimEnd('\', '/')
    $files = [System.IO.Directory]::GetFiles($full, '*', [System.IO.SearchOption]::AllDirectories) |
        ForEach-Object { $_.Substring($full.Length + 1).Replace('\', '/') }
    [string[]] $sorted = @($files)
    [Array]::Sort($sorted, [StringComparer]::Ordinal)
    return $sorted   # unrolled: use @(Get-RelativeFiles ...) for a count
}

<# 0755 for ELF, Mach-O (thin or fat) and scripts with a shebang; 0644 for everything else. #>
function Get-UnixModeFor([Parameter(Mandatory)] [string] $Path) {
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $head = [byte[]]::new(4)
        $read = $stream.Read($head, 0, 4)
    } finally { $stream.Dispose() }
    if ($read -ge 2 -and $head[0] -eq 0x23 -and $head[1] -eq 0x21) { return 493 }                     # '#!'
    if ($read -lt 4) { return 420 }
    $magic = [BitConverter]::ToString($head)
    if ($magic -in '7F-45-4C-46', 'CF-FA-ED-FE', 'CE-FA-ED-FE', 'CA-FE-BA-BE', 'FE-ED-FA-CF', 'FE-ED-FA-CE') { return 493 }
    return 420                                                                                             # 0644
}

function Write-DeterministicZip {
    <# Zips $SourceDir as <RootName>/... ; entries ordinal by path, every timestamp = $Epoch (UTC). #>
    param([Parameter(Mandatory)] [string] $SourceDir, [Parameter(Mandatory)] [string] $RootName,
          [Parameter(Mandatory)] [string] $ZipPath, [Parameter(Mandatory)] [long] $Epoch)
    $time = [DateTimeOffset]::FromUnixTimeSeconds($Epoch)
    if ($time.Year -lt 1980) { $time = [DateTimeOffset]::new(1980, 1, 1, 0, 0, 0, [TimeSpan]::Zero) }
    Remove-Item -LiteralPath $ZipPath -ErrorAction SilentlyContinue
    $source = (Resolve-Path -LiteralPath $SourceDir).Path
    $zip = [System.IO.Compression.ZipFile]::Open($ZipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($relative in Get-RelativeFiles $source) {
            $entry = $zip.CreateEntry("$RootName/$relative", [System.IO.Compression.CompressionLevel]::SmallestSize)
            $entry.LastWriteTime = $time
            $out = $entry.Open()
            try {
                $in = [System.IO.File]::OpenRead((Join-Path $source $relative))
                try { $in.CopyTo($out) } finally { $in.Dispose() }
            } finally { $out.Dispose() }
        }
    } finally { $zip.Dispose() }
}

function Write-DeterministicTarGz {
    <#
    Writes $SourceDir as <RootName>/... into a gzip'd ustar archive: directories 0755, files by Get-UnixModeFor
    (or $ModeOverrides[relativePath]), owner 0:0, every mtime = $Epoch, ordinal order (directories before their files).
    #>
    param([Parameter(Mandatory)] [string] $SourceDir, [Parameter(Mandatory)] [string] $RootName,
          [Parameter(Mandatory)] [string] $TarPath, [Parameter(Mandatory)] [long] $Epoch,
          [hashtable] $ModeOverrides = @{})
    $time = [DateTimeOffset]::FromUnixTimeSeconds($Epoch)
    $source = (Resolve-Path -LiteralPath $SourceDir).Path
    Remove-Item -LiteralPath $TarPath -ErrorAction SilentlyContinue
    $fileStream = [System.IO.File]::Create($TarPath)
    try {
        $gzip = [System.IO.Compression.GZipStream]::new($fileStream, [System.IO.Compression.CompressionLevel]::SmallestSize, $true)
        try {
            $writer = [System.Formats.Tar.TarWriter]::new($gzip, [System.Formats.Tar.TarEntryFormat]::Ustar, $true)
            try {
                $written = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
                $addDirectory = {
                    param([string] $name)
                    if (-not $written.Add($name)) { return }
                    $dir = [System.Formats.Tar.UstarTarEntry]::new([System.Formats.Tar.TarEntryType]::Directory, "$name/")
                    $dir.Mode = [System.IO.UnixFileMode]493
                    $dir.ModificationTime = $time
                    $dir.Uid = 0; $dir.Gid = 0; $dir.UserName = 'root'; $dir.GroupName = 'root'
                    $writer.WriteEntry($dir)
                }
                & $addDirectory $RootName
                foreach ($relative in Get-RelativeFiles $source) {
                    $parts = $relative.Split('/')
                    for ($depth = 1; $depth -lt $parts.Length; $depth++) {
                        & $addDirectory ("$RootName/" + ($parts[0..($depth - 1)] -join '/'))
                    }
                    $path = Join-Path $source $relative
                    $mode = if ($ModeOverrides.ContainsKey($relative)) { $ModeOverrides[$relative] } else { Get-UnixModeFor $path }
                    $entry = [System.Formats.Tar.UstarTarEntry]::new([System.Formats.Tar.TarEntryType]::RegularFile, "$RootName/$relative")
                    $entry.Mode = [System.IO.UnixFileMode]$mode
                    $entry.ModificationTime = $time
                    $entry.Uid = 0; $entry.Gid = 0; $entry.UserName = 'root'; $entry.GroupName = 'root'
                    $data = [System.IO.File]::OpenRead($path)
                    try { $entry.DataStream = $data; $writer.WriteEntry($entry) } finally { $data.Dispose() }
                }
            } finally { $writer.Dispose() }
        } finally { $gzip.Dispose() }
    } finally { $fileStream.Dispose() }
}

function Get-ArchiveFileEntries {
    <#
    Every regular file (and symlink) in a .zip or .tar.gz: Path (archive path), Size, Sha256, Mode (octal string, or
    $null for zips made on Windows), ordinal order.
    #>
    param([Parameter(Mandatory)] [string] $Package)
    $result = [System.Collections.Generic.List[object]]::new()
    if ($Package.EndsWith('.zip', [StringComparison]::OrdinalIgnoreCase)) {
        $zip = [System.IO.Compression.ZipFile]::OpenRead($Package)
        try {
            foreach ($entry in $zip.Entries) {
                if ($entry.FullName.EndsWith('/')) { continue }
                $unix = ($entry.ExternalAttributes -shr 16) -band 0xFFFF
                $mode = if ($unix -ne 0) { [Convert]::ToString($unix -band 0xFFF, 8).PadLeft(4, '0') } else { $null }
                $kind = if (($unix -band 0xF000) -eq 0xA000) { 'symlink' } else { 'file' }
                $sha = [System.Security.Cryptography.SHA256]::Create()
                $stream = $entry.Open()
                try { $hash = [Convert]::ToHexString($sha.ComputeHash($stream)).ToLowerInvariant() } finally { $stream.Dispose(); $sha.Dispose() }
                $result.Add([pscustomobject]@{ Path = $entry.FullName; Size = $entry.Length; Sha256 = $hash; Mode = $mode; Kind = $kind })
            }
        } finally { $zip.Dispose() }
    } else {
        $fileStream = [System.IO.File]::OpenRead($Package)
        try {
            $gzip = [System.IO.Compression.GZipStream]::new($fileStream, [System.IO.Compression.CompressionMode]::Decompress)
            $reader = [System.Formats.Tar.TarReader]::new($gzip)
            try {
                while ($null -ne ($entry = $reader.GetNextEntry())) {
                    $type = $entry.EntryType
                    if ($type -eq [System.Formats.Tar.TarEntryType]::Directory) { continue }
                    $mode = [Convert]::ToString([int]$entry.Mode, 8).PadLeft(4, '0')
                    if ($type -eq [System.Formats.Tar.TarEntryType]::SymbolicLink) {
                        $bytes = [Text.Encoding]::UTF8.GetBytes($entry.LinkName)
                        $result.Add([pscustomobject]@{ Path = $entry.Name; Size = $bytes.Length; Sha256 = (Get-BytesSha256 $bytes); Mode = $mode; Kind = 'symlink' })
                        continue
                    }
                    $sha = [System.Security.Cryptography.SHA256]::Create()
                    try {
                        $hash = if ($entry.DataStream) { [Convert]::ToHexString($sha.ComputeHash($entry.DataStream)).ToLowerInvariant() } else { Get-BytesSha256 @() }
                    } finally { $sha.Dispose() }
                    $result.Add([pscustomobject]@{ Path = $entry.Name; Size = $entry.Length; Sha256 = $hash; Mode = $mode; Kind = 'file' })
                }
            } finally { $reader.Dispose(); $gzip.Dispose() }
        } finally { $fileStream.Dispose() }
    }
    [object[]] $sorted = $result.ToArray()
    [string[]] $keys = @($sorted | ForEach-Object { $_.Path })
    [Array]::Sort($keys, $sorted, [StringComparer]::Ordinal)
    return , $sorted
}

function Write-PackageManifest {
    <#
    Writes <package>.manifest.json: package hash and size, build facts, and one line per archived file
    ({"path","size","sha256","mode"}) so shell scripts can read it without a JSON parser.
    #>
    param([Parameter(Mandatory)] [string] $Package, [Parameter(Mandatory)] [string] $ManifestPath,
          [Parameter(Mandatory)] [System.Collections.IDictionary] $Facts)
    $entries = Get-ArchiveFileEntries $Package
    $header = [ordered]@{ schema = 'simplegit-package-manifest/1' }
    foreach ($key in $Facts.Keys) { $header[$key] = $Facts[$key] }
    $header['package'] = [ordered]@{
        file = Split-Path $Package -Leaf
        size = (Get-Item -LiteralPath $Package).Length
        sha256 = Get-Sha256 $Package
    }
    $header['fileCount'] = $entries.Count
    $header['unpackedSize'] = [long](($entries | Measure-Object Size -Sum).Sum)
    $header['files'] = '__FILES__'
    $lines = foreach ($entry in $entries) {
        $item = [ordered]@{ path = $entry.Path; size = $entry.Size; sha256 = $entry.Sha256 }
        if ($entry.Mode) { $item['mode'] = $entry.Mode }
        if ($entry.Kind -ne 'file') { $item['kind'] = $entry.Kind }
        '    ' + ($item | ConvertTo-Json -Compress)
    }
    $json = ($header | ConvertTo-Json -Depth 6).Replace('"__FILES__"', "[`n" + ($lines -join ",`n") + "`n  ]")
    [System.IO.File]::WriteAllText($ManifestPath, $json.Replace("`r`n", "`n") + "`n", [System.Text.UTF8Encoding]::new($false))
    return $header
}

function Test-PackageAgainstManifest {
    <#
    Verifies the package hash and size, then every extracted file under $ExtractedRoot (the directory the archive was
    unpacked into) against the manifest; also reports files that are not in the manifest. Returns a list of problems.
    #>
    param([Parameter(Mandatory)] [string] $Package, [Parameter(Mandatory)] [string] $ManifestPath, [string] $ExtractedRoot)
    $problems = [System.Collections.Generic.List[string]]::new()
    $manifest = Get-Content -LiteralPath $ManifestPath -Raw | ConvertFrom-Json
    $size = (Get-Item -LiteralPath $Package).Length
    $hash = Get-Sha256 $Package
    if ($manifest.package.sha256 -ne $hash) { $problems.Add("package SHA-256 $hash, manifest says $($manifest.package.sha256)") }
    if ($manifest.package.size -ne $size) { $problems.Add("package size $size, manifest says $($manifest.package.size)") }
    if ($ExtractedRoot) {
        $root = (Resolve-Path -LiteralPath $ExtractedRoot).Path
        $expected = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($file in $manifest.files) {
            [void]$expected.Add($file.path)
            $path = Join-Path $root $file.path
            if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { $problems.Add("missing: $($file.path)"); continue }
            $item = Get-Item -LiteralPath $path
            if ($item.Length -ne $file.size) { $problems.Add("size differs: $($file.path) ($($item.Length) vs $($file.size))"); continue }
            $actual = Get-Sha256 $path
            if ($actual -ne $file.sha256) { $problems.Add("SHA-256 differs: $($file.path)") }
        }
        foreach ($relative in Get-RelativeFiles $root) {
            if (-not $expected.Contains($relative)) { $problems.Add("not in manifest: $relative") }
        }
    }
    return , $problems
}

<# PNG images stored in a .ico, keyed by pixel size (256 for the 0 entry). #>
function Get-IcoPngImages([Parameter(Mandatory)] [string] $IcoPath) {
    $bytes = [System.IO.File]::ReadAllBytes($IcoPath)
    $count = [BitConverter]::ToUInt16($bytes, 4)
    $images = @{}   # not [ordered]: an int key would index an OrderedDictionary by position
    for ($index = 0; $index -lt $count; $index++) {
        $offset = 6 + 16 * $index
        $size = if ($bytes[$offset] -eq 0) { 256 } else { [int]$bytes[$offset] }
        $length = [BitConverter]::ToUInt32($bytes, $offset + 8)
        $start = [BitConverter]::ToUInt32($bytes, $offset + 12)
        $data = [byte[]]::new($length)
        [Array]::Copy($bytes, $start, $data, 0, $length)
        if ($data[0] -ne 0x89 -or $data[1] -ne 0x50) { continue }   # PNG entries only
        $images[$size] = $data
    }
    return $images
}

<# Writes an .icns from PNG images: icp4/icp5/icp6/ic07/ic08 (16..256) and the @2x types ic11/ic12/ic13. #>
function New-Icns([Parameter(Mandatory)] $Images, [Parameter(Mandatory)] [string] $Path) {
    $types = @(@('icp4', 16), @('ic11', 32), @('icp5', 32), @('ic12', 64), @('icp6', 64), @('ic07', 128), @('ic13', 256), @('ic08', 256))
    $body = [System.IO.MemoryStream]::new()
    $used = @()
    foreach ($pair in $types) {
        $type, $size = $pair
        if (-not $Images.Contains($size)) { continue }
        $png = [byte[]]$Images[$size]
        $body.Write([Text.Encoding]::ASCII.GetBytes($type), 0, 4)
        $length = [BitConverter]::GetBytes([uint32]($png.Length + 8)); [Array]::Reverse($length)
        $body.Write($length, 0, 4)
        $body.Write($png, 0, $png.Length)
        $used += "$type=${size}px"
    }
    $out = [System.IO.MemoryStream]::new()
    $out.Write([Text.Encoding]::ASCII.GetBytes('icns'), 0, 4)
    $total = [BitConverter]::GetBytes([uint32]($body.Length + 8)); [Array]::Reverse($total)
    $out.Write($total, 0, 4)
    $body.WriteTo($out)
    [System.IO.File]::WriteAllBytes($Path, $out.ToArray())
    return $used
}

<# Copies a text template, replacing {{KEY}} tokens and normalizing line endings ("`n" or "`r`n"). #>
function Copy-TextTemplate {
    param([Parameter(Mandatory)] [string] $Source, [Parameter(Mandatory)] [string] $Destination,
          [hashtable] $Tokens = @{}, [string] $NewLine = "`n")
    $text = [System.IO.File]::ReadAllText($Source).Replace("`r`n", "`n")
    foreach ($key in $Tokens.Keys) { $text = $text.Replace("{{$key}}", [string]$Tokens[$key]) }
    if ($text -match '\{\{[A-Z_]+\}\}') { throw "Unreplaced token $($Matches[0]) in $Source" }
    if ($NewLine -ne "`n") { $text = $text.Replace("`n", $NewLine) }
    New-Item -ItemType Directory -Force (Split-Path $Destination) | Out-Null
    [System.IO.File]::WriteAllText($Destination, $text, [System.Text.UTF8Encoding]::new($false))
}

Export-ModuleMember -Function Get-Sha256, Get-RelativeFiles, Get-UnixModeFor, Write-DeterministicZip, Write-DeterministicTarGz,
    Get-ArchiveFileEntries, Write-PackageManifest, Test-PackageAgainstManifest, Get-IcoPngImages, New-Icns, Copy-TextTemplate
