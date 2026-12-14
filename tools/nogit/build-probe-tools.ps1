<#
.SYNOPSIS
  Builds the control programs of the process gate (tools/nogit/probe-tools): the tripwire (git.exe), spawn-chain and noop.

.DESCRIPTION
  The crate has its own [workspace] and no dependencies, so the root Cargo.toml and Cargo.lock are not involved. The
  output goes to -OutDir (default: a folder under the temporary directory), never into the repository.
  On the maintainer's machine pass -SlotScript with the build-slot script that every compiling Cargo command must use.

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/build-probe-tools.ps1 -OutDir C:\temp\sgd-probe -SlotScript C:\dev\...\cargo-slot.ps1
#>
param(
    [string] $OutDir = (Join-Path ([IO.Path]::GetTempPath()) 'sgd-nogit-probe-tools'),
    [string] $SlotScript
)
$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot 'probe-tools\Cargo.toml'
$target = Join-Path $OutDir 'target'
$env:CARGO_TARGET_DIR = $target
$cargo = @('cargo', 'build', '--profile', 'dev-opt', '--locked', '--manifest-path', $manifest)
if ($SlotScript) { & pwsh -NoProfile -File $SlotScript @cargo } else { & $cargo[0] @($cargo | Select-Object -Skip 1) }
if ($LASTEXITCODE -ne 0) { throw "cargo build failed with $LASTEXITCODE" }
$ext = if ($IsWindows) { '.exe' } else { '' }
New-Item -ItemType Directory -Force $OutDir | Out-Null
foreach ($name in 'git', 'spawn-chain', 'noop') {
    Copy-Item (Join-Path $target "dev-opt\$name$ext") (Join-Path $OutDir "$name$ext") -Force
}
Write-Host "probe tools in $OutDir"
