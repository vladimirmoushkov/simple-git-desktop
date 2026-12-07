#requires -Version 7.4
<#
.SYNOPSIS
  Runs scenario scripts, each in its own fresh QA container (removed afterwards), against one package.
  Writes <Out>/<scenario>-run<N>/ with the scenario's screenshots, results-*.txt and console.txt.
.EXAMPLE
  pwsh tools/qa/linux/run-round.ps1 -Package <tar.gz> -Out artifacts/qa/linux/r2 -Scenarios workflows,rules -Runs 2
#>
param(
    [Parameter(Mandatory)] [string] $Package,
    [Parameter(Mandatory)] [string] $Out,
    [string[]] $Scenarios = @('workflows', 'rules', 'shapes', 'shapes2', 'content:base', 'content-fonts:fonts', 'window', 'auth'),
    [int] $Runs = 2,
    [int] $TimeoutSeconds = 900
)
$ErrorActionPreference = 'Stop'
$Scenarios = @($Scenarios | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
New-Item -ItemType Directory -Force $Out | Out-Null
$summary = Join-Path $Out 'round-summary.txt'
foreach ($run in 1..$Runs) {
    foreach ($entry in $Scenarios) {
        # entry: <scenario>[:<arg>]; "content-fonts:fonts" runs scenario-content.sh fonts on the fonts image
        $name, $arg = $entry -split ':', 2
        $script = if ($name -like 'content*') { 'scenario-content.sh' } else { "scenario-$name.sh" }
        $image = if ($name -eq 'content-fonts') { 'simplegit-qa-linux:ubuntu-fonts' } else { 'simplegit-qa-linux:ubuntu' }
        $dir = Join-Path $Out "$name-run$run"
        $container = pwsh -NoProfile -File (Join-Path $PSScriptRoot 'run-container.ps1') -Image $image -Package $Package -Evidence $dir 2>&1 | Select-Object -Last 1
        if ($name -eq 'auth') { docker exec $container sh /qa/auth-sshd-root.sh | Out-Null }
        $clock = [Diagnostics.Stopwatch]::StartNew()
        docker exec -u qa $container bash -c "timeout $TimeoutSeconds bash /qa/$script $arg > /evidence/console.txt 2>&1; echo exit=`$? >> /evidence/console.txt"
        $lines = Get-Content (Join-Path $dir 'console.txt') | Where-Object { $_ -match '^(PASS|FAIL|NOTE)' }
        $pass = @($lines | Where-Object { $_ -like 'PASS*' }).Count; $fail = @($lines | Where-Object { $_ -like 'FAIL*' }).Count
        $exit = (Get-Content (Join-Path $dir 'console.txt') | Select-String '^exit=').Line
        "{0} run {1}: {2} passed, {3} failed, {4}, {5} s ({6})" -f $name, $run, $pass, $fail, $exit, [int]$clock.Elapsed.TotalSeconds, $container | Tee-Object -Append $summary
        $lines | Where-Object { $_ -like 'FAIL*' } | ForEach-Object { "    $_" } | Tee-Object -Append $summary
        docker rm -f $container | Out-Null
    }
}
