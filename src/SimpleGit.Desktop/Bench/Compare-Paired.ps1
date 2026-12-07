<#
.SYNOPSIS
  Paired comparison of a simplegit-bench interleaved run (<dir>/A and <dir>/B).
.DESCRIPTION
  For each milestone both sides report, every round contributes one value per side (the median of that run's
  samples, since some actions repeat within a run). The headline is the median of the per-round differences
  B - A, because both sides of a round ran back to back under the same machine load. Also reports medians,
  best-of-n (the closest estimate of unloaded behaviour) and nearest-rank p95 (load-affected), plus the
  other-process CPU load of every run.
.EXAMPLE
  ./Compare-Paired.ps1 artifacts/prototype/runs/paired/history
#>
param([Parameter(Mandatory)] [string] $Dir, [string[]] $Only)

function Rank([double[]] $values, [double] $percent) {
    $sorted = @($values | Sort-Object)
    if ($sorted.Count -eq 0) { return $null }
    $rank = [math]::Ceiling($percent / 100 * $sorted.Count)
    return $sorted[[math]::Max(0, $rank - 1)]
}
function Load([string] $side) { Get-Content (Join-Path $Dir "$side/results.json") -Raw | ConvertFrom-Json -AsHashtable }
function PerRun($milestone) {
    $byRun = @{}
    foreach ($sample in $milestone['samples']) {
        $run = [int]$sample[0]
        if (-not $byRun.ContainsKey($run)) { $byRun[$run] = [System.Collections.Generic.List[double]]::new() }
        $byRun[$run].Add([double]$sample[1])
    }
    $result = @{}
    foreach ($run in $byRun.Keys) { $result[$run] = Rank $byRun[$run].ToArray() 50 }
    return $result
}

$a = Load 'A'; $b = Load 'B'
$labelA = $a['label']; $labelB = $b['label']
$scenario = $a['scenario']
$loadA = @($a['runsDetail'] | ForEach-Object { $_['otherLoadPercent'] })
$loadB = @($b['runsDetail'] | ForEach-Object { $_['otherLoadPercent'] })
Write-Output "## ${scenario}: $labelA (A) vs $labelB (B), $($a['runsDetail'].Count) interleaved rounds"
Write-Output ("Other-process CPU per run (% of all logical CPUs): A {0}; B {1}" -f ($loadA -join ', '), ($loadB -join ', '))
Write-Output ''
Write-Output "| Milestone | A median | B median | **median of per-round B−A** | rounds B faster | A best | B best | A p95* | B p95* | samples A/B |"
Write-Output '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |'
$milestonesA = @{}; foreach ($m in $a['milestones']) { $milestonesA[$m['name']] = $m }
foreach ($mb in $b['milestones']) {
    $name = $mb['name']
    if (-not $milestonesA.ContainsKey($name) -or ($Only -and ($Only | Where-Object { $name -like $_ }).Count -eq 0)) { continue }
    $ma = $milestonesA[$name]
    $runsA = PerRun $ma; $runsB = PerRun $mb
    $diffs = foreach ($run in $runsA.Keys) { if ($runsB.ContainsKey($run)) { $runsB[$run] - $runsA[$run] } }
    $diffs = @($diffs)
    if ($diffs.Count -eq 0) { continue }
    $faster = @($diffs | Where-Object { $_ -lt 0 }).Count
    Write-Output ("| {0} | {1:N1} | {2:N1} | **{3:+0.0;-0.0;0}** | {4}/{5} | {6:N1} | {7:N1} | {8:N1} | {9:N1} | {10}/{11} |" -f $name,
        $ma['median'], $mb['median'], (Rank $diffs 50), $faster, $diffs.Count, $ma['min'], $mb['min'], $ma['p95'], $mb['p95'], $ma['n'], $mb['n'])
}
Write-Output ''
Write-Output '*p95 is nearest-rank (the maximum for n < 20) and load-affected: every run had other-process CPU far above the 25 % "disturbed" threshold.'
