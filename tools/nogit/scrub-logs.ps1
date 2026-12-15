<#
.SYNOPSIS
  Removes the account name from evidence files: every <drive>:\Users\<name> (long or 8.3 name, any slash form) becomes
  %USERPROFILE%, and the user name %USERNAME%. Rewrites text files (.txt .log .json .jsonl .md .csv .ps1) under -Path in place.

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/scrub-logs.ps1 -Path artifacts\nogit\proof\gate
#>
param([Parameter(Mandatory)] [string] $Path)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'lib\Gate.ps1')
$changed = 0; $seen = 0
foreach ($file in Get-ChildItem -LiteralPath $Path -Recurse -File -Include *.txt, *.log, *.json, *.jsonl, *.md, *.csv, *.ps1) {
    $seen++
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    $encoding = if ($bytes.Length -ge 2 -and $bytes[0] -eq 0xFF -and $bytes[1] -eq 0xFE) { [Text.Encoding]::Unicode } else { [Text.UTF8Encoding]::new($false) }
    $text = $encoding.GetString($bytes)
    $clean = Hide-UserFolders $text
    if ($clean -ne $text) { [IO.File]::WriteAllBytes($file.FullName, $encoding.GetBytes($clean)); $changed++ }
}
Write-Host "scrubbed $changed of $seen file(s) under $Path"
