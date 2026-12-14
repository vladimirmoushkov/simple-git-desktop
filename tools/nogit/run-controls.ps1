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
    A4  baseline app, real Git, fake system config  expect: trace says clean (proves the marker detector; needs -MarkerFixture)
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
    [string] $ProbeTools = 'C:\dev\simple-git-desktop\artifacts\nogit\proof\probe-tools',
    [string] $OutDir = 'C:\dev\simple-git-desktop\artifacts\nogit\proof\gate',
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
          [switch] $App, [string] $WhatCatchesIt, [string] $Repo, [switch] $ApplyMarker)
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
    if ($App) { $facts = (Test-StartupTrace -Events (Read-Trace $r.TracePath) -Expectation $null).Facts }
    $verdict = & $Check $r $stdout $facts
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
        -Repo $marker -ApplyMarker -Expect 'trace reports "no changes" (the marker fired); the control proves the detector' `
        -WhatCatchesIt 'trace note (marker check in run-gate.ps1)' -Check {
            param($r, $out, $facts)
            [pscustomobject]@{ Ok = [bool]$facts.noChangesNote; Why = "clean reported = $($facts.noChangesNote) (system config applied through GIT_CONFIG_SYSTEM)" }
        }
} else {
    Write-Host 'A4 (marker detector control) skipped: pass -MarkerFixture <dir made by new-fixture.ps1 -Kind marker>.'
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
