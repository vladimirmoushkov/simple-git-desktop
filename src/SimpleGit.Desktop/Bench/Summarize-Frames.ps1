<#
.SYNOPSIS
  Summarizes the prototype's scroll frame statistics, document size, stalls and memory across simplegit-bench runs.
.EXAMPLE
  ./Summarize-Frames.ps1 artifacts/prototype/runs/final-win/large-diff-scroll
#>
param([Parameter(Mandatory)] [string] $Dir)

function Rank([double[]] $values, [double] $percent) {
    $sorted = $values | Sort-Object
    $rank = [math]::Ceiling($percent / 100 * $sorted.Count)
    return $sorted[[math]::Max(0, $rank - 1)]
}

$traces = Get-ChildItem $Dir -Recurse -Filter 'trace.jsonl'
if (-not $traces) { $traces = Get-ChildItem $Dir -Filter '*.jsonl' | Where-Object Name -notlike '*warmup*' }
$events = foreach ($trace in $traces) {
    Get-Content $trace.FullName | ForEach-Object { $_ | ConvertFrom-Json } | ForEach-Object { $_ | Add-Member -Force -NotePropertyName _trace -NotePropertyValue $trace.FullName -PassThru }
}
Write-Output "runs: $($traces.Count)"

Write-Output "`n| Phase | runs | frames/run | median of medians (ms) | median of p95 | worst p95 | worst frame | stalls during phase |"
Write-Output '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |'
foreach ($group in ($events | Where-Object ev -eq 'frame' | Group-Object phase)) {
    $items = $group.Group
    $stalls = ($items | Where-Object { $null -ne $_.stalls } | Measure-Object stalls -Sum).Sum
    Write-Output ("| {0} | {1} | {2:N0} | {3:N1} | {4:N1} | {5:N1} | {6:N1} | {7} |" -f $group.Name, $items.Count,
        (Rank @($items | ForEach-Object { $_.count }) 50), (Rank ($items.median) 50), (Rank ($items.p95) 50), ($items.p95 | Measure-Object -Maximum).Maximum,
        ($items.max | Measure-Object -Maximum).Maximum, $(if ($null -eq $stalls) { '' } else { $stalls }))
    $latency = $items | Where-Object { $null -ne $_.inputToPresentP95 }
    if ($latency) {
        Write-Output ("|  input→presented ({0}) | {1} | | {2:N1} | {3:N1} | {4:N1} | {5:N1} | |" -f $group.Name, @($latency).Count,
            (Rank ($latency.inputToPresentMedian) 50), (Rank ($latency.inputToPresentP95) 50),
            ($latency.inputToPresentP95 | Measure-Object -Maximum).Maximum, ($latency.inputToPresentMax | Measure-Object -Maximum).Maximum)
    }
}

$documents = $events | Where-Object ev -eq 'document'
if ($documents) {
    $d = $documents[0]
    Write-Output ("`nDocument: {0:N0} split rows, {1:N0} unified rows, +{2:N0} −{3:N0}; build median {4:N0} ms (n={5}); estimated {6} MB" -f $d.rows, $d.unifiedRows, $d.additions, $d.removals, (Rank ($documents.buildMs) 50), $documents.Count, $d.estimatedMb)
}

Write-Output "`n| Memory point | n | working set median / max (MB) | private median / max | managed median / max |"
Write-Output '| --- | ---: | ---: | ---: | ---: |'
foreach ($group in ($events | Where-Object ev -eq 'mem' | Group-Object phase)) {
    $g = $group.Group
    Write-Output ("| {0} | {1} | {2:N0} / {3:N0} | {4:N0} / {5:N0} | {6:N0} / {7:N0} |" -f $group.Name, $g.Count,
        (Rank ($g.workingSetMb) 50), ($g.workingSetMb | Measure-Object -Maximum).Maximum,
        (Rank ($g.privateMb) 50), ($g.privateMb | Measure-Object -Maximum).Maximum,
        (Rank ($g.managedMb) 50), ($g.managedMb | Measure-Object -Maximum).Maximum)
}

$slow = $events | Where-Object ev -eq 'slow-render'
if ($slow) { Write-Output ("`nDiff render passes over 16 ms: {0} across all runs; median {1:N1} ms, worst {2:N1} ms" -f $slow.Count, (Rank ($slow.ms) 50), ($slow.ms | Measure-Object -Maximum).Maximum) }
$stalls = $events | Where-Object ev -eq 'stall'
if ($stalls) { Write-Output ("UI stalls over 50 ms: {0} across all runs; median {1:N0} ms, worst {2:N0} ms" -f $stalls.Count, (Rank ($stalls.ms) 50), ($stalls.ms | Measure-Object -Maximum).Maximum) }

# Milestones measured to the batch "processed" point (render thread picked up the committed frame).
$actions = @{}
foreach ($e in ($events | Where-Object ev -eq 'action')) { $actions["$($e._trace)|$($e.id)"] = $e }
$processed = foreach ($e in ($events | Where-Object { $_.ev -in 'ack', 'first', 'done' -and $null -ne $_.processedUtc })) {
    $key = "$($e._trace)|$($e.id)"
    if ($actions.ContainsKey($key)) {
        [pscustomobject]@{ Name = "$($actions[$key].name).$($e.ev)"; Processed = $e.processedUtc - $actions[$key].utc; Rendered = $e.utc - $actions[$key].utc }
    }
}
if ($processed) {
    Write-Output "`n| Milestone | n | processed median | processed p95 | rendered median | rendered p95 |"
    Write-Output '| --- | ---: | ---: | ---: | ---: | ---: |'
    foreach ($group in ($processed | Group-Object Name | Sort-Object Name)) {
        $p = @($group.Group | ForEach-Object Processed); $r = @($group.Group | ForEach-Object Rendered)
        Write-Output ("| {0} | {1} | {2:N1} | {3:N1} | {4:N1} | {5:N1} |" -f $group.Name, $p.Count, (Rank $p 50), (Rank $p 95), (Rank $r 50), (Rank $r 95))
    }
}
