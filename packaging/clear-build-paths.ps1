<#
.SYNOPSIS
  Overwrites the build machine's folder names in an executable and fails if any are left.

.DESCRIPTION
  `--remap-path-prefix` and `/d1trimfile` cover the paths Rust and the C compilers write for panics and assertions. They do
  not cover what OpenSSL's configure bakes into libcrypto as text: its install folder (`ENGINESDIR`, `MODULESDIR`) and
  the compiler command line it reports, both inside `target\...\openssl-build`. Those strings are only information for
  `OpenSSL_version()` (the app builds OpenSSL with `no-module`, so nothing is loaded from them).

  Every occurrence of each folder (as written, with forward slashes, with doubled backslashes, in any letter case) is
  overwritten in place with `/` and underscores of the same length, so the file keeps its size and its offsets. Then the
  file is searched again and the script throws if a folder is still in it.

  Usage: pwsh -File packaging/clear-build-paths.ps1 -File <exe> -Folder <checkout>, <cargo home>
#>
param(
    [Parameter(Mandatory)] [string] $File,
    [Parameter(Mandatory)] [string[]] $Folder
)
$ErrorActionPreference = 'Stop'

function Get-Spellings([string] $Path) {
    $trimmed = $Path.TrimEnd('\', '/')
    $spellings = @(
        $trimmed,
        $trimmed.Replace('\', '/'),
        $trimmed.Replace('\', '\\'),
        $trimmed.Replace('/', '\')
    ) | Where-Object { $_.Length -ge 4 } | Select-Object -Unique
    # the same text in a short (8.3) and a long form is not tried: the build uses one spelling for its own folders
    return $spellings
}

$bytes = [System.IO.File]::ReadAllBytes($File)
$text = [System.Text.Encoding]::Latin1.GetString($bytes)
$replaced = 0
foreach ($path in $Folder) {
    foreach ($spelling in (Get-Spellings $path)) {
        $pattern = [regex]::Escape($spelling)
        $text = [regex]::Replace($text, $pattern, {
            param($match)
            $script:replaced++
            '/' + ('_' * ($match.Value.Length - 1))
        }, [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
    }
}
if ($replaced -gt 0) {
    [System.IO.File]::WriteAllBytes($File, [System.Text.Encoding]::Latin1.GetBytes($text))
}
# the check: nothing of the folders is left, in any spelling
$left = @()
$after = [System.Text.Encoding]::Latin1.GetString([System.IO.File]::ReadAllBytes($File))
foreach ($path in $Folder) {
    foreach ($spelling in (Get-Spellings $path)) {
        if ($after.IndexOf($spelling, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) { $left += $spelling }
    }
}
if ($left) { throw "build paths are still in ${File}: $($left -join ', ')" }
Write-Host "clear-build-paths: $replaced occurrence(s) overwritten in $(Split-Path -Leaf $File)"
