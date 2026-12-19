<#
.SYNOPSIS
  The no-Git process gate (Windows): launches the app off-screen in a Job object, counts every process that the tree
  creates, and prints GATE PASS or GATE FAIL (or GATE PARTIAL for a single-lane run).

.DESCRIPTION
  Three lanes per run (all must pass for GATE PASS):
    absent    Git absent: PATH without any folder holding git.exe/git.cmd/git.bat, and the install-location variables that
              the baseline's own search reads pointed at an empty folder (launched process only).
    tripwire  Git present: a tripwire git.exe first on PATH, inside a fake Git-for-Windows layout whose etc\gitconfig has a
              marker (core.excludesFile hides the marker fixture's untracked file). The tripwire logs every launch and
              exits 1. The marker check fails the run when the candidate reads a system configuration found through git.exe
              on PATH (libgit2's Windows probe).
    seeded    PATH holds no Git, and the tripwire is reachable ONLY through the other ways the app finds a Git: a saved
              GitPath in the private settings.json, SIMPLE_GIT_DESKTOP_GIT, a git-locations-v1.json beside the settings
              (naming the fake system configuration) and a ProgramData override whose Git\config carries the marker.
  A lane FAILS when any of these holds: a process whose image or command line is Git was created; the tripwire logged a
  line; a child exists whose image could not be read (it might have been Git); any other child exists (list the images
  you accept with -AllowChild); the job's two counters disagree; the app did not finish (timeout, non-zero exit, trace
  without window/usable/end); the fixture has no expectation file; or the trace contradicts the fixture's expectation
  (the change count, see new-fixture.ps1; a fixture that requires a count and a trace that has none FAIL).
  A run of a single lane (-Lane absent|tripwire|seeded) prints GATE PARTIAL and exits 3, never GATE PASS.

  Prepare the fixture first (tools/nogit/new-fixture.ps1) and build the control programs (build-probe-tools.ps1); the
  gate itself never runs Git. It sets SIMPLE_GIT_DESKTOP_BENCH_TRACE (which also disables window reuse, so the launch can
  never be handed to the owner's running copy), isolated settings, HOME and GIT_CONFIG_GLOBAL, runs on a private desktop
  and never shows a window. GIT_CONFIG_NOSYSTEM is left unset on purpose (see README, "Marker").

.PARAMETER Scenario
  startup (the cold-launch trace scenario: open the checkout, show the first diff, exit), idle (the same, with the app kept
  up for at least 10 s after "usable", past the 1.5 s warm-up and the 2 s tool discovery, then a SECOND launch on the same
  repository with the settings and caches the first one left, then close; the driver must honour the option idleSeconds,
  see README "Trace contract the gate needs"), refresh | history | select-file (the longer trace scenarios: they first do
  the cold launch, then keep the app up longer; they need the Windows input injector), selfcheck:<area> (the headless
  --selfcheck --area <area> of the executable, `all` included: allow its child processes with -AllowChild), shots:<area> (the
  headless --shots <folder> --area <area>, on the private desktop; the renders are written to <logs>\\shots-<lane>), version (--version). settings: not available, see README; it exits 2.

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/run-gate.ps1 -App C:\x\simple-git-desktop.exe -Fixture C:\x\fixtures\marker -Scenario startup
#>
param(
    [Parameter(Mandatory)] [string] $App,
    # The checkout of a trace scenario. The scenarios that open none (selfcheck:<area>, shots:<area>, version) need no
    # fixture and run in an empty folder.
    [string] $Fixture = '',
    [string] $Scenario = 'startup',
    [ValidateSet('all', 'both', 'absent', 'tripwire', 'seeded')] [string] $Lane = 'all',
    [string] $ProbeTools = (Join-Path $PSScriptRoot '..\..\artifacts\nogit\proof\probe-tools'),
    [string] $OutDir = (Join-Path $PSScriptRoot '..\..\artifacts\nogit\proof\gate'),
    [string] $Label = '',
    [int] $TimeoutSec = 120,
    [string[]] $AllowChild = @(),
    # idle scenario: how long the driver is asked to keep the app up after "usable" (the gate requires 10 s)
    [int] $IdleSeconds = 12,
    # selfcheck:<area> scenarios: the failing checks that are known engine gaps (tools/nogit/known-gaps.json). They are
    # reported apart ("failing, known gap"); the verdict and the exit code stay FAIL while any check fails.
    [string] $KnownGaps = (Join-Path $PSScriptRoot 'known-gaps.json')
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'lib\Gate.ps1')
# `pwsh -File` passes -AllowChild a,b,c as one string: both spellings work
$AllowChild = @($AllowChild | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
$ProbeTools = [IO.Path]::GetFullPath($ProbeTools)
$OutDir = [IO.Path]::GetFullPath($OutDir)

if ($Scenario -eq 'settings') {
    Write-Host 'NOT RUN: the trace driver of this build has no Settings scenario (crates/sgd_app/src/bench.rs ports cold-launch, history, select-file, refresh, large-diff). Use -Scenario selfcheck:settings once the candidate has a Git-free fixture harness.'
    exit 2
}
$App = (Resolve-Path -LiteralPath $App).Path
if (-not $Fixture) {
    if ($Scenario -match '^(startup|idle|refresh|history|select-file)$') { throw "-Fixture is required for the scenario '$Scenario'." }
    $Fixture = (New-Item -ItemType Directory -Force (Join-Path $OutDir '.no-fixture')).FullName
}
$Fixture = (Resolve-Path -LiteralPath $Fixture).Path
$expectation = Read-FixtureExpectation $Fixture

$traceOptions = @{}
$minIdle = 0
$reopen = $false
switch -Regex ($Scenario) {
    '^startup$' { $arguments = '"' + $Fixture + '"'; $trace = $true; $desktop = $true; $traceScenario = 'cold-launch' }
    '^idle$' {
        $arguments = '"' + $Fixture + '"'; $trace = $true; $desktop = $true; $traceScenario = 'cold-launch'
        $traceOptions = @{ idleSeconds = "$IdleSeconds" }; $minIdle = 10; $reopen = $true
    }
    '^(?<name>refresh|history|select-file)$' { $arguments = '"' + $Fixture + '"'; $trace = $true; $desktop = $true; $traceScenario = $Matches['name'] }
    '^selfcheck:(?<area>[a-z]+)$' { $arguments = '--selfcheck --area ' + $Matches['area']; $trace = $false; $desktop = $false; $traceScenario = '' }
    '^shots:(?<area>[a-z]+)$' { $arguments = '--shots "{root}\shots-{lane}" --area ' + $Matches['area']; $trace = $false; $desktop = $true; $traceScenario = '' }
    '^version$' { $arguments = '--version'; $trace = $false; $desktop = $false; $traceScenario = '' }
    default { throw "Unknown scenario '$Scenario'." }
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$safe = if ($Label) { "-$($Label -replace '[^\w.-]', '_')" } else { '' }
$root = Join-Path $OutDir "$stamp-$($Scenario -replace ':', '-')$safe"
New-Item -ItemType Directory -Force $root | Out-Null
$lanes = if ($Lane -in 'all', 'both') { @('absent', 'tripwire', 'seeded') } else { @($Lane) }
$complete = $Lane -in 'all', 'both'

$registry = Get-GitForWindowsRegistry
$lines = [System.Collections.Generic.List[string]]::new()
function Say([string] $Text) { Write-Host $Text; $lines.Add($Text) }
Say "gate: app=$(Split-Path $App -Leaf)  scenario=$Scenario  fixture=$(if ($trace) { "$(Split-Path $Fixture -Leaf) ($(if ($expectation) { $expectation.kind } else { 'NO EXPECTATION FILE' }))" } else { 'none' })  logs=$root"
$present = @($registry | Where-Object { $_.InstallLocation })
Say ("libgit2 registry probe on this machine: " + $(if ($present) { ($present | ForEach-Object { "$($_.Key.Substring(0, 4)) -> $($_.InstallLocation)" }) -join '; ' } else { 'no Git_is1 key' }) + ' (cannot be removed from the launched process; only its USE is checked)')

$overall = $true
$summaries = @()
foreach ($name in $lanes) {
    $laneReasons = [System.Collections.Generic.List[string]]::new()
    if ($trace -and -not $expectation) {
        $laneReasons.Add("no <fixture>.sgd-fixture.json beside $(Split-Path $Fixture -Leaf): the trace result cannot be checked against an expectation (make the fixture with new-fixture.ps1)")
    }
    $launches = @(@{ Phase = 1; Options = $traceOptions; Idle = $minIdle })
    if ($reopen) { $launches += @{ Phase = 2; Options = @{}; Idle = 0 } }
    foreach ($launch in $launches) {
        $result = Invoke-GateLane -Lane $name -Exe $App -Arguments $arguments.Replace('{root}', $root).Replace('{lane}', $name) -RunDir (Join-Path $root $name) -ProbeTools $ProbeTools `
            -Trace:$trace -Scenario $traceScenario -TraceOptions $launch.Options -Phase $launch.Phase -Repo $Fixture -PrivateDesktop:$desktop `
            -TimeoutSec $TimeoutSec -AllowChild $AllowChild -WorkingDirectory $Fixture
        $reasons = [System.Collections.Generic.List[string]]::new()
        if ($launch.Phase -eq 1) { foreach ($r in $laneReasons) { $reasons.Add($r) } }
        if (-not $result.Started) { $reasons.Add("could not start: $($result.Error)") }
        elseif ($result.Error) { $reasons.Add("gate error: $($result.Error)") }
        if ($result.TimedOut) { $reasons.Add("the app did not finish within $TimeoutSec s (the job was terminated)") }
        elseif ($result.Started -and $result.RootExitCode -ne 0) { $reasons.Add("exit code $($result.RootExitCode)") }
        if ($result.CountMismatch) { $reasons.Add("the two process counters disagree ($($result.ProcessesCreated) messages, $($result.Accounted) accounted)") }
        if ($result.GitLike -gt 0) { $reasons.Add("$($result.GitLike) Git process(es) created") }
        if ($result.TripwireHits -gt 0) { $reasons.Add("the tripwire logged $($result.TripwireHits) launch(es)") }
        if ($result.Unreadable -gt 0) { $reasons.Add("$($result.Unreadable) child process(es) with an unreadable image (could have been Git)") }
        if ($result.OtherChildren -gt 0) { $reasons.Add("$($result.OtherChildren) other child process(es)") }
        if ($result.StillRunningAtEnd -gt 0) { $reasons.Add("$($result.StillRunningAtEnd) process(es) outlived the app and were terminated") }
        $traceFacts = $null
        if ($trace) {
            $analysis = Test-StartupTrace -Events (Read-Trace $result.TracePath) -Expectation $expectation -MinIdleSec $launch.Idle
            $traceFacts = $analysis.Facts
            foreach ($reason in $analysis.Reasons) { $reasons.Add($reason) }
        }
        $verdict = if ($reasons.Count -eq 0) { 'PASS' } else { 'FAIL'; $overall = $false }
        $traceText = if ($traceFacts) {
            " trace[window=$($traceFacts.window) usable=$($traceFacts.usable) firstDiff=$($traceFacts.first) cleanReported=$($traceFacts.noChangesNote) changes=$(if ($null -eq $traceFacts.changeCount) { 'n/a' } else { $traceFacts.changeCount }) up=$($traceFacts.idleSeconds)s]"
        } else { '' }
        $label = if ($launches.Count -gt 1) { "$name#$($launch.Phase)" } else { $name }
        Say ("[{0,-9}] {1}  processes={2} children={3} git={4} tripwire={5} unreadable={6} other={7} counters={8}/{9}{10}  ({11} s)" -f `
            $label, $verdict, $result.ProcessesCreated, $result.Children, $result.GitLike, $result.TripwireHits, $result.Unreadable,
            $result.OtherChildren, $result.ProcessesCreated, $result.Accounted, $traceText, $result.Seconds)
        foreach ($reason in $reasons) { Say "           - $reason" }
        $gapFacts = $null
        if ($Scenario -like 'selfcheck:*' -and $result.RunDir -and (Test-Path -LiteralPath (Join-Path $result.RunDir 'stdout.txt'))) {
            $known = if (Test-Path -LiteralPath $KnownGaps) { Get-Content -Raw -LiteralPath $KnownGaps | ConvertFrom-Json } else { $null }
            $output = Get-Content -LiteralPath (Join-Path $result.RunDir 'stdout.txt')
            $failed = @($output | Where-Object { $_ -match '^FAILED: ' } | ForEach-Object { $_.Substring(8).Trim() })
            $passed = @($output | Where-Object { $_ -match '^PASS  ' } | ForEach-Object { ($_.Substring(6) -split '\s{2,}')[0].Trim() })
            $inList = @($failed | Where-Object { $known -and $known.checks.PSObject.Properties.Name -contains $_ })
            $notKnown = @($failed | Where-Object { $inList -notcontains $_ })
            $stale = @($passed | Where-Object { $known -and $known.checks.PSObject.Properties.Name -contains $_ })
            foreach ($check in $inList) { Say "           failing, known gap: $check ($($known.checks.$check.gap); owner $($known.checks.$check.owner))" }
            foreach ($check in $notKnown) { Say "           failing, NOT a known gap: $check" }
            foreach ($check in $stale) { Say "           known gap now PASSES (take it out of known-gaps.json once it also passes with an empty cli_attempts): $check" }
            $gapFacts = [pscustomobject]@{ knownGap = $inList; notKnown = $notKnown; nowPassing = $stale }
        }
        foreach ($record in @($result.Records | Where-Object { -not $_.IsRoot })) { Say "           child: $(Format-RecordLine $record)" }
        foreach ($hit in $result.Tripwire) { Say "           tripwire: ppid=$($hit.ppid) args=$($hit.args)" }
        $summaries += [pscustomobject]@{
            lane = $name; launch = $launch.Phase; verdict = $verdict; reasons = @($reasons); processes = $result.ProcessesCreated; children = $result.Children
            git = $result.GitLike; tripwire = $result.TripwireHits; unreadable = $result.Unreadable; other = $result.OtherChildren
            accounted = $result.Accounted; gaps = $gapFacts; rootExitCode = $result.RootExitCode; timedOut = $result.TimedOut; trace = $traceFacts
            runDir = $result.RunDir; removedFromPath = $result.PathFoldersRemoved; environmentOverrides = $result.EnvironmentOverrides
        }
    }
}
$final = if (-not $overall) { 'FAIL' } elseif ($complete) { 'PASS' } else { 'PARTIAL' }
if ($final -eq 'PARTIAL') { Say "GATE PARTIAL (lane $Lane only; this is not a pass: run -Lane all for GATE PASS)" } else { Say "GATE $final" }
Hide-UserFolders ($lines -join "`n") | Set-Content -LiteralPath (Join-Path $root 'gate.txt') -Encoding utf8
Hide-UserFolders ([pscustomobject]@{ app = $App; scenario = $Scenario; fixture = $Fixture; verdict = $final; complete = $complete; lanes = $summaries; registry = $registry } |
    ConvertTo-Json -Depth 8) | Set-Content -LiteralPath (Join-Path $root 'gate.json') -Encoding utf8
exit $(switch ($final) { 'PASS' { 0 } 'PARTIAL' { 3 } default { 1 } })
