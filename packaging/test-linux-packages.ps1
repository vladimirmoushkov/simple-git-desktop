#requires -Version 7.4
<#
.SYNOPSIS
  Install tests of the Linux installer packages (.deb, .rpm, Arch) in clean Docker containers
  (packaging/linux/package-test.sh): install with the distribution's package manager (dependencies from its own
  repositories only), files against the package manifest, run-time libraries, the self-checks through
  /usr/bin/simple-git-desktop as an unprivileged user, one start on Xvfb, desktop-file-validate, the man page,
  reinstall, the format's linter, and removal without leftovers.

.PARAMETER Directory
  The folder with the packages and their .manifest.json files (packaging/installers/linux.ps1 -OutputDirectory).

.PARAMETER Distros
  Which distributions (default: all known). Each uses the package of its format.

.PARAMETER Lint
  Distributions that also run the format's linter (lintian, rpmlint, namcap). Default: all; 'none' for none.

.PARAMETER NoDisplay
  Skip the start on Xvfb.

.EXAMPLE
  pwsh packaging/test-linux-packages.ps1 artifacts/packages/0.33.0
  pwsh packaging/test-linux-packages.ps1 artifacts/packages/0.33.0 -Distros debian-12,fedora-42 -Lint none
#>
param(
    [Parameter(Mandatory, Position = 0)] [string] $Directory,
    [string[]] $Distros,
    [string[]] $Lint,
    [switch] $NoDisplay,
    [string] $Out,
    [int] $ThrottleLimit = 3
)
$ErrorActionPreference = 'Stop'
# Refuse: a dependency the distribution cannot satisfy, so the install must be refused. The Rust packages depend on no
# Git (Ubuntu 22.04's Git 2.34 refused the earlier ones); none is refused until a distribution lacks libssl3 or a glibc.
$known = [ordered]@{
    'ubuntu-24.04' = @{ Image = 'ubuntu:24.04'; Format = 'deb' }
    'debian-12' = @{ Image = 'debian:12'; Format = 'deb' }
    'ubuntu-22.04' = @{ Image = 'ubuntu:22.04'; Format = 'deb' }
    'ubuntu-26.04' = @{ Image = 'ubuntu:26.04'; Format = 'deb' }
    'debian-13' = @{ Image = 'debian:13'; Format = 'deb' }
    'fedora-42' = @{ Image = 'fedora:42'; Format = 'rpm' }
    'fedora-45' = @{ Image = 'fedora:45'; Format = 'rpm' }
    # rpmlint is in EPEL only: no linter run here by default.
    'almalinux-9' = @{ Image = 'almalinux:9'; Format = 'rpm'; NoLint = $true }
    'opensuse-tumbleweed' = @{ Image = 'opensuse/tumbleweed:latest'; Format = 'rpm' }
    'arch' = @{ Image = 'archlinux:latest'; Format = 'archlinux' }
}
# Accept 'a,b' as well as @('a','b') (pwsh -File passes a comma list as one string).
$Distros = if ($Distros) { @($Distros | ForEach-Object { $_ -split ',' } | Where-Object { $_ }) } else { @($known.Keys) }
$Lint = if ($Lint) { @($Lint | ForEach-Object { $_ -split ',' } | Where-Object { $_ -and $_ -ne 'none' }) }
        else { @($Distros | Where-Object { $known.Contains($_) -and -not $known[$_].NoLint }) }
foreach ($distro in $Distros) { if (-not $known.Contains($distro)) { throw "Unknown distribution $distro (known: $($known.Keys -join ', '))" } }

$Directory = (Resolve-Path -LiteralPath $Directory).Path
$patterns = @{ deb = '^simple-git-desktop_.+_amd64\.deb$'; rpm = '^simple-git-desktop-.+\.x86_64\.rpm$'; archlinux = '^simple-git-desktop-.+-x86_64\.pkg\.tar\.zst$' }
$packages = @{}
foreach ($format in @($Distros | ForEach-Object { $known[$_].Format } | Select-Object -Unique)) {
    $found = @(Get-ChildItem -LiteralPath $Directory -File | Where-Object { $_.Name -match $patterns[$format] })
    if ($found.Count -ne 1) { throw "Expected one $format package in $Directory, found $($found.Count): $($found.Name -join ', ')" }
    $manifest = Join-Path $Directory (($found[0].Name -replace '\.(deb|rpm|pkg\.tar\.zst)$', '') + '.manifest.json')
    if (-not (Test-Path -LiteralPath $manifest)) { throw "No manifest for $($found[0].Name): $manifest" }
    $header = Get-Content -LiteralPath $manifest -Raw | ConvertFrom-Json
    $sha = (Get-FileHash -Algorithm SHA256 -LiteralPath $found[0].FullName).Hash.ToLowerInvariant()
    if ($header.package.sha256 -ne $sha) { throw "$($found[0].Name): SHA-256 $sha, manifest says $($header.package.sha256)" }
    $packages[$format] = [pscustomobject]@{ File = $found[0].Name; Manifest = (Split-Path $manifest -Leaf); Sha256 = $sha }
}
if (-not $Out) { $Out = Join-Path $Directory 'tests-installers' }
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path -LiteralPath $Out).Path

