#requires -Version 7.4
<#
.SYNOPSIS
  Starts a QA container (simplegit-qa-linux-<random>) with the package read-only at /pkg, these scripts read-only at /qa,
  the self-check fixture script read-only at /fixture and an evidence folder at /evidence, then runs session.sh
  (display server, window manager, D-Bus). Prints the container name. Remove it with `docker rm -f <name>`.
.EXAMPLE
  pwsh tools/qa/linux/run-container.ps1 -Image simplegit-qa-linux:ubuntu -Evidence artifacts/qa/linux/workflows
#>
param(
    [string] $Image = 'simplegit-qa-linux:ubuntu',
    [string] $Package = (Join-Path $PSScriptRoot '../../../artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-linux-x64.tar.gz'),
    [Parameter(Mandatory)] [string] $Evidence,
    [ValidateSet('xvfb', 'weston', 'none')] [string] $Display = 'xvfb',
    [string] $Geometry = '1920x1080',
    [int] $Dpi = 96,
    [string[]] $ExtraArgs = @(),
    [string] $Mount = ''      # one extra -v mount, e.g. "$PWD\artifacts\fixtures\large\repo\.git:/fixtures/large.git:ro"
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
New-Item -ItemType Directory -Force $Evidence | Out-Null
$Evidence = (Resolve-Path $Evidence).Path
$Package = (Resolve-Path -LiteralPath $Package).Path
if ($Mount) { $ExtraArgs += @('-v', $Mount) }
$name = "simplegit-qa-linux-$([Guid]::NewGuid().ToString('N').Substring(0, 8))"
$shots = Join-Path $root 'src/SimpleGit.Desktop/Shots'
docker run -d --name $name --shm-size 512m @ExtraArgs `
    -v "$(Split-Path $Package):/pkg:ro" -v "${PSScriptRoot}:/qa:ro" -v "${shots}:/fixture:ro" -v "${Evidence}:/evidence" `
    $Image sleep infinity | Out-Null
if ($LASTEXITCODE -ne 0) { throw "docker run failed" }
if ($Display -ne 'none') {
    docker exec $name bash /qa/session.sh "/pkg/$(Split-Path $Package -Leaf)" $Display $Geometry $Dpi | Write-Host
    if ($LASTEXITCODE -ne 0) { docker rm -f $name | Out-Null; throw "session.sh failed" }
}
$name
