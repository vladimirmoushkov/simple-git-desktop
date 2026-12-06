<#
.SYNOPSIS
  Read-only snapshot of a repository's Git metadata (every file under the common Git directory and the worktree
  admin folders: path, size, last-write time; SHA-256 of index files and small files) so a later snapshot can prove
  nothing was written. Object packs are listed but not hashed.
#>
param([Parameter(Mandatory)] [string] $GitDir, [Parameter(Mandatory)] [string] $Out)
$root = (Resolve-Path -LiteralPath $GitDir).Path
Get-ChildItem -LiteralPath $root -Recurse -File -Force | Sort-Object FullName | ForEach-Object {
    $rel = $_.FullName.Substring($root.Length)
    $hash = if ($_.Length -lt 8MB -or $_.Name -eq 'index') { (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.Substring(0, 16) } else { '-' }
    '{0}|{1}|{2:o}|{3}' -f $rel, $_.Length, $_.LastWriteTimeUtc, $hash
} | Set-Content -LiteralPath $Out -Encoding utf8
"$((Get-Content $Out).Count) files -> $Out"
