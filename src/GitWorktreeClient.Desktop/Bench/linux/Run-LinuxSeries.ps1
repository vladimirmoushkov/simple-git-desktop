<#
.SYNOPSIS
  Runs the prototype's bench scenarios 10x in the Linux container (Xvfb, software rendering) through gwc-bench.

.EXAMPLE
  # once: publish the app and gwc-bench for linux-x64, build the image
  dotnet publish src/GitWorktreeClient.Desktop -c Release -r linux-x64 --self-contained -p:PublishReadyToRun=true -o artifacts/prototype/linux-x64
  dotnet publish tools/GitWorktreeClient.Bench -c Release -r linux-x64 --self-contained -o artifacts/prototype/bench-linux
  Copy-Item src/GitWorktreeClient.Desktop/Bench/linux/run-xvfb.sh artifacts/prototype/linux-x64/
  docker build -t gwc-proto-linux -f src/GitWorktreeClient.Desktop/Bench/linux/Dockerfile artifacts/prototype/linux-x64
  ./src/GitWorktreeClient.Desktop/Bench/linux/Run-LinuxSeries.ps1 -Repo C:\dev\reference-repo -Fixture <large-fixture> -Out artifacts/prototype/runs/final-linux
#>
param(
    [Parameter(Mandatory)] [string] $Repo,
    [Parameter(Mandatory)] [string] $Fixture,
    [Parameter(Mandatory)] [string] $Out,
    [string] $Bench = 'artifacts/prototype/bench-linux',
    [int] $Runs = 10,
    [string[]] $Scenarios = @('cold-first-diff', 'history-enter-return', 'tab-switch', 'file-select', 'large-diff-scroll')
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null
$outPath = (Resolve-Path $Out).Path
$benchPath = (Resolve-Path $Bench).Path
$repoName = Split-Path $Repo -Leaf
$fixturePath = (Get-Item $Fixture).FullName
foreach ($scenario in $Scenarios) {
    $large = $scenario -eq 'large-diff-scroll'
    $checkout = if ($large) { '/work/large-fixture' } else { "/work/$repoName" }
    $extra = if ($large) { @('--set', 'file=big/Large.cs', '--set', 'long_file=long/minified.js') } else { @() }
    docker run --rm `
        -v "${Repo}:/in/${repoName}:ro" -v "${fixturePath}:/in/large-fixture:ro" `
        -v "${benchPath}:/bench:ro" -v "${outPath}:/out" -e GWC_RENDER=software `
        gwc-proto-linux bench --target /app/GitWorktreeClient.Desktop --hook /app/GitWorktreeClient.Desktop.dll `
        --scenario $scenario --repo $checkout --recent $checkout --runs $Runs --out "/tmp/results/$scenario" --timeout 300 `
        --label 'avalonia-linux-xvfb-software' @extra 2>&1 | Out-File (Join-Path $outPath "$scenario.log")
    Write-Host "$scenario finished"
}
