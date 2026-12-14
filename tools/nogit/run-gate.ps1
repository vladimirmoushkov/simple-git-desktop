<#
.SYNOPSIS
  The no-Git process gate (Windows): launches the app off-screen in a Job object, counts every process that the tree
  creates, and prints PASS or FAIL.

.DESCRIPTION
  Two lanes per run (both must pass):
    absent    Git absent: PATH without any folder holding git.exe/git.cmd/git.bat, and the install-location variables that
              the baseline's own search reads pointed at an empty folder (launched process only).
    tripwire  Git present: a tripwire git.exe first on PATH, inside a fake Git-for-Windows layout whose etc\gitconfig has a
              marker (core.excludesFile hides the marker fixture's one untracked file). The tripwire logs every launch and exits 1. The marker check fails the run when
              the candidate reads a system configuration found through git.exe on PATH (libgit2's Windows probe).
  A lane FAILS when any of these holds: a process whose image or command line is Git was created; the tripwire logged a
  line; a child exists whose image could not be read (it might have been Git); any other child exists (list the images
  you accept with -AllowChild); the job's two counters disagree; the app did not finish (timeout, non-zero exit, trace
  without window/usable/end); or, with a fixture whose marker says it is dirty, the trace reports a clean checkout.

  Prepare the fixture first (tools/nogit/new-fixture.ps1) and build the control programs (build-probe-tools.ps1); the
  gate itself never runs Git. It sets SIMPLE_GIT_DESKTOP_BENCH_TRACE (which also disables window reuse, so the launch can
  never be handed to the owner's running copy), isolated settings, HOME and GIT_CONFIG_GLOBAL, runs on a private desktop
  and never shows a window. GIT_CONFIG_NOSYSTEM is left unset on purpose (see README, "Marker").

.PARAMETER Scenario
  startup (the cold-launch trace scenario: open the checkout, show the first diff, exit), refresh | history | select-file
  (the longer trace scenarios: they first do the cold launch, then keep the app up longer, so idle work such as the
  1.5 s warm-up and the 2 s tool discovery has time to run; they need the Windows input injector), selfcheck:<area> (the headless
  --selfcheck --area <area> of the executable), version (--version). settings: not available, see README; it exits 2.

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/run-gate.ps1 -App C:\x\simple-git-desktop.exe -Fixture C:\x\fixtures\marker -Scenario startup
#>
param(
    [Parameter(Mandatory)] [string] $App,
    [Parameter(Mandatory)] [string] $Fixture,
    [string] $Scenario = 'startup',
    [ValidateSet('both', 'absent', 'tripwire')] [string] $Lane = 'both',
    [string] $ProbeTools = 'C:\dev\simple-git-desktop\artifacts\nogit\proof\probe-tools',
    [string] $OutDir = 'C:\dev\simple-git-desktop\artifacts\nogit\proof\gate',
    [string] $Label = '',
    [int] $TimeoutSec = 120,
    [string[]] $AllowChild = @()
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'lib\Gate.ps1')

if ($Scenario -eq 'settings') {
    Write-Host 'NOT RUN: the trace driver of this build has no Settings scenario (crates/sgd_app/src/bench.rs ports cold-launch, history, select-file, refresh, large-diff). Use -Scenario selfcheck:settings once the candidate has a Git-free fixture harness.'
    exit 2
}
$App = (Resolve-Path -LiteralPath $App).Path
$Fixture = (Resolve-Path -LiteralPath $Fixture).Path
$expectation = Read-FixtureExpectation $Fixture
if (-not $expectation) { Write-Warning 'No <fixture>.sgd-fixture.json marker: the trace result is not checked against an expectation.' }

switch -Regex ($Scenario) {
    '^startup$' { $arguments = '"' + $Fixture + '"'; $trace = $true; $desktop = $true; $traceScenario = 'cold-launch' }
    '^(?<name>refresh|history|select-file)$' { $arguments = '"' + $Fixture + '"'; $trace = $true; $desktop = $true; $traceScenario = $Matches['name'] }
    '^selfcheck:(?<area>[a-z]+)$' { $arguments = '--selfcheck --area ' + $Matches['area']; $trace = $false; $desktop = $false; $traceScenario = '' }
    '^version$' { $arguments = '--version'; $trace = $false; $desktop = $false; $traceScenario = '' }
    default { throw "Unknown scenario '$Scenario'." }
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$safe = if ($Label) { "-$($Label -replace '[^\w.-]', '_')" } else { '' }
$root = Join-Path $OutDir "$stamp-$($Scenario -replace ':', '-')$safe"
New-Item -ItemType Directory -Force $root | Out-Null
$lanes = if ($Lane -eq 'both') { @('absent', 'tripwire') } else { @($Lane) }

$registry = Get-GitForWindowsRegistry
$lines = [System.Collections.Generic.List[string]]::new()
function Say([string] $Text) { Write-Host $Text; $lines.Add($Text) }
Say "gate: app=$(Split-Path $App -Leaf)  scenario=$Scenario  fixture=$(Split-Path $Fixture -Leaf) ($(if ($expectation) { $expectation.kind } else { 'unmarked' }))  logs=$root"
$present = @($registry | Where-Object { $_.InstallLocation })
Say ("libgit2 registry probe on this machine: " + $(if ($present) { ($present | ForEach-Object { "$($_.Key.Substring(0, 4)) -> $($_.InstallLocation)" }) -join '; ' } else { 'no Git_is1 key' }) + ' (cannot be removed from the launched process; only its USE is checked)')

$overall = $true
$summaries = @()
foreach ($name in $lanes) {
    $result = Invoke-GateLane -Lane $name -Exe $App -Arguments $arguments -RunDir (Join-Path $root $name) -ProbeTools $ProbeTools `
        -Trace:$trace -Scenario $traceScenario -Repo $Fixture -PrivateDesktop:$desktop -TimeoutSec $TimeoutSec -AllowChild $AllowChild -WorkingDirectory $Fixture
    $reasons = [System.Collections.Generic.List[string]]::new()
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
        $analysis = Test-StartupTrace -Events (Read-Trace $result.TracePath) -Expectation $expectation
        $traceFacts = $analysis.Facts
        foreach ($reason in $analysis.Reasons) { $reasons.Add($reason) }
    }
    $verdict = if ($reasons.Count -eq 0) { 'PASS' } else { 'FAIL'; $overall = $false }
    $traceText = if ($traceFacts) { " trace[window=$($traceFacts.window) usable=$($traceFacts.usable) firstDiff=$($traceFacts.first) cleanReported=$($traceFacts.noChangesNote)]" } else { '' }
    Say ("[{0,-8}] {1}  processes={2} children={3} git={4} tripwire={5} unreadable={6} other={7} counters={8}/{9}{10}  ({11} s)" -f `
        $name, $verdict, $result.ProcessesCreated, $result.Children, $result.GitLike, $result.TripwireHits, $result.Unreadable,
        $result.OtherChildren, $result.ProcessesCreated, $result.Accounted, $traceText, $result.Seconds)
    foreach ($reason in $reasons) { Say "           - $reason" }
    foreach ($record in @($result.Records | Where-Object { -not $_.IsRoot })) { Say "           child: $(Format-RecordLine $record)" }
    foreach ($hit in $result.Tripwire) { Say "           tripwire: ppid=$($hit.ppid) args=$($hit.args)" }
    $summaries += [pscustomobject]@{
        lane = $name; verdict = $verdict; reasons = @($reasons); processes = $result.ProcessesCreated; children = $result.Children
        git = $result.GitLike; tripwire = $result.TripwireHits; unreadable = $result.Unreadable; other = $result.OtherChildren
        accounted = $result.Accounted; trace = $traceFacts; runDir = $result.RunDir; removedFromPath = $result.PathFoldersRemoved
        environmentOverrides = $result.EnvironmentOverrides
    }
}
$final = if ($overall) { 'PASS' } else { 'FAIL' }
Say "GATE $final"
$lines | Set-Content -LiteralPath (Join-Path $root 'gate.txt') -Encoding utf8
[pscustomobject]@{ app = $App; scenario = $Scenario; fixture = $Fixture; verdict = $final; lanes = $summaries; registry = $registry } |
    ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $root 'gate.json') -Encoding utf8
exit $(if ($overall) { 0 } else { 1 })
