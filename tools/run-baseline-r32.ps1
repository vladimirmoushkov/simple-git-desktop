<#
.SYNOPSIS
  Runs the R32 performance baseline (all scenarios) with simplegit-bench.

.DESCRIPTION
  Verifies the R32 package hashes against artifacts\qa-fix-review\evidence\package-r32.json, builds the tools,
  snapshots C:\dev\reference-repo\.git metadata before and after (to prove the read-only scenarios wrote nothing), and
  runs each scenario into artifacts\perf\baseline-r32\<name>. Fixtures must exist (see tools\README.md).

.EXAMPLE
  pwsh tools\run-baseline-r32.ps1
  pwsh tools\run-baseline-r32.ps1 -Only ref-history,large-search -Runs 3
#>
param(
    [string[]] $Only,
    [int] $Runs = 0,
    [string] $Fixtures,
    [string] $Ref = 'C:\dev\reference-repo',
    [string] $Out
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
if (-not $Out) { $Out = Join-Path $root 'artifacts\perf\baseline-r32' }
if (-not $Fixtures) { $Fixtures = Join-Path $root 'artifacts\fixtures' }
$package = Join-Path $root 'artifacts\qa-fix-review\win-x64-r32'
$exe = Join-Path $package 'GitWorktreeClient.exe'
$bench = Join-Path $root 'artifacts\build\bench\bin\SimpleGit.Bench\release\simplegit-bench.exe'
New-Item -ItemType Directory -Force $Out | Out-Null

# 1. Package identity.
$expected = Get-Content (Join-Path $root 'artifacts\qa-fix-review\evidence\package-r32.json') | ConvertFrom-Json
$hashes = [ordered]@{}
foreach ($name in 'GitWorktreeClient.exe', 'GitWorktreeClient.dll', 'GitWorktreeClient.Core.dll', 'LibGit2Sharp.dll', 'git2-5853918.dll', 'PresentationFramework.dll') {
    $actual = (Get-FileHash (Join-Path $package $name) -Algorithm SHA256).Hash
    if ($actual -ne $expected.$name) { throw "$name hash $actual does not match package-r32.json ($($expected.$name))" }
    $hashes[$name] = $actual
}
$hashes | ConvertTo-Json | Set-Content (Join-Path $Out 'package-hashes.json')
Write-Host "R32 package hashes verified."

# 2. Tools.
dotnet build (Join-Path $root 'tools\Tools.slnx') -c Release --artifacts-path (Join-Path $root 'artifacts\build\bench') -nologo -v q
if ($LASTEXITCODE -ne 0) { throw 'build failed' }
# Run from a copy so the tools can be rebuilt while a long baseline is in progress.
$toolCopy = Join-Path $Out '_tools'
Remove-Item -Recurse -Force $toolCopy -ErrorAction SilentlyContinue
Copy-Item (Join-Path $root 'artifacts\build\bench\bin\SimpleGit.Bench\release') (Join-Path $toolCopy 'bench') -Recurse
Copy-Item (Join-Path $root 'artifacts\build\bench\bin\SimpleGit.WpfProbe\release') (Join-Path $toolCopy 'probe') -Recurse
$bench = Join-Path $toolCopy 'bench\simplegit-bench.exe'
$hook = Join-Path $toolCopy 'probe\SimpleGit.WpfProbe.dll'

function Get-GitSnapshot([string] $repo) {
    Get-ChildItem (Join-Path $repo '.git') -Recurse -File -Force | Sort-Object FullName |
        ForEach-Object { '{0}|{1}|{2:o}' -f $_.FullName.Substring($repo.Length), $_.Length, $_.LastWriteTimeUtc }
}
$refBefore = Get-GitSnapshot $Ref
$refBefore | Set-Content (Join-Path $Out 'ref-git-snapshot-before.txt')

$large = Join-Path $Fixtures 'large\repo'
$medium = Join-Path $Fixtures 'medium\repo'
$manifest = Get-Content (Join-Path $Fixtures 'large\manifest.json') | ConvertFrom-Json

# name, scenario, repo, runs, extra arguments
$plan = @(
    @('ref-cold-launch',    'cold-launch',    $Ref,  15, @()),
    @('ref-history',        'history',        $Ref,  10, @()),
    @('ref-tabs',           'tabs',           $Ref,  10, @()),
    @('ref-refresh',        'refresh',        $Ref,  10, @()),
    @('ref-select-file',    'select-file',    $Ref,  10, @()),
    @('ref-select-commit',  'select-commit',  $Ref,  10, @()),
    @('ref-search',         'search',         $Ref,  10, @('--set', 'repeat=1')),
    @('large-cold-launch',   'cold-launch',    $large, 10, @('--timeout', '900')),
    @('large-history',       'history',        $large, 10, @('--timeout', '900')),
    @('large-search',        'search',         $large, 10, @('--timeout', '1200', '--set', 'repeat=1', '--set', 'cancelRepeat=2',
                                                             '--set', "searchId=$($manifest.search.idPrefix)", '--set', "searchMessage=$($manifest.search.message)",
                                                             '--set', "searchAbsent=$($manifest.search.absent)")),
    @('large-diff',          'large-diff',     $large, 10, @('--timeout', '1200')),
    @('large-worktrees',     'worktree-switch', $large, 10, @('--timeout', '1800')),
    @('large-repo-switch',   'repo-switch',    $large, 10, @('--timeout', '1800', '--recent', $medium, '--set', "otherRepo=$medium", '--set', 'repeat=2')),
    @('disposable-writes',   'writes',         '',     10, @('--fresh-disposable', (Join-Path $Fixtures 'disposable'), '--timeout', '600'))
)

foreach ($item in $plan) {
    $name, $scenario, $repo, $count, $extra = $item
    if ($Only -and $name -notin $Only) { continue }
    if ($Runs -gt 0) { $count = $Runs }
    $cliArgs = @('run', '--target', $exe, '--scenario', $scenario, '--runs', $count, '--out', (Join-Path $Out $name), '--label', $name, '--hook', $hook) + $extra
    if ($repo) { $cliArgs += @('--repo', $repo) }
    Write-Host "== $name ($scenario, $count runs)"
    & $bench @cliArgs *> (Join-Path $Out "$name.log")
    if ($LASTEXITCODE -ne 0) { Write-Warning "$name exited with $LASTEXITCODE" }
}

$refAfter = Get-GitSnapshot $Ref
$refAfter | Set-Content (Join-Path $Out 'ref-git-snapshot-after.txt')
$diff = Compare-Object $refBefore $refAfter
if ($diff) {
    $diff | Format-Table -AutoSize | Out-String | Set-Content (Join-Path $Out 'ref-git-snapshot-diff.txt')
    Write-Warning "C:\dev\reference-repo\.git changed during the baseline; see ref-git-snapshot-diff.txt"
} else {
    'unchanged' | Set-Content (Join-Path $Out 'ref-git-snapshot-diff.txt')
    Write-Host 'reference-repo .git metadata unchanged.'
}
