<#
.SYNOPSIS
  The G2 performance checkpoint (Windows): the built-in engine build against BUILD004, interleaved, medians and p90.

.DESCRIPTION
  Wraps the bench runner (`simplegit-bench`, tools/README.md) and the trace driver that both builds carry. Every series runs
  one discarded warm-up round, then -Rounds rounds in the order A B B A A B B A (A = BUILD004, B = the candidate) on the
  runner's private desktop, so nothing is shown on the screen. Every run is a fresh process with its own settings file.

  Series (what each measures, and the milestone it reads):
    open-3k           cold-launch, the `changes` fixture (about 3,000 files)   startup.usable (open to usable), startup.window
    status-5k         cold-launch, `medium` (5,000 tracked paths)              startup.usable = first status applied and input accepted
    status-100k       cold-launch, `large` (100,000 tracked paths)             startup.usable
    refresh-edit-5k   refresh (F5 x5), `medium`, ONE file edited after "usable"   first F5 = refresh after one edit; F5 2..5 = unchanged
    refresh-edit-100k the same on `large`
    diff-unstaged     select-file, `changes` (12 unstaged files of 30-200 changed lines)  changes.selectFile.first/.done (target < 50 ms)
    diff-staged       select-staged, `changes` (2 staged files)                changes.selectStaged.first/.done (target < 50 ms).
                      Only the candidate's driver has this scenario (crates/sgd_app/src/bench.rs, added for this checkpoint):
                      BUILD004 is not run on it.
    history-20k       history, `medium` (20,000 commits)                       history.enter.first (first commit row), .done
    history-1m        history, `large` (1,000,000 commits)                     history.enter.first, .done

  The refresh-edit series start a hidden helper process (lib/perf-edit-after-usable.ps1) that appends one line to one file of the
  fixture after each run's "usable" and puts the file back (bytes and modification time) after the run; the script checks the
  file's hash before and after. The first F5 of a run finds the edit (its `done` event says listsKept=false); a run whose first
  F5 did not see it is counted as invalid and left out. This is the only write to a fixture.

  The numbers are computed here from the runner's samples (`results.json`) and traces: median and p90 (nearest rank: the
  sorted sample at rank ceil(0.9 n); with 5 samples that is the maximum). Rounds below 5 are refused unless -DryRun.
  Nothing here runs Git. BUILD004 runs its own Git, as it does for a user.

  Data rules: only generated fixtures (`simplegit-bench fixture`, `artifacts\fixtures`; not created here), a private HOME with
  an empty global configuration, GIT_CONFIG_GLOBAL on it and GIT_CONFIG_NOSYSTEM=1 for both builds, a settings file per run,
  nothing outside -Out is written but the one fixture file above. A busy machine disturbs the numbers: the runner waits
  until the other load is below -MaxLoad percent (-MaxLoad 0 turns the wait off), and the report prints the share of runs it
  marked as disturbed.

.PARAMETER Candidate
  The built-in engine build (the executable of the build under test). Build it with `--release` for numbers that count.
.PARAMETER Baseline
  BUILD004. Default: artifacts\nogit\proof\baseline-bin\simple-git-desktop.exe (lane B's build of 5d1b7ff, version
  1.0.0-rc.1.build.4, dev-opt profile; build the candidate with the same profile, or both with --release).
.PARAMETER Rounds
  Measured runs per build and series (5 or more).
.PARAMETER Only
  Series names to run (comma separated); default all.
.PARAMETER DryRun
  One round, no waiting for a quiet machine, the report says the numbers do not count. Proves the script and the fixtures.

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/run-perf-checkpoint.ps1 -Candidate C:\x\release\simple-git-desktop.exe -Rounds 7
  pwsh -NoProfile -File tools/nogit/run-perf-checkpoint.ps1 -Candidate C:\x\simple-git-desktop.exe -DryRun -Only status-5k,diff-staged
