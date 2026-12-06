#requires -Version 7.4
<#
.SYNOPSIS
  Tests the Linux package in clean Docker containers of several distributions (packaging/linux/container-test.sh):
  runtime packages from linux/runtime-packages.txt only, smoke-linux.sh on Xvfb (and on weston + Xwayland where
  -Wayland lists the distribution), then install.sh/uninstall.sh as an unprivileged user.

.EXAMPLE
  pwsh packaging/test-linux.ps1 artifacts/packages/0.33.0/GitWorktreeClient-0.33.0-linux-x64.tar.gz
#>
param(
    [Parameter(Mandatory, Position = 0)] [string] $Package,
    [string[]] $Distros = @('ubuntu-24.04', 'debian-12', 'fedora-42'),
    [string[]] $Wayland = @('ubuntu-24.04'),
    [string] $Out,
    [string] $PowerShellVersion = '7.7.0',
    [string] $PowerShellSha256 = 'c89d9c682d2c403dfe726f3df948e359675235a5bd6fab535776de69729ca0cb'
)
$ErrorActionPreference = 'Stop'
# Accept 'a,b' as well as @('a','b') (pwsh -File passes a comma list as one string).
$Distros = @($Distros | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
$Wayland = @($Wayland | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
$images = @{ 'ubuntu-24.04' = 'ubuntu:24.04'; 'debian-12' = 'debian:12'; 'fedora-42' = 'fedora:42' }
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$Package = (Resolve-Path -LiteralPath $Package).Path
$packageDir = Split-Path $Package
if (-not $Out) { $Out = Join-Path $packageDir 'tests' }
New-Item -ItemType Directory -Force $Out | Out-Null

# PowerShell for the checks' fixture script (test-only), downloaded once and verified.
$cache = Join-Path $root 'artifacts/cache'
New-Item -ItemType Directory -Force $cache | Out-Null
$pwshName = "powershell-$PowerShellVersion-linux-x64.tar.gz"
$pwshPath = Join-Path $cache $pwshName
if (-not (Test-Path $pwshPath) -or (Get-FileHash $pwshPath -Algorithm SHA256).Hash -ne $PowerShellSha256) {
    Invoke-WebRequest "https://github.com/PowerShell/PowerShell/releases/download/v$PowerShellVersion/$pwshName" -OutFile $pwshPath
    if ((Get-FileHash $pwshPath -Algorithm SHA256).Hash -ne $PowerShellSha256) { Remove-Item $pwshPath; throw "${pwshName}: checksum mismatch" }
}
$shots = Join-Path $root 'src/GitWorktreeClient.Desktop/Shots'

$results = foreach ($distro in $Distros) {
    $image = $images[$distro] ?? $(throw "unknown distribution $distro (known: $($images.Keys -join ', '))")
    $log = Join-Path $Out "linux-$distro.log"
    $name = "gwc-pkgtest-$distro-$([Guid]::NewGuid().ToString('N').Substring(0, 6))"
    $arguments = @('run', '--rm', '--name', $name,
        '-v', "${packageDir}:/pkg:ro", '-v', "${PSScriptRoot}:/scripts:ro", '-v', "${shots}:/fixture:ro", '-v', "${cache}:/cache:ro",
        $image, 'sh', '/scripts/linux/container-test.sh', $distro, "/pkg/$(Split-Path $Package -Leaf)", "/cache/$pwshName",
        '/fixture/New-ChangesFixture.ps1')
    if ($distro -in $Wayland) { $arguments += 'wayland' }
    Write-Host "[$distro] $image -> $log"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    & docker @arguments *> $log
    $code = $LASTEXITCODE
    Get-Content $log | Select-String '^(PASS|FAIL|INFO|===)' | ForEach-Object { "  $($_.Line)" } | Write-Host
    [pscustomobject]@{ Distro = $distro; Image = $image; Exit = $code; Seconds = [int]$clock.Elapsed.TotalSeconds; Log = $log }
}
$results | Format-Table -AutoSize | Out-String | Write-Host
exit ([int](@($results | Where-Object Exit -ne 0).Count -gt 0))
