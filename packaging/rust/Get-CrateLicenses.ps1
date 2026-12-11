#requires -Version 7.4
<#
.SYNOPSIS
  Writes THIRD-PARTY-RUST.md: every Rust crate the Rust edition's executable is built from, with its version, licence
  expression and source, read from `cargo metadata` (no network: the lock file and the local registry).

.DESCRIPTION
  Walks the dependency graph of sgd_app for the target system (normal and build dependencies, not dev dependencies)
  and lists each package once. The licence texts themselves are in the crates' sources; this file is the inventory
  that THIRD-PARTY-NOTICES.md points to. It is a build input of the packages (packaging/build.ps1 -Edition rust):
  nothing here is committed.

.EXAMPLE
  pwsh packaging/rust/Get-CrateLicenses.ps1 -Output artifacts/build/THIRD-PARTY-RUST.md -Root .
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Output,
    [string] $Root = (Join-Path $PSScriptRoot '../..'),
    [string] $Triple,
    [string] $Package = 'sgd_app'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Root = (Resolve-Path $Root).Path
if (-not $Triple) { $Triple = ((& rustc -vV) | Where-Object { $_ -match '^host:' }) -replace '^host:\s*', '' }

Push-Location $Root
try {
    $json = & cargo metadata --format-version 1 --locked --filter-platform $Triple
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed with exit code $LASTEXITCODE" }
} finally { Pop-Location }
$metadata = ($json -join "`n") | ConvertFrom-Json -AsHashtable
$packages = @{}
foreach ($item in $metadata.packages) { $packages[$item.id] = $item }
$nodes = @{}
foreach ($node in $metadata.resolve.nodes) { $nodes[$node.id] = $node }

$start = $metadata.packages | Where-Object { $_.name -eq $Package } | Select-Object -First 1
if (-not $start) { throw "Package $Package is not in the workspace" }
$seen = [System.Collections.Generic.HashSet[string]]::new()
$queue = [System.Collections.Generic.Queue[string]]::new()
$queue.Enqueue($start.id)
[void]$seen.Add($start.id)
while ($queue.Count) {
    $id = $queue.Dequeue()
    foreach ($dependency in $nodes[$id].deps) {
        # dep_kinds: kind null = normal, "build", "dev"; a dependency used only as "dev" is not in the executable.
        $kinds = @($dependency.dep_kinds | ForEach-Object { $_.kind })
        if ($kinds.Count -and -not ($kinds | Where-Object { $_ -ne 'dev' }) -and ($kinds | Where-Object { $_ -eq 'dev' })) { continue }
        if ($seen.Add($dependency.pkg)) { $queue.Enqueue($dependency.pkg) }
    }
}

$workspaceIds = @($metadata.workspace_members)
$rows = foreach ($id in $seen) {
    $item = $packages[$id]
    if ($id -in $workspaceIds) { continue }
    $license = if ($item.license) { $item.license } elseif ($item.license_file) { "see $($item.license_file)" } else { 'not stated' }
    $source = if ($item.repository) { $item.repository } elseif ($item.homepage) { $item.homepage } else { "https://crates.io/crates/$($item.name)" }
    [pscustomobject]@{ Name = $item.name; Version = $item.version; License = ($license -replace '\|', '/'); Source = $source }
}
$rows = @($rows | Sort-Object Name, Version)

$lines = [System.Collections.Generic.List[string]]::new()
$lines.Add('# Third-party Rust crates')
$lines.Add('')
$lines.Add("The executable is built from the $($rows.Count) crates below (target $Triple, as locked in Cargo.lock), besides the project's own. The")
$lines.Add('licence column is the SPDX expression each crate declares; where it offers a choice (`MIT OR Apache-2.0`) the')
$lines.Add('choice is ours. The licence texts are in the crates'' sources, which `cargo vendor` or crates.io provide at the')
$lines.Add('stated version. The fonts, icons and libgit2 are listed in THIRD-PARTY-NOTICES.md.')
$lines.Add('')
$lines.Add('| Crate | Version | License | Source |')
$lines.Add('| --- | --- | --- | --- |')
foreach ($row in $rows) { $lines.Add("| $($row.Name) | $($row.Version) | $($row.License) | $($row.Source) |") }
$Output = [System.IO.Path]::GetFullPath($Output)
New-Item -ItemType Directory -Force (Split-Path -Parent $Output) | Out-Null
[System.IO.File]::WriteAllText($Output, (($lines -join "`n") + "`n"), [System.Text.UTF8Encoding]::new($false))
$unlicensed = @($rows | Where-Object License -eq 'not stated')
Write-Host "$($rows.Count) crates -> $Output$(if ($unlicensed.Count) { " ($($unlicensed.Count) without a licence expression: $(($unlicensed.Name) -join ', '))" })"
