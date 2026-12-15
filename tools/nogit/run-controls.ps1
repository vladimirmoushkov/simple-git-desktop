<#
.SYNOPSIS
  Proves the process gate with controls: what each detector sees for a successful Git launch, a grandchild launch, a
  failed launch, and no launch at all. Prints the control table and CONTROLS PASS or CONTROLS FAIL.

.DESCRIPTION
  Detectors:
    job        the Job object's I/O completion port (JOB_OBJECT_MSG_NEW_PROCESS): every process the tree creates, whatever its image.
    tripwire   a fake git.exe/git.cmd first on the launched program's PATH; it logs its command line and parent PID, then exits 1.
    program    the control program's own output (or, for the app, its trace): the only witness of a launch that failed.
  The "failed launch" rows document the job object's honest limit: a launch that fails creates no process, so the job and
  the tripwire see nothing. What catches such an attempt: the tripwire log in a Git-present run (the same call would have
  reached the tripwire), the program's own report, and an in-app attempt counter (lane A's candidate; not in the baseline).

  Controls (the baseline app is the positive control: it launches Git at start-up):
    A1  baseline app, real PATH            expect: job sees Git processes
    A2  baseline app, tripwire first       expect: job sees Git, tripwire logs the same number of launches
    A4  baseline app, real Git, fake system config  expect: the traced change count is one lower than the fixture has (proves
        the marker detector; needs -MarkerFixture, a -Kind marker fixture; a marker-untracked fixture works through the note)
    A5  baseline app, real Git, NO fake config      expect: trace reports the dirty checkout and the marker rules raise nothing
        (the negative control of A4: a run that passes the marker check; needs -MarkerFixture)
    A6  baseline app, seeded lane (no Git on PATH) expect: nothing launched (the baseline's start-up uses PATH only) and the
        seeded GitPath still in the private settings.json (the app read the seeded file). Records a measured fact; see the code
    T1-T5  the trace analysis itself, on synthetic traces: change count right (pass), count too low (marker fires), no count
        on a count-required fixture (fails), idle too short (fails), idle long enough (passes)
    A3  baseline app, Git absent           expect: job sees no Git (the launch never happened); the baseline reports Git missing
    B1  spawn-chain cmd, tripwire          expect: grandchild (cmd.exe -> git); tripwire ppid is the cmd.exe PID
    B2  spawn-chain direct, tripwire       expect: job sees git.exe as a direct child
    C1  spawn-chain attempt, Git absent    expect: spawn fails, job sees no child, tripwire silent (the blind spot)
    C2  spawn-chain direct, Git absent     expect: spawn fails (exit 3), job sees no child
    D1  noop, tripwire                     expect: zero processes besides the root, tripwire silent (negative control)
    D2  noop, Git absent                   expect: zero
    E1  spawn-chain quick, tripwire        expect: job sees a non-Git child (cmd.exe): the gate's "other child" rule fires

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/run-controls.ps1 -App C:\x\baseline-bin\simple-git-desktop.exe -Fixture C:\x\fixtures\plain
#>
param(
    [Parameter(Mandatory)] [string] $App,
    [Parameter(Mandatory)] [string] $Fixture,
    [string] $MarkerFixture,
    # The built example crates/sgd_core/examples/config_probe.exe (libgit2 only): enables control A7.
    [string] $ConfigProbe,
    [string] $ProbeTools = (Join-Path $PSScriptRoot '..\..\artifacts\nogit\proof\probe-tools'),
    [string] $OutDir = (Join-Path $PSScriptRoot '..\..\artifacts\nogit\proof\gate'),
    [int] $TimeoutSec = 45
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'lib\Gate.ps1')
$App = (Resolve-Path -LiteralPath $App).Path
$Fixture = (Resolve-Path -LiteralPath $Fixture).Path
foreach ($tool in 'git.exe', 'spawn-chain.exe', 'noop.exe') {
    if (-not (Test-Path (Join-Path $ProbeTools $tool))) { throw "Missing ${tool} in ${ProbeTools}: run tools/nogit/build-probe-tools.ps1." }
}
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$root = Join-Path $OutDir "$stamp-controls"
New-Item -ItemType Directory -Force $root | Out-Null
# The control programs run from a folder of their own: CreateProcess looks in the calling program's own folder first,
# and the tripwire git.exe sits beside them in the probe-tools folder, which would defeat the "Git absent" lane.
$toolsCopy = Join-Path $root 'control-programs'
New-Item -ItemType Directory -Force $toolsCopy | Out-Null
Copy-Item (Join-Path $ProbeTools 'spawn-chain.exe'), (Join-Path $ProbeTools 'noop.exe') $toolsCopy
$chain = Join-Path $toolsCopy 'spawn-chain.exe'
$noop = Join-Path $toolsCopy 'noop.exe'

$table = [System.Collections.Generic.List[object]]::new()
$allOk = $true

function Invoke-Control {
    param([string] $Id, [string] $Title, [string] $Lane, [string] $Exe, [string] $Arguments, [scriptblock] $Check, [string] $Expect,
          [switch] $App, [string] $WhatCatchesIt, [string] $Repo, [switch] $ApplyMarker, [switch] $MarkerExpectation)
    $run = Join-Path $root $Id
    $parameters = @{
        Lane = $Lane; Exe = $Exe; Arguments = $Arguments; RunDir = $run; ProbeTools = $ProbeTools
        TimeoutSec = $TimeoutSec; AllowChild = @('conhost.exe'); WorkingDirectory = $Fixture
    }
    if (-not $Repo) { $Repo = $Fixture }
    if ($ApplyMarker) { $parameters['ApplyMarkerAsSystemConfig'] = $true }
    if ($App) { $parameters['Trace'] = $true; $parameters['Scenario'] = 'cold-launch'; $parameters['Repo'] = $Repo; $parameters['PrivateDesktop'] = $true; $parameters['WorkingDirectory'] = $Repo }
    $r = Invoke-GateLane @parameters
    $stdout = if (Test-Path $r.StdoutPath) { "$(Get-Content -Raw -LiteralPath $r.StdoutPath)".Trim() } else { '' }
    $facts = $null
    $analysis = $null
    if ($App) {
        $expectation = if ($MarkerExpectation) { Read-FixtureExpectation $Repo } else { $null }
        $analysis = Test-StartupTrace -Events (Read-Trace $r.TracePath) -Expectation $expectation
        $facts = $analysis.Facts
    }
    $verdict = & $Check $r $stdout $facts $analysis
    $ok = [bool]$verdict.Ok
    if (-not $ok) { $script:allOk = $false }
    $row = [pscustomobject]@{
        id = $Id; control = $Title; lane = $Lane
        job = "procs=$($r.ProcessesCreated) children=$($r.Children - $r.AllowedChildren) (console hosts ignored) git=$($r.GitLike) other=$($r.OtherChildren)"
        tripwire = $r.TripwireHits
        program = $(if ($App) { "trace window=$($facts.window) usable=$($facts.usable) end=$($facts.end)" } else { ($stdout -replace '\s+', ' ') })
        expected = $Expect
        result = $(if ($ok) { 'OK' } else { 'UNEXPECTED' })
        why = $verdict.Why
        caughtBy = $WhatCatchesIt
        exit = $r.RootExitCode
    }
    $table.Add($row)
    Write-Host ("[{0}] {1,-2} {2}  lane={3}  {4}  tripwire={5}  -> {6}" -f $row.result, $Id, $Title, $Lane, $row.job, $row.tripwire, $row.why)
    $r
}

# A: the baseline application.
$null = Invoke-Control -Id A1 -Title 'baseline app launches Git' -Lane real -Exe $App -Arguments ('"' + $Fixture + '"') -App `
    -Expect 'job sees Git processes' -WhatCatchesIt 'job (image and command line)' -Check {
        param($r, $out, $facts)
        $ok = $r.GitLike -gt 0
        [pscustomobject]@{ Ok = $ok; Why = "job saw $($r.GitLike) Git process(es)" }
    }
$a2 = Invoke-Control -Id A2 -Title 'baseline app, tripwire on PATH' -Lane tripwire -Exe $App -Arguments ('"' + $Fixture + '"') -App `
    -Expect 'job sees Git AND the tripwire logs the same number' -WhatCatchesIt 'job and tripwire log' -Check {
        param($r, $out, $facts)
        $tripwireImages = @($r.Records | Where-Object { -not $_.IsRoot -and $_.Image -match '\\fakegit\\' }).Count
        $ok = ($r.GitLike -gt 0) -and ($r.TripwireHits -gt 0) -and ($tripwireImages -eq $r.TripwireHits)
        [pscustomobject]@{ Ok = $ok; Why = "job: $($r.GitLike) Git-like, of which $tripwireImages tripwire images; tripwire log: $($r.TripwireHits) lines" }
    }
$null = Invoke-Control -Id A3 -Title 'baseline app, Git absent (failed launches)' -Lane absent -Exe $App -Arguments ('"' + $Fixture + '"') -App `
    -Expect 'job sees no Git: the launches fail before a process exists' -WhatCatchesIt 'NOT the job: the tripwire log of the Git-present run (A2) and the in-app attempt counter' -Check {
        param($r, $out, $facts)
        $ok = ($r.GitLike -eq 0) -and ($r.TripwireHits -eq 0)
        [pscustomobject]@{ Ok = $ok; Why = "job and tripwire saw nothing ($($r.GitLike), $($r.TripwireHits)); the app's own result: usable=$($facts.usable) end=$($facts.end) exit=$($r.RootExitCode)" }
    }

# A4: the marker detector itself. Real Git is told to use the fake system configuration; the marker fixture must then be
# reported clean, which is what the gate treats as "a system configuration was applied".
if ($MarkerFixture) {
    $marker = (Resolve-Path -LiteralPath $MarkerFixture).Path
    $null = Invoke-Control -Id A4 -Title 'marker: baseline applies the fake system config' -Lane real -Exe $App -Arguments ('"' + $marker + '"') -App `
        -Repo $marker -ApplyMarker -MarkerExpectation -Expect 'the marker fired: the traced change count is one lower than the fixture has (count fixture) or the trace says "no changes" (marker-untracked fixture)' `
        -WhatCatchesIt 'traced change count or trace note (marker check in run-gate.ps1)' -Check {
            param($r, $out, $facts, $analysis)
            $fired = @($analysis.Reasons | Where-Object { $_ -like 'marker:*' -and $_ -like '*change(s)*' }).Count -gt 0
            $ok = $fired -or ($null -eq $facts.changeCount -and [bool]$facts.noChangesNote)
            [pscustomobject]@{ Ok = $ok; Why = "count = $($facts.changeCount), marker reason raised = $fired, clean reported = $($facts.noChangesNote) (system config applied through GIT_CONFIG_SYSTEM)" }
        }
    # A5: the negative control. The same fixture and Git, no fake configuration: the checkout is dirty, the trace
    # says so, and the marker rules of the gate raise nothing (the run passes the marker check; it still launches Git).
    $null = Invoke-Control -Id A5 -Title 'marker: no fake config, the marker check passes' -Lane real -Exe $App -Arguments ('"' + $marker + '"') -App `
        -Repo $marker -MarkerExpectation -Expect 'dirty checkout reported and no marker reason (a run that passes the marker rules)' `
        -WhatCatchesIt 'nothing: this is the passing run that makes A4 meaningful' -Check {
            param($r, $out, $facts, $analysis)
            $markerReasons = @($analysis.Reasons | Where-Object { $_ -like 'marker*' -or $_ -like 'trace: the checkout was reported clean*' })
            [pscustomobject]@{ Ok = (-not $facts.noChangesNote) -and ($markerReasons.Count -eq 0) -and $facts.first; Why = "count = $($facts.changeCount), clean reported = $($facts.noChangesNote), first diff = $($facts.first), marker reasons = $($markerReasons.Count)" }
        }
} else {
    Write-Host 'A4/A5 (marker detector controls) skipped: pass -MarkerFixture <dir made by new-fixture.ps1 -Kind marker (or marker-untracked)>.'
}

# A7: libgit2's own guess of the system folder. config_probe (libgit2 only, starts no process) reads the marker key of the
# marker fixture's configuration: with the fake Git first on PATH, libgit2 finds git.exe there, trims \cmd, reads the fake
# <root>\etc\gitconfig, and returns the marker value; with Git absent from PATH it does not. This proves the marker
# detector sees that route (the one the baseline and a candidate share), not only the Git command line (A4).
if ($ConfigProbe) {
    $probe = (Resolve-Path -LiteralPath $ConfigProbe).Path
    Copy-Item $probe (Join-Path $toolsCopy 'config_probe.exe') -Force
    $probe = Join-Path $toolsCopy 'config_probe.exe'
    $probeRepo = if ($MarkerFixture) { $marker } else { $Fixture }
    $null = Invoke-Control -Id A7 -Title 'libgit2 PATH guess: fake Git first on PATH' -Lane tripwire -Exe $probe -Arguments ('"' + $probeRepo + '" sgdgate.marker') `
        -Expect 'prints the marker value: libgit2 read the fake system configuration through git.exe on PATH; no process started' -WhatCatchesIt 'the marker (config value, and in the gate the change count)' -Check {
            param($r, $out, $facts)
            $ok = ($out -match 'fake-system-config-was-read') -and (($r.Children - $r.AllowedChildren) -eq 0) -and ($r.TripwireHits -eq 0)
            [pscustomobject]@{ Ok = $ok; Why = "libgit2 answered '$out'; children=$($r.Children - $r.AllowedChildren) tripwire=$($r.TripwireHits)" }
        }
    $null = Invoke-Control -Id A8 -Title 'libgit2 PATH guess: Git absent from PATH' -Lane absent -Exe $probe -Arguments ('"' + $probeRepo + '" sgdgate.marker') `
        -Expect 'prints none: without a git.exe on PATH libgit2 finds no fake system configuration (the machine''s real Git has no marker key)' -WhatCatchesIt 'nothing to catch (negative control of A7)' -Check {
            param($r, $out, $facts)
            [pscustomobject]@{ Ok = ($out -eq 'none'); Why = "libgit2 answered '$out'" }
        }
} else {
    Write-Host 'A7/A8 (libgit2 PATH-guess controls) skipped: pass -ConfigProbe <config_probe.exe built from crates/sgd_core/examples>.'
}

# A6: the seeded lane. The seeds (GitPath in settings.json, SIMPLE_GIT_DESKTOP_GIT, locations cache, ProgramData) are only
# useful if the app reads them. Measured on the baseline: its start-up finds Git through PATH only (Git::find); a saved GitPath is
# read and kept (settings.json is rewritten with it) but is used for credential and SSH tool lookups, not to start. So with no
# Git on PATH the baseline starts nothing: the control records that fact (job and tripwire see nothing, settings.json still
# carries the seed) instead of pretending the seed launches Git. A candidate that starts to read a Git from those seeds is caught
# in this lane by the tripwire.
$null = Invoke-Control -Id A6 -Title 'baseline app, seeded lane: no Git on PATH, seeds in settings and environment' -Lane seeded -Exe $App -Arguments ('"' + $Fixture + '"') -App `
    -Expect 'baseline start-up ignores the seeds (job and tripwire see nothing); the seeded GitPath survives in the private settings.json, so the app did read the file' -WhatCatchesIt 'job and tripwire log (a candidate that follows a seed)' -Check {
        param($r, $out, $facts)
        $settingsPath = Join-Path $r.RunDir 'settings.json'
        $kept = (Test-Path $settingsPath) -and ((Get-Content -Raw -LiteralPath $settingsPath) -match 'fakegit')
        $ok = ($r.GitLike -eq 0) -and ($r.TripwireHits -eq 0) -and $kept
        [pscustomobject]@{ Ok = $ok; Why = "job: $($r.GitLike) Git-like; tripwire: $($r.TripwireHits) line(s); settings.json keeps the seeded GitPath: $kept (baseline start-up uses PATH only)" }
    }

# B: grandchild and direct launches.
$null = Invoke-Control -Id B1 -Title 'program starts cmd.exe, which runs git' -Lane tripwire -Exe $chain -Arguments 'cmd status --short' `
    -Expect 'job sees cmd.exe and git.exe; the tripwire parent PID is the cmd.exe PID' -WhatCatchesIt 'job and tripwire log' -Check {
        param($r, $out, $facts)
        $cmd = @($r.Records | Where-Object { -not $_.IsRoot -and $_.Image -and [IO.Path]::GetFileName($_.Image) -ieq 'cmd.exe' })
        # cmd.exe's own command line names git (Test-GitLike counts it too); the Git process is the one whose image is git.exe
        $git = @($r.Records | Where-Object { -not $_.IsRoot -and $_.Image -and [IO.Path]::GetFileName($_.Image) -ieq 'git.exe' })
        $hit = @($r.Tripwire)
        $parentIsCmd = ($cmd.Count -gt 0) -and ($hit.Count -gt 0) -and (@($cmd | Where-Object { "$($_.Pid)" -eq "$($hit[0].ppid)" }).Count -eq 1)
        $gitParentIsCmd = ($cmd.Count -gt 0) -and ($git.Count -gt 0) -and (@($cmd | Where-Object { $_.Pid -eq $git[0].ParentPid }).Count -eq 1)
        $ok = $parentIsCmd -and $gitParentIsCmd -and ($hit.Count -eq 1) -and ($r.GitLike -ge 2)
        [pscustomobject]@{ Ok = $ok; Why = "cmd.exe=$($cmd.Count) git=$($git.Count) tripwire lines=$($hit.Count) tripwire ppid is cmd.exe: $parentIsCmd; job parent of git is cmd.exe: $gitParentIsCmd" }
    }
$null = Invoke-Control -Id B2 -Title 'program starts git directly' -Lane tripwire -Exe $chain -Arguments 'direct --version' `
    -Expect 'job sees git.exe as a direct child; tripwire logs one line' -WhatCatchesIt 'job and tripwire log' -Check {
        param($r, $out, $facts)
        $git = @($r.Records | Where-Object { -not $_.IsRoot -and (Test-GitLike $_) })
        $ok = ($git.Count -eq 1) -and ($r.TripwireHits -eq 1) -and ($git[0].ParentPid -eq @($r.Records | Where-Object IsRoot)[0].Pid)
        [pscustomobject]@{ Ok = $ok; Why = "git processes=$($git.Count) tripwire lines=$($r.TripwireHits)" }
    }

# C: failed launches: the job object cannot see them.
$null = Invoke-Control -Id C1 -Title 'program tries to start git, none exists' -Lane absent -Exe $chain -Arguments 'attempt --version' `
    -Expect 'spawn fails; job sees no child; tripwire silent (the blind spot)' -WhatCatchesIt 'NOT the job. The program itself reports it; in the app, lane A''s attempt counter; in a Git-present run, the tripwire log' -Check {
        param($r, $out, $facts)
        $ok = (($r.Children - $r.AllowedChildren) -eq 0) -and ($r.TripwireHits -eq 0) -and ($out -match 'spawn failed as expected')
        [pscustomobject]@{ Ok = $ok; Why = "children=$($r.Children - $r.AllowedChildren) (console hosts ignored) tripwire=$($r.TripwireHits); program said: $out" }
    }
$null = Invoke-Control -Id C2 -Title 'program tries git directly, none exists' -Lane absent -Exe $chain -Arguments 'direct --version' `
    -Expect 'could not start (exit 3); job sees no child' -WhatCatchesIt 'NOT the job: the exit code and message of the program' -Check {
        param($r, $out, $facts)
        $ok = (($r.Children - $r.AllowedChildren) -eq 0) -and ($r.RootExitCode -eq 3)
        [pscustomobject]@{ Ok = $ok; Why = "children=$($r.Children - $r.AllowedChildren) (console hosts ignored) exit=$($r.RootExitCode); program said: $out" }
    }

# D: negative controls.
$null = Invoke-Control -Id D1 -Title 'program starts nothing (tripwire on PATH)' -Lane tripwire -Exe $noop -Arguments '' `
    -Expect 'zero children, zero tripwire lines' -WhatCatchesIt 'nothing to catch' -Check {
        param($r, $out, $facts)
        $ok = (($r.Children - $r.AllowedChildren) -eq 0) -and ($r.TripwireHits -eq 0) -and (($r.Children - $r.AllowedChildren) -eq 0)
        [pscustomobject]@{ Ok = $ok; Why = "processes=$($r.ProcessesCreated) children=$($r.Children - $r.AllowedChildren) (console hosts ignored) tripwire=$($r.TripwireHits)" }
    }
$null = Invoke-Control -Id D2 -Title 'program starts nothing (Git absent)' -Lane absent -Exe $noop -Arguments '' `
    -Expect 'zero children' -WhatCatchesIt 'nothing to catch' -Check {
        param($r, $out, $facts)
        $ok = (($r.Children - $r.AllowedChildren) -eq 0) -and ($r.TripwireHits -eq 0)
        [pscustomobject]@{ Ok = $ok; Why = "processes=$($r.ProcessesCreated) children=$($r.Children - $r.AllowedChildren) (console hosts ignored)" }
    }

# E: a child that is not Git.
$null = Invoke-Control -Id E1 -Title 'program starts a short-lived non-Git child' -Lane tripwire -Exe $chain -Arguments 'quick' `
    -Expect 'job sees cmd.exe as an other child (gate would FAIL it), tripwire silent' -WhatCatchesIt 'job' -Check {
        param($r, $out, $facts)
        $ok = ($r.GitLike -eq 0) -and ($r.OtherChildren -ge 1) -and ($r.TripwireHits -eq 0)
        [pscustomobject]@{ Ok = $ok; Why = "git=$($r.GitLike) other=$($r.OtherChildren) tripwire=$($r.TripwireHits)" }
    }

# T: the trace analysis on synthetic traces (no process).
function Add-TraceControl {
    param([string] $Id, [string] $Title, $Events, $Expectation, [double] $MinIdle, [scriptblock] $Check, [string] $Expect)
    $analysis = Test-StartupTrace -Events $Events -Expectation $Expectation -MinIdleSec $MinIdle
    $verdict = & $Check $analysis
    if (-not $verdict.Ok) { $script:allOk = $false }
    $row = [pscustomobject]@{
        id = $Id; control = $Title; lane = 'none'; job = 'no process'; tripwire = 0; program = "reasons: $(@($analysis.Reasons) -join ' | ')"
        expected = $Expect; result = $(if ($verdict.Ok) { 'OK' } else { 'UNEXPECTED' }); why = $verdict.Why; caughtBy = 'Test-StartupTrace'; exit = 0
    }
    $table.Add($row)
    Write-Host ("[{0}] {1,-2} {2}  -> {3}" -f $row.result, $Id, $Title, $row.why)
}
function New-SyntheticTrace([int] $Changes, [double] $UpSeconds, [switch] $NoCount) {
    $t0 = 1700000000000.0
    $events = @(
        [pscustomobject]@{ ev = 'launch'; utc = $t0 }, [pscustomobject]@{ ev = 'window'; utc = $t0 + 200 },
        [pscustomobject]@{ ev = 'usable'; utc = $t0 + 400 }
    )
    if (-not $NoCount) { $events += [pscustomobject]@{ ev = 'changes'; utc = $t0 + 410; count = $Changes } }
    $events += [pscustomobject]@{ ev = 'first'; utc = $t0 + 500; id = 'startup' }, [pscustomobject]@{ ev = 'done'; utc = $t0 + 600; id = 'startup' },
        [pscustomobject]@{ ev = 'end'; utc = $t0 + 400 + $UpSeconds * 1000; exit = 0 }
    $events
}
$markerExpectation = [pscustomobject]@{ kind = 'marker'; expectChanges = $true; expectChangeCount = 2; countRequired = $true }
Add-TraceControl -Id T1 -Title 'count as expected passes' -Events (New-SyntheticTrace 2 1) -Expectation $markerExpectation -MinIdle 0 -Expect 'no reasons' `
    -Check { param($a) [pscustomobject]@{ Ok = ($a.Reasons.Count -eq 0); Why = "reasons=$($a.Reasons.Count)" } }
Add-TraceControl -Id T2 -Title 'count too low: the marker fired' -Events (New-SyntheticTrace 1 1) -Expectation $markerExpectation -MinIdle 0 -Expect 'one marker reason' `
    -Check { param($a) [pscustomobject]@{ Ok = (@($a.Reasons | Where-Object { $_ -like 'marker:*1 change*' }).Count -eq 1); Why = "reasons=$(@($a.Reasons) -join ' | ')" } }
Add-TraceControl -Id T3 -Title 'no count on a count-required fixture fails' -Events (New-SyntheticTrace 0 1 -NoCount) -Expectation $markerExpectation -MinIdle 0 -Expect 'a reason: the marker cannot be checked' `
    -Check { param($a) [pscustomobject]@{ Ok = (@($a.Reasons | Where-Object { $_ -like '*cannot be checked*' }).Count -eq 1); Why = "reasons=$(@($a.Reasons) -join ' | ')" } }
Add-TraceControl -Id T4 -Title 'idle too short fails' -Events (New-SyntheticTrace 2 3) -Expectation $markerExpectation -MinIdle 10 -Expect 'an idle reason' `
    -Check { param($a) [pscustomobject]@{ Ok = (@($a.Reasons | Where-Object { $_ -like 'idle:*' }).Count -eq 1); Why = "reasons=$(@($a.Reasons) -join ' | ')" } }
Add-TraceControl -Id T5 -Title 'idle long enough passes' -Events (New-SyntheticTrace 2 12) -Expectation $markerExpectation -MinIdle 10 -Expect 'no reasons' `
    -Check { param($a) [pscustomobject]@{ Ok = ($a.Reasons.Count -eq 0); Why = "reasons=$($a.Reasons.Count)" } }

# The marker control: the fake system gitconfig must NOT be read by a program that does not use it, and the real
# check (Test-StartupTrace) must see it when it is. Here: only record that the layout exists and what it contains.
$fakeConfig = Join-Path $root 'A2\fakegit\etc\gitconfig'
$markerNote = if (Test-Path $fakeConfig) { "fake system config present: $fakeConfig" } else { 'fake system config missing' }

Write-Host ''
$table | Format-Table id, result, lane, job, tripwire, expected -AutoSize -Wrap | Out-String -Width 220 | Write-Host
Write-Host $markerNote
$verdict = if ($allOk) { 'CONTROLS PASS' } else { 'CONTROLS FAIL' }
Write-Host $verdict
$table | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $root 'controls.json') -Encoding utf8
$lines = [System.Collections.Generic.List[string]]::new()
foreach ($row in $table) {
    $lines.Add("$($row.id)  $($row.result)  $($row.control)  [lane $($row.lane)]")
    $lines.Add("    job:      $($row.job)")
    $lines.Add("    tripwire: $($row.tripwire) line(s)")
    $lines.Add("    program:  $($row.program)")
    $lines.Add("    expected: $($row.expected)")
    $lines.Add("    observed: $($row.why)")
    $lines.Add("    caught by: $($row.caughtBy)")
}
$lines.Add($verdict)
$lines | Set-Content -LiteralPath (Join-Path $root 'controls.txt') -Encoding utf8
exit $(if ($allOk) { 0 } else { 1 })
