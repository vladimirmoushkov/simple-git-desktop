#requires -Version 7.4
<#
.SYNOPSIS
  Packaged-app smoke test for the Windows package. Exit code 0 only when every step passes.

.DESCRIPTION
  1. Package SHA-256 and size against <package>.manifest.json; without one (a downloaded release), the SHA-256
     against the release's SHA256SUMS given as -Sha256Sums.
  2. Unpacks into a fresh folder; with a manifest, every file's size and SHA-256 against it, no extra files.
  3. SimpleGitDesktop.exe: product name, version (manifest version) and icon resources.
  4. --selfcheck --area all from the unpacked folder (its fixture script, Shots\New-ChangesFixture.ps1, is a
     test-only file copied in after the manifest check and removed afterwards).
  5. A --shots render of the shell area on a disposable fixture repository.
  6. One bench scenario on a private desktop (src/SimpleGit.Desktop/Bench/Run-PrivateDesktop.ps1;
     nothing appears on the interactive desktop), SIMPLE_GIT_DESKTOP_COMPOSITION=redirection; the trace must reach usable and end.
  Writes are only made under the working folder; Git uses a private global configuration there.

  The Rust edition (a package whose manifest says "edition": "rust", or that holds licenses\THIRD-PARTY-LICENSES.txt; force
  it with -Edition rust) has its own steps 3-6: the same resources check, then `--version` (exit 0, the package's
  version), `--selfcheck --area all` (the view tests' own steps on the real window, run from the packaged executable
  without showing it), `--shots --area shell` (PNG renders of hidden windows) and a start on a private desktop of one
  cold-launch bench scenario on a disposable
  repository, which must reach "usable" and "end" in the trace (docs/PACKAGING.md, "The Rust edition").

.EXAMPLE
  pwsh packaging/smoke-windows.ps1 artifacts/packages/0.33.0/SimpleGitDesktop-0.33.0-win-x64.zip
  pwsh packaging/smoke-windows.ps1 downloads/SimpleGitDesktop-0.33.0-win-x64.zip -Sha256Sums downloads/SHA256SUMS
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)] [string] $Package,
    [string] $Manifest,
    [string] $Sha256Sums,
    [string] $WorkDir,
    [string] $FixtureScript = (Join-Path $PSScriptRoot '../src/SimpleGit.Desktop/Shots/New-ChangesFixture.ps1'),
    [string] $BenchRunner = (Join-Path $PSScriptRoot '../src/SimpleGit.Desktop/Bench/Run-PrivateDesktop.ps1'),
    [string] $Scenario = 'cold-launch',
    [int] $TimeoutMinutes = 30,
    [switch] $Keep,
    [ValidateSet('auto', 'csharp', 'rust')] [string] $Edition = 'auto',
    # The Rust edition always runs the self-check now; the switch stays so that older command lines keep working.
    [switch] $WithSelfCheck
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'lib/Packaging.psm1') -Force

$failures = 0
function Pass([string] $text) { Write-Host "PASS  $text" }
function Fail([string] $text) { Write-Host "FAIL  $text"; $script:failures++ }
function Info([string] $text) { Write-Host "INFO  $text" }
function Finish {
    if ($failures -eq 0 -and -not $Keep) { Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue }
    else { Write-Host "working folder kept: $work" }
    Write-Host ("=== {0} ===" -f $(if ($failures -eq 0) { 'smoke test passed' } else { "smoke test FAILED ($failures)" }))
    exit ([int]($failures -ne 0))
}
<# Runs the exe with arguments and extra environment, waits up to $Minutes; returns the exit code (-1 on timeout). #>
function Invoke-App([string] $Exe, [string[]] $Arguments, [hashtable] $Environment, [string] $Log, [int] $Minutes) {
    $start = [System.Diagnostics.ProcessStartInfo]::new($Exe)
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    foreach ($key in $Environment.Keys) { $start.Environment[$key] = $Environment[$key] }
    $start.UseShellExecute = $false
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.WorkingDirectory = $work
    $process = [System.Diagnostics.Process]::Start($start)
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit([TimeSpan]::FromMinutes($Minutes))) {
        $process.Kill($true)   # only the process this function started, and its children
        $process.WaitForExit()
        $code = -1
    } else { $code = $process.ExitCode }
    Set-Content -LiteralPath $Log -Value ($stdout.Result + $stderr.Result)
    return $code
}