$jobs = foreach ($distro in $Distros) {
    $image = $known[$distro].Image
    & docker image inspect $image *> $null
    if ($LASTEXITCODE -ne 0) { & docker pull -q $image | Out-Null; if ($LASTEXITCODE -ne 0) { throw "docker pull $image failed" } }
    $digest = (& docker image inspect --format '{{join .RepoDigests ","}}' $image).Trim()
    [pscustomobject]@{
        Distro = $distro; Image = $image; Digest = $digest; Package = $packages[$known[$distro].Format]
        Lint = ($distro -in $Lint); Display = (-not $NoDisplay); Refuse = $known[$distro].Refuse; Log = (Join-Path $Out "$distro.log")
    }
}
Write-Host "Testing in $($jobs.Count) containers (up to $ThrottleLimit at a time); logs in $Out"
$scripts = $PSScriptRoot
$results = $jobs | ForEach-Object -ThrottleLimit $ThrottleLimit -Parallel {
    $job = $_
    $name = "simplegit-pkgtest-$($job.Distro)-$([Guid]::NewGuid().ToString('N').Substring(0, 6))"
    $arguments = @('run', '--rm', '--name', $name, '-v', "$($using:Directory):/pkg:ro", '-v', "$($using:scripts):/scripts:ro",
        $job.Image, 'sh', '/scripts/linux/package-test.sh', $job.Distro, "/pkg/$($job.Package.File)", "/pkg/$($job.Package.Manifest)")
    if ($job.Lint) { $arguments += 'lint' }
    if ($job.Display) { $arguments += 'display' }
    if ($job.Refuse) { $arguments += "refuse=$($job.Refuse)" }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    & docker @arguments *> $job.Log
    $code = $LASTEXITCODE
    # Per step: FAIL if any line failed, else PASS if any passed; linter findings counted by severity.
    $steps = [ordered]@{}; $step = ''
    $lintCounts = [ordered]@{}
    foreach ($line in Get-Content -LiteralPath $job.Log) {
        # A step that ran is PASS unless one of its lines failed.
        if ($line -match '^=== (\S+)') { $step = $Matches[1]; if (-not $steps.Contains($step)) { $steps[$step] = 'PASS' }; continue }
        if ($line -match '^FAIL  ') { $steps[$step] = 'FAIL' }
        if ($line -match '^LINT  (?:([EWIPX]): |.*?\b(E|W|I): )') {
            $severity = if ($Matches[1]) { $Matches[1] } else { $Matches[2] }
            $lintCounts[$severity] = 1 + ($lintCounts[$severity] ?? 0)
        }
    }
    [pscustomobject]@{
        Distro = $job.Distro; Image = $job.Image; Digest = $job.Digest; Package = $job.Package.File; Exit = $code
        Seconds = [int]$clock.Elapsed.TotalSeconds; Steps = $steps
        Lint = if ($job.Lint -and $steps.Contains('linter:')) { (($lintCounts.Keys | ForEach-Object { "$_ $($lintCounts[$_])" }) -join ', ') ?? '' } else { 'not run' }
        Log = $job.Log
    }
}
$results = @($results | Sort-Object { [array]::IndexOf(@($Distros), $_.Distro) })
foreach ($result in $results) {
    Write-Host "[$($result.Distro)] $($result.Image) exit $($result.Exit) in $($result.Seconds) s -> $($result.Log)"
    Get-Content -LiteralPath $result.Log | Select-String '^(PASS|FAIL|===)' | ForEach-Object { "  $($_.Line)" } | Write-Host
}
$columns = 'refresh', 'install', 'files', 'libraries', 'test-only', 'start', 'self-checks', 'menu', 'reinstall', 'remove'
$rows = @(, (@('distro') + $columns + @('exit', 'lint'))) + @(foreach ($result in $results) {
    , (@($result.Distro) + @($columns | ForEach-Object { $result.Steps[$_] ?? '-' }) + @("$($result.Exit)", $(if ($result.Lint) { $result.Lint } else { 'clean' })))
})
$widths = foreach ($index in 0..($rows[0].Count - 1)) { ($rows | ForEach-Object { "$($_[$index])".Length } | Measure-Object -Maximum).Maximum }
foreach ($row in $rows) { Write-Host ((0..($row.Count - 1) | ForEach-Object { "$($row[$_])".PadRight($widths[$_]) }) -join '  ').TrimEnd() }
$summary = [ordered]@{
    timeUtc = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    packages = $packages
    results = @($results | ForEach-Object { [ordered]@{ distro = $_.Distro; image = $_.Image; digest = $_.Digest; package = $_.Package; exit = $_.Exit; seconds = $_.Seconds; steps = $_.Steps; lint = $_.Lint; log = (Split-Path $_.Log -Leaf) } })
}
[System.IO.File]::WriteAllText((Join-Path $Out 'results.json'), ($summary | ConvertTo-Json -Depth 6).Replace("`r`n", "`n") + "`n")
exit ([int](@($results | Where-Object Exit -ne 0).Count -gt 0))