#>
param(
    [Parameter(Mandatory)] [string] $Candidate,
    [string] $Artifacts = (Join-Path $PSScriptRoot '..\..\artifacts'),
    [string] $Baseline = '',
    [string] $Runner = '',
    [string] $Fixtures = '',
    [string] $Out = '',
    [int] $Rounds = 5,
    [string[]] $Only = @(),
    [int] $MaxLoad = 60,
    [int] $MaxWait = 900,
    [int] $TimeoutSec = 600,
    [switch] $DryRun
)
$ErrorActionPreference = 'Stop'
$Only = @($Only | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
if (-not $IsWindows) { throw 'The runner drives the app on a private Windows desktop: Windows only.' }
$Artifacts = [IO.Path]::GetFullPath($Artifacts)
if (-not $Baseline) { $Baseline = Join-Path $Artifacts 'nogit\proof\baseline-bin\simple-git-desktop.exe' }
if (-not $Runner) { $Runner = Join-Path $Artifacts 'build\bench\bin\SimpleGit.Bench\release\simplegit-bench.exe' }
if (-not $Fixtures) { $Fixtures = Join-Path $Artifacts 'fixtures' }
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
if (-not $Out) { $Out = Join-Path $Artifacts "nogit\perf\$stamp$(if ($DryRun) { '-dry' })" }
if ($DryRun) { $Rounds = 1; $MaxLoad = 0 }
if ($Rounds -lt 5 -and -not $DryRun) { throw 'Use at least 5 rounds (or -DryRun).' }
foreach ($path in $Candidate, $Baseline, $Runner) { if (-not (Test-Path -LiteralPath $path)) { throw "Not found: $path" } }
$Candidate = (Resolve-Path -LiteralPath $Candidate).Path
$Baseline = (Resolve-Path -LiteralPath $Baseline).Path
$Out = [IO.Path]::GetFullPath($Out)
if (Test-Path -LiteralPath $Out) { throw "$Out exists; refusing to reuse it." }

# ---------------------------------------------------------------------------------------------------- fixtures, space
$fixture = @{
    changes = Join-Path $Fixtures 'changes\repo'
    medium  = Join-Path $Fixtures 'medium\repo'
    large   = Join-Path $Fixtures 'large\repo'
}
$drive = Get-PSDrive -Name ([IO.Path]::GetPathRoot($Out).Substring(0, 1))
if ($drive.Free -lt 10GB) { throw ("Less than 10 GB free on {0}: ({1:N1} GB). Free space first." -f $drive.Name, ($drive.Free / 1GB)) }

$series = @(
    @{ Name = 'open-3k';           Scenario = 'cold-launch'; Fixture = 'changes'; Paired = $true;  Metrics = @(
        @('open to usable', 'startup.usable'), @('window shown', 'startup.window'), @('first diff done', 'startup.diffDone')) }
    @{ Name = 'status-5k';         Scenario = 'cold-launch'; Fixture = 'medium';  Paired = $true;  Metrics = @(
        @('first status (5,000 paths): usable', 'startup.usable'), @('first diff done', 'startup.diffDone')) }
    @{ Name = 'status-100k';       Scenario = 'cold-launch'; Fixture = 'large';   Paired = $true;  Metrics = @(
        @('first status (100,000 paths): usable', 'startup.usable'), @('first diff done', 'startup.diffDone')) }
    @{ Name = 'refresh-edit-5k';   Scenario = 'refresh';     Fixture = 'medium';  Paired = $true;  Set = 'repeat=5'; Edit = $true }
    @{ Name = 'refresh-edit-100k'; Scenario = 'refresh';     Fixture = 'large';   Paired = $true;  Set = 'repeat=5'; Edit = $true }
    @{ Name = 'diff-unstaged';     Scenario = 'select-file'; Fixture = 'changes'; Paired = $true;  Metrics = @(
        @('small diff, unstaged: first rows', 'changes.selectFile.first', 50), @('small diff, unstaged: done', 'changes.selectFile.done', 50),
        @('selection acknowledged', 'changes.selectFile.ack')) }
    @{ Name = 'diff-staged';       Scenario = 'select-staged'; Fixture = 'changes'; Paired = $false; Metrics = @(
        @('small diff, staged: first rows', 'changes.selectStaged.first', 50), @('small diff, staged: done', 'changes.selectStaged.done', 50),
        @('selection acknowledged', 'changes.selectStaged.ack')) }
    @{ Name = 'history-20k';       Scenario = 'history';     Fixture = 'medium';  Paired = $true;  Metrics = @(
        @('History, 20,000 commits: first commit row', 'history.enter.first'), @('History: first diff done', 'history.enter.done')) }
    @{ Name = 'history-1m';        Scenario = 'history';     Fixture = 'large';   Paired = $true;  Metrics = @(
        @('History, 1,000,000 commits: first commit row', 'history.enter.first'), @('History: first diff done', 'history.enter.done')) }
)
if ($Only.Count -gt 0) {
    $unknown = @($Only | Where-Object { $_ -notin $series.Name })
    if ($unknown) { throw "Unknown series: $($unknown -join ', '). Known: $($series.Name -join ', ')" }
    $series = @($series | Where-Object { $_.Name -in $Only })
}
foreach ($name in @($series.Fixture | Sort-Object -Unique)) {
    if (-not (Test-Path -LiteralPath (Join-Path $fixture[$name] '.git'))) {
        throw "Fixture '$name' is missing ($($fixture[$name])). Generate it first: simplegit-bench fixture --tier $(if ($name -eq 'changes') { '...(python -I tools/gpui/new_changes_fixture.py <parent>)' } else { $name + ' --out <folder>' }) (tools/README.md, Fixtures)."
    }
}

# ---------------------------------------------------------------------------------------------------- helpers
function Get-AppVersion([string] $Exe) {
    $file = Join-Path ([IO.Path]::GetTempPath()) ("sgd-perf-version-" + [guid]::NewGuid().ToString('N') + '.txt')
    try {
        $p = Start-Process -FilePath $Exe -ArgumentList '--version' -Wait -PassThru -NoNewWindow -RedirectStandardOutput $file
        (Get-Content -LiteralPath $file -ErrorAction SilentlyContinue | Select-Object -First 1)
    } finally { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
}
function Get-Median([double[]] $Values) {
    if ($Values.Count -eq 0) { return $null }
    $s = $Values | Sort-Object
    $n = $s.Count
    if ($n % 2 -eq 1) { $s[($n - 1) / 2] } else { ($s[$n / 2 - 1] + $s[$n / 2]) / 2 }
}
function Get-Percentile([double[]] $Values, [double] $P) {
    if ($Values.Count -eq 0) { return $null }
    $s = $Values | Sort-Object
    $rank = [Math]::Ceiling($P * $s.Count)
    $s[[Math]::Max(1, $rank) - 1]
}
function Get-Samples($Results, [string] $Milestone) {
    $m = @($Results.milestones | Where-Object { $_.name -eq $Milestone })
    if ($m.Count -eq 0) { return @() }
    @($m[0].samples | ForEach-Object { [double]$_[1] })
}
function Hide-User([string] $Text) {
    # the account name never goes into a report: the profile folder is written as %USERPROFILE%
    $Text.Replace($env:USERPROFILE, '%USERPROFILE%').Replace($env:USERPROFILE.Replace('\', '\\'), '%USERPROFILE%')
}
function Format-Ms($Value) { if ($null -eq $Value) { 'n/a' } elseif ($Value -ge 1000) { '{0:N0}' -f $Value } elseif ($Value -ge 100) { '{0:N0}' -f $Value } else { '{0:N1}' -f $Value } }
function Format-Ratio($B, $A) { if ($null -eq $A -or $null -eq $B -or $A -le 0) { 'n/a' } else { '{0:N2}x' -f ($B / $A) } }
function Read-TraceFile([string] $Path) {
    @(Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue | Where-Object { $_.Trim() } | ForEach-Object { try { $_ | ConvertFrom-Json } catch { } })
}
function Get-RefreshSamples([string] $VariantDir) {
    # per run: the first F5 (after the edit) and the others, from the traces; listsKept=false says the edit was seen
    $after = [Collections.Generic.List[double]]::new(); $unchanged = [Collections.Generic.List[double]]::new()
    $ackAfter = [Collections.Generic.List[double]]::new(); $invalid = 0; $runs = 0
    foreach ($trace in Get-ChildItem -LiteralPath $VariantDir -Recurse -Filter trace.jsonl) {
        $events = Read-TraceFile $trace.FullName
        $actions = @($events | Where-Object { $_.ev -eq 'action' -and $_.name -eq 'refresh' } | Sort-Object { [int]$_.id })
        if ($actions.Count -eq 0) { continue }
        $runs++
        $first = $true
        foreach ($action in $actions) {
            $done = @($events | Where-Object { $_.ev -eq 'done' -and "$($_.id)" -eq "$($action.id)" } | Select-Object -First 1)
            if ($done.Count -eq 0) { if ($first) { $invalid++ }; $first = $false; continue }
            $ms = [double]$done[0].utc - [double]$action.utc
            if ($first) {
                if ($done[0].listsKept -eq $false) {
                    $after.Add($ms)
                    $ack = @($events | Where-Object { $_.ev -eq 'ack' -and "$($_.id)" -eq "$($action.id)" } | Select-Object -First 1)
                    if ($ack.Count) { $ackAfter.Add([double]$ack[0].utc - [double]$action.utc) }
                } else { $invalid++ }
            } else { $unchanged.Add($ms) }
            $first = $false
        }
    }
    [pscustomobject]@{ After = @($after); AckAfter = @($ackAfter); Unchanged = @($unchanged); Invalid = $invalid; Runs = $runs }
}

# ---------------------------------------------------------------------------------------------------- set up
New-Item -ItemType Directory -Force $Out | Out-Null
$homeDir = Join-Path $Out 'home'
New-Item -ItemType Directory -Force $homeDir | Out-Null
$globalConfig = Join-Path $homeDir 'gitconfig'
'' | Set-Content -LiteralPath $globalConfig -Encoding ascii
Copy-Item -LiteralPath $globalConfig -Destination (Join-Path $homeDir '.gitconfig')
$environment = @('--env', "HOME=$homeDir", '--env', "USERPROFILE=$homeDir", '--env', "GIT_CONFIG_GLOBAL=$globalConfig",
    '--env', 'GIT_CONFIG_NOSYSTEM=1', '--env', 'GIT_TERMINAL_PROMPT=0', '--env', 'SIMPLE_GIT_DESKTOP_COMPOSITION=redirection')

$versionB = Get-AppVersion $Candidate
$versionA = Get-AppVersion $Baseline
$hashA = (Get-FileHash -LiteralPath $Baseline -Algorithm SHA256).Hash
$hashB = (Get-FileHash -LiteralPath $Candidate -Algorithm SHA256).Hash
$disk = '{0:N0} GB free on {1}:' -f ($drive.Free / 1GB), $drive.Name
$lines = [Collections.Generic.List[string]]::new()
function Say([string] $Text) { Write-Host $Text; $lines.Add($Text) }
Say "# Performance checkpoint $(Get-Date -Format 'yyyy-MM-dd HH:mm')$(if ($DryRun) { ' (DRY RUN: the numbers do not count)' })"
Say ''
Say "- A, BUILD004: ``$(Split-Path $Baseline -Leaf)`` $versionA, sha256 $($hashA.Substring(0, 16))..."
Say "- B, candidate: ``$(Split-Path $Candidate -Leaf)`` $versionB, sha256 $($hashB.Substring(0, 16))..."
Say "- Rounds per build and series: $Rounds (+1 discarded warm-up), order A B B A A B B A; wait for other load below $(if ($MaxLoad) { "$MaxLoad %" } else { 'nothing (off)' }); $disk"
Say "- Output: $(Hide-User $Out)"
Say ''

$allResults = [ordered]@{}
$sections = [Collections.Generic.List[string]]::new()
$problems = [Collections.Generic.List[string]]::new()
$sidecar = $null
foreach ($s in $series) {
    $dir = Join-Path $Out $s.Name
    New-Item -ItemType Directory -Force $dir | Out-Null
    $repo = $fixture[$s.Fixture]
    $edit = $null; $beforeHash = $null; $stopFile = $null
    if ($s.Edit) {
        $edit = @(Get-ChildItem -LiteralPath (Join-Path $repo 'docs') -File -ErrorAction SilentlyContinue | Sort-Object Name | Select-Object -First 1)
        if ($edit.Count -eq 0) { $problems.Add("$($s.Name): no file under docs\ to edit; series skipped"); continue }
        $edit = $edit[0].FullName
        $beforeHash = (Get-FileHash -LiteralPath $edit -Algorithm SHA256).Hash
        $stopFile = Join-Path $dir 'stop-edit-helper'
        $helper = Join-Path $PSScriptRoot 'lib\perf-edit-after-usable.ps1'
        $sidecar = Start-Process -FilePath (Get-Process -Id $PID).Path -WindowStyle Hidden -PassThru -ArgumentList @(
            '-NoProfile', '-File', "`"$helper`"", '-Root', "`"$dir`"", '-File', "`"$edit`"", '-StopFile', "`"$stopFile`"", '-Log', "`"$(Join-Path $dir 'edit-helper.log')`"")
    }
    try {
        $common = @('--scenario', $s.Scenario, '--repo', $repo, '--timeout', $TimeoutSec) + $environment
        if ($MaxLoad -gt 0) { $common += @('--max-load', $MaxLoad, '--max-wait', $MaxWait) }
        if ($s.Set) { $common += @('--set', $s.Set) }
        $targets = if ($s.Paired) {
            @('--target', $Baseline, '--hook', 'none', '--label', 'build004', '--target-b', $Candidate, '--hook-b', 'none', '--label-b', 'candidate', '--abba')
        } else { @('--target', $Candidate, '--hook', 'none', '--label', 'candidate') }
        Say "running $($s.Name): $($s.Scenario) on $($s.Fixture) ..."
        # one discarded round: a freshly built or long-idle executable is scanned on its first start
        $warm = @('run') + $targets + $common + @('--runs', 1, '--out', "$dir-warmup")
        & $Runner @warm *> (Join-Path $Out "$($s.Name)-warmup.log")
        if ($LASTEXITCODE -ne 0) { $problems.Add("$($s.Name): the warm-up run exited with $LASTEXITCODE (see $($s.Name)-warmup.log)") }
        $measure = @('run') + $targets + $common + @('--runs', $Rounds, '--out', $dir)
        & $Runner @measure *> (Join-Path $Out "$($s.Name).log")
        if ($LASTEXITCODE -ne 0) { $problems.Add("$($s.Name): the runner exited with $LASTEXITCODE (see $($s.Name).log)") }
    } finally {
        if ($sidecar) {
            New-Item -ItemType File -Force $stopFile | Out-Null
            if (-not $sidecar.WaitForExit(15000)) { Stop-Process -Id $sidecar.Id -Force }   # our own helper, by its PID
            $sidecar = $null
            $afterHash = (Get-FileHash -LiteralPath $edit -Algorithm SHA256).Hash
            if ($afterHash -ne $beforeHash) { $problems.Add("$($s.Name): THE EDITED FIXTURE FILE WAS NOT RESTORED ($edit): restore it by hand") }
        }
    }

    # ---- read the results
    $rows = [Collections.Generic.List[object]]::new()
    $A = $null; $B = $null
    if ($s.Paired) {
        if (Test-Path (Join-Path $dir 'A\results.json')) { $A = Get-Content -Raw (Join-Path $dir 'A\results.json') | ConvertFrom-Json }
        if (Test-Path (Join-Path $dir 'B\results.json')) { $B = Get-Content -Raw (Join-Path $dir 'B\results.json') | ConvertFrom-Json }
    } elseif (Test-Path (Join-Path $dir 'results.json')) { $B = Get-Content -Raw (Join-Path $dir 'results.json') | ConvertFrom-Json }
    if (-not $B -or ($s.Paired -and -not $A)) { $problems.Add("$($s.Name): no results (see $($s.Name).log)"); continue }
    $note = foreach ($r in @($A, $B)) {
        if ($r) { "$($r.label): $($r.runs) runs, $($r.disturbedRuns) disturbed, other load median $($r.otherLoadPercent.median) %" }
    }
    if ($s.Edit) {
        $refA = Get-RefreshSamples (Join-Path $dir 'A'); $refB = Get-RefreshSamples (Join-Path $dir 'B')
        foreach ($pair in @(@('refresh after one edit (first F5): done', 'After'), @('refresh after one edit: first frame', 'AckAfter'), @('refresh, nothing changed (F5 2 to 5): done', 'Unchanged'))) {
            $rows.Add([pscustomobject]@{ Label = $pair[0]; A = @($refA.($pair[1])); B = @($refB.($pair[1])); Target = $null })
        }
        if ($refA.Invalid -or $refB.Invalid) { $problems.Add("$($s.Name): the first F5 did not see the edit in $($refA.Invalid) of $($refA.Runs) BUILD004 runs and $($refB.Invalid) of $($refB.Runs) candidate runs; those runs are left out") }
        $note += "valid first-F5 samples: A $(@($refA.After).Count), B $(@($refB.After).Count)"
    } else {
        foreach ($m in $s.Metrics) {
            $rows.Add([pscustomobject]@{
                Label = $m[0]; A = $(if ($A) { Get-Samples $A $m[1] } else { @() }); B = (Get-Samples $B $m[1]); Target = $(if ($m.Count -gt 2) { $m[2] } else { $null }) })
        }
    }
    $allResults[$s.Name] = $rows
    $table = [Collections.Generic.List[string]]::new()
    $table.Add("### $($s.Name): $($s.Scenario) on $($s.Fixture)")
    $table.Add('')
    $table.Add(($note | ForEach-Object { "- $_" }) -join "`n")
    $table.Add('')
    $table.Add('| Metric (ms) | A n | A median | A p90 | B n | B median | B p90 | B / A | target |')
    $table.Add('| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |')
    foreach ($row in $rows) {
        $mA = Get-Median $row.A; $mB = Get-Median $row.B
        $target = if ($row.Target) { if ($null -eq $mB) { "< $($row.Target) ms: no samples" } elseif ($mB -lt $row.Target) { "< $($row.Target) ms: met" } else { "< $($row.Target) ms: MISSED" } } else { '' }
        $table.Add("| $($row.Label) | $(@($row.A).Count) | $(Format-Ms $mA) | $(Format-Ms (Get-Percentile $row.A 0.9)) | $(@($row.B).Count) | $(Format-Ms $mB) | $(Format-Ms (Get-Percentile $row.B 0.9)) | $(Format-Ratio $mB $mA) | $target |")
    }
    if (-not $s.Paired) { $table.Add(''); $table.Add('(candidate only: BUILD004''s driver has no such scenario)') }
    $table.Add('')
    $sections.Add($table -join "`n")
    Say ($table -join "`n")
}

Say ''
if ($problems.Count) { Say '### Problems'; Say ''; foreach ($p in $problems) { Say "- $p" }; Say '' }
Say 'p90 is the nearest-rank value (the maximum below 10 samples). Medians of runs the runner marked disturbed are not clean: see the notes above.'
$report = Hide-User ($lines -join "`n")
$report | Set-Content -LiteralPath (Join-Path $Out 'perf-checkpoint.md') -Encoding utf8
$json = [ordered]@{
    dryRun = [bool]$DryRun; rounds = $Rounds; baseline = [ordered]@{ path = $Baseline; version = $versionA; sha256 = $hashA }
    candidate = [ordered]@{ path = $Candidate; version = $versionB; sha256 = $hashB }
    series = [ordered]@{}
}
foreach ($name in $allResults.Keys) {
    $json.series[$name] = @($allResults[$name] | ForEach-Object {
        [ordered]@{ metric = $_.Label; a = @($_.A); b = @($_.B); aMedian = Get-Median $_.A; aP90 = Get-Percentile $_.A 0.9; bMedian = Get-Median $_.B; bP90 = Get-Percentile $_.B 0.9; targetMs = $_.Target }
    })
}
Hide-User ($json | ConvertTo-Json -Depth 6) | Set-Content -LiteralPath (Join-Path $Out 'perf-checkpoint.json') -Encoding utf8
Write-Host "report: $(Join-Path $Out 'perf-checkpoint.md')"
exit $(if ($problems.Count) { 1 } else { 0 })