$Package = (Resolve-Path -LiteralPath $Package).Path
if (-not $Manifest) { $Manifest = $Package -replace '\.zip$', '.manifest.json' }
if (-not $WorkDir) { $WorkDir = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) "Temp\simplegit-smoke-$([Guid]::NewGuid().ToString('N').Substring(0, 8))" }
if ((Test-Path $WorkDir) -and (Get-ChildItem -Force $WorkDir | Select-Object -First 1)) { throw "$WorkDir is not empty" }
New-Item -ItemType Directory -Force $WorkDir | Out-Null
$work = (Resolve-Path $WorkDir).Path
Info "system: $([System.Runtime.InteropServices.RuntimeInformation]::OSDescription), $env:PROCESSOR_ARCHITECTURE"
Info "git: $((& git --version 2>$null) ?? 'not found')"
Info "package: $Package"

# 1. Package against the manifest (or SHA256SUMS)
$hasManifest = Test-Path -LiteralPath $Manifest
if ($hasManifest) {
    $facts = Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json
    $problems = Test-PackageAgainstManifest -Package $Package -ManifestPath $Manifest
    if ($problems.Count) { Fail "package: $($problems -join '; ')"; Finish }
    Pass "package SHA-256 $($facts.package.sha256), $($facts.package.size) bytes"
} elseif ($Sha256Sums) {
    $name = Split-Path $Package -Leaf
    $want = $null
    foreach ($line in Get-Content -LiteralPath $Sha256Sums) {
        if ($line -match '^([0-9a-fA-F]{64}) [ *](.+)$' -and $Matches[2] -eq $name) { $want = $Matches[1].ToLowerInvariant(); break }
    }
    $have = (Get-FileHash -Algorithm SHA256 -LiteralPath $Package).Hash.ToLowerInvariant()
    if ($have -ne $want) { Fail "package SHA-256 $have; SHA256SUMS: $($want ?? "no line for $name")"; Finish }
    if ($name -notmatch '^SimpleGitDesktop-(.+)-win-x64\.zip$') { Fail "no version in the package name $name"; Finish }
    $facts = [pscustomobject]@{ version = $Matches[1] }
    Pass "package SHA-256 $have, $((Get-Item -LiteralPath $Package).Length) bytes (as in SHA256SUMS; no manifest)"
} else { Fail "manifest not found: $Manifest"; Finish }

# 2. Unpack and check every file
$unpacked = Join-Path $work 'pkg'
[System.IO.Compression.ZipFile]::ExtractToDirectory($Package, $unpacked)
if ($hasManifest) {
    $problems = Test-PackageAgainstManifest -Package $Package -ManifestPath $Manifest -ExtractedRoot $unpacked
    if ($problems.Count) { Fail "$($problems.Count) file problem(s): $(($problems | Select-Object -First 10) -join '; ')" }
    else { Pass "$($facts.files.Count) files match the manifest (size, SHA-256); no extra files" }
    $exe = Join-Path $unpacked ($facts.executable -replace '/', '\')
} else {
    Info "no manifest: the $(@(Get-ChildItem -LiteralPath $unpacked -Recurse -File).Count) unpacked files' sizes and SHA-256 are not checked"
    $exe = Get-ChildItem -LiteralPath $unpacked -Recurse -File -Filter 'SimpleGitDesktop.exe' | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $exe -or -not (Test-Path -LiteralPath $exe)) { Fail 'executable SimpleGitDesktop.exe missing'; Finish }
$appDir = Split-Path $exe

# 3. Resources
$info = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
Add-Type -AssemblyName System.Drawing
$icon = [System.Drawing.Icon]::ExtractAssociatedIcon($exe)
if ($info.ProductName -eq 'Simple Git Desktop' -and $info.ProductVersion -like "$($facts.version)*" -and $icon) {
    Pass "SimpleGitDesktop.exe: '$($info.FileDescription)' $($info.ProductVersion), file version $($info.FileVersion), icon present"
} else { Fail "resources: product '$($info.ProductName)', version '$($info.ProductVersion)', icon $([bool]$icon)" }

# The Rust edition's steps.
$isRust = switch ($Edition) {
    'rust' { $true }
    'csharp' { $false }
    default { ($hasManifest -and $facts.PSObject.Properties['edition']?.Value -eq 'rust') -or (Test-Path -LiteralPath (Join-Path $appDir 'licenses/THIRD-PARTY-LICENSES.txt')) }
}
if ($isRust) {
    $code = Invoke-App $exe @('--version') @{} (Join-Path $work 'version.log') 2
    $text = (Get-Content (Join-Path $work 'version.log') -Raw).Trim()
    if ($code -eq 0 -and $text -like "Simple Git Desktop $($facts.version)*") { Pass "--version: $text" }
    else { Fail "--version: exit $code, printed '$text'" }
    $licenseFiles = @('LICENSE', 'NOTICE', 'THIRD-PARTY-NOTICES.md', 'THIRD-PARTY-LICENSES.txt', 'Inter-OFL.txt', 'JetBrainsMono-OFL.txt', 'Lucide-LICENSE.txt') | Where-Object { -not (Test-Path -LiteralPath (Join-Path $appDir "licenses/$_")) }
    if ($licenseFiles) { Fail "licenses\ lacks: $($licenseFiles -join ', ')" } else { Pass 'licenses\: the project and third-party licences (7 files)' }
    $stray = @(Get-ChildItem -LiteralPath $appDir -File | Where-Object { $_.Name -notin 'SimpleGitDesktop.exe', 'README.txt' })
    if ($stray) { Fail "unexpected files beside the executable: $($stray.Name -join ', ')" } else { Pass 'the app is one executable (plus README.txt and licenses\)' }

    # The view tests' own steps from the packaged executable: private Git configuration, temporary settings, no window.
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $code = Invoke-App $exe @('--selfcheck', '--area', 'all') @{} (Join-Path $work 'selfcheck.log') $TimeoutMinutes
    $summary = (Get-Content (Join-Path $work 'selfcheck.log') | Select-String '^(PASS|FAIL)  \S+\s+exit' | ForEach-Object { ($_.Line -split '\s+')[1, 0] -join ' ' }) -join '; '
    if ($code -eq 0) { Pass "--selfcheck --area all ($([int]$clock.Elapsed.TotalSeconds) s): $summary" }
    else { Fail "--selfcheck --area all exit ${code}: $summary"; Get-Content (Join-Path $work 'selfcheck.log') -Tail 15 | ForEach-Object { "  | $_" } }
    # PNG renders of windows that are never shown (the area makes its own disposable repository).
    $code = Invoke-App $exe @('--shots', (Join-Path $work 'shots'), '--area', 'shell') @{} (Join-Path $work 'shots.log') 15
    $pngs = @(Get-ChildItem (Join-Path $work 'shots') -Filter *.png -Recurse -ErrorAction SilentlyContinue | Where-Object Length -gt 1KB)
    if ($code -eq 0 -and $pngs.Count -gt 0) { Pass "--shots --area shell: $($pngs.Count) PNG files" }
    else { Fail "--shots exit $code, $($pngs.Count) PNG files"; Get-Content (Join-Path $work 'shots.log') -Tail 10 -ErrorAction SilentlyContinue | ForEach-Object { "  | $_" } }

    # A disposable repository (fictional names), and the start on a private desktop: nothing is shown on the desktop.
    $fixtureRoot = Join-Path $work 'fixture'
    $checkout = Join-Path $fixtureRoot 'work'
    New-Item -ItemType Directory -Force $checkout | Out-Null
    $gitEnv = @{ GIT_CONFIG_GLOBAL = (Join-Path $fixtureRoot 'gitconfig'); GIT_CONFIG_NOSYSTEM = '1'; GIT_TERMINAL_PROMPT = '0' }
    Set-Content -LiteralPath $gitEnv.GIT_CONFIG_GLOBAL -Value "[user]`n`tname = Smoke Test`n`temail = smoke@example.com`n[init]`n`tdefaultBranch = main`n"
    foreach ($key in $gitEnv.Keys) { Set-Item "Env:$key" $gitEnv[$key] }
    & git -C $checkout init -q
    Set-Content -LiteralPath (Join-Path $checkout 'README.md') -Value "smoke`n"
    & git -C $checkout add -A
    & git -C $checkout commit -q -m 'Initial commit'
    Set-Content -LiteralPath (Join-Path $checkout 'README.md') -Value "smoke`nchanged`n"
    $benchOut = Join-Path $work 'bench'
    New-Item -ItemType Directory -Force $benchOut | Out-Null
    $trace = Join-Path $benchOut "$Scenario-rust.jsonl"
    $environment = $gitEnv.Clone()
    $environment['SIMPLE_GIT_DESKTOP_BENCH_TRACE'] = $trace
    $environment['SIMPLE_GIT_DESKTOP_BENCH_SCENARIO'] = $Scenario
    & $BenchRunner -Exe $exe -Repo $checkout -Scenario $Scenario -Runs 1 -WarmupRuns 0 -Out $benchOut -TimeoutSeconds 300 -Environment $environment *> (Join-Path $work 'bench.log')
    $events = if (Test-Path $trace) { @(Get-Content $trace | ForEach-Object { $_ | ConvertFrom-Json }) } else { @() }
    $launch = $events | Where-Object ev -eq 'launch' | Select-Object -First 1
    $usable = $events | Where-Object ev -eq 'usable' | Select-Object -First 1
    $end = $events | Where-Object ev -eq 'end' | Select-Object -First 1
    if ($usable -and $end -and $end.exit -eq 0) {
        Pass ("started on a private desktop ({0}): usable{1}, exit 0 (one run, not a measurement)" -f $Scenario, $(if ($launch) { ' {0:N0} ms after launch' -f ($usable.utc - $launch.utc) } else { '' }))
    } else {
        Fail "start on a private desktop: events $(($events.ev | Group-Object | ForEach-Object { "$($_.Name)=$($_.Count)" }) -join ' ')"
        Get-Content (Join-Path $work 'bench.log') -Tail 10 -ErrorAction SilentlyContinue | ForEach-Object { "  | $_" }
    }
    Finish
}

# 4. Headless checks
if (-not (Test-Path -LiteralPath $FixtureScript)) { Fail "fixture script not found: $FixtureScript"; Finish }
$shotsDir = Join-Path $appDir 'Shots'
New-Item -ItemType Directory -Force $shotsDir | Out-Null
Copy-Item -LiteralPath $FixtureScript (Join-Path $shotsDir 'New-ChangesFixture.ps1')
$clock = [System.Diagnostics.Stopwatch]::StartNew()
$code = Invoke-App $exe @('--selfcheck', '--area', 'all') @{} (Join-Path $work 'selfcheck.log') $TimeoutMinutes
$summary = (Get-Content (Join-Path $work 'selfcheck.log') | Select-String '^(PASS|FAIL)  \S+\s+exit' | ForEach-Object { ($_.Line -split '\s+')[1, 0] -join ' ' }) -join '; '
if ($code -eq 0) { Pass "--selfcheck --area all ($([int]$clock.Elapsed.TotalSeconds) s): $summary" }
else { Fail "--selfcheck --area all exit ${code}: $summary"; Get-Content (Join-Path $work 'selfcheck.log') -Tail 15 | ForEach-Object { "  | $_" } }
Remove-Item -Recurse -Force $shotsDir

# 5. Fixture repository and a render
$fixtureRoot = Join-Path $work 'fixture'
$checkout = (& pwsh -NoProfile -NonInteractive -File $FixtureScript -Root $fixtureRoot | Select-Object -Last 1)
if (-not $checkout -or -not (Test-Path (Join-Path $checkout '.git'))) { Fail 'fixture repository could not be made'; Finish }
$gitEnv = @{ GIT_CONFIG_GLOBAL = (Join-Path $fixtureRoot 'gitconfig'); GIT_CONFIG_NOSYSTEM = '1'; GIT_TERMINAL_PROMPT = '0' }
$code = Invoke-App $exe @('--shots', (Join-Path $work 'shots'), '--area', 'shell', '--repo', $checkout) $gitEnv (Join-Path $work 'shots.log') 15
$pngs = @(Get-ChildItem (Join-Path $work 'shots') -Filter *.png -Recurse -ErrorAction SilentlyContinue | Where-Object Length -gt 1KB)
if ($code -eq 0 -and $pngs.Count -gt 0) { Pass "--shots --area shell: $($pngs.Count) PNG files" } else { Fail "--shots exit $code, $($pngs.Count) PNG files" }

# 6. One bench scenario on a private desktop
$benchOut = Join-Path $work 'bench'
$environment = $gitEnv.Clone()
$environment['SIMPLE_GIT_DESKTOP_COMPOSITION'] = 'redirection'
& $BenchRunner -Exe $exe -Repo $checkout -Scenario $Scenario -Runs 1 -WarmupRuns 0 -Out $benchOut -TimeoutSeconds 300 -Environment $environment *> (Join-Path $work 'bench.log')
$trace = Get-ChildItem $benchOut -Filter "$Scenario-01.jsonl" -ErrorAction SilentlyContinue | Select-Object -First 1
$events = if ($trace) { @(Get-Content $trace.FullName | ForEach-Object { $_ | ConvertFrom-Json }) } else { @() }
$start = $events | Where-Object ev -eq 'start' | Select-Object -First 1
$usable = $events | Where-Object ev -eq 'usable' | Select-Object -First 1
$end = $events | Where-Object ev -eq 'end' | Select-Object -First 1
if ($usable -and $end -and $end.exit -eq 0) {
    Pass ("bench {0} on a private desktop: usable {1:N0} ms after process start (one run, not a measurement)" -f $Scenario, ($usable.utc - $start.processStartUtc))
} else {
    Fail "bench ${Scenario}: events $(($events.ev | Group-Object | ForEach-Object { "$($_.Name)=$($_.Count)" }) -join ' ')"
    Get-Content (Join-Path $work 'bench.log') -Tail 10 | ForEach-Object { "  | $_" }
}
Finish
