# Use a fresh hosted machine. Never run this script in a maintainer's GitHub Desktop profile.
param([Parameter(Mandatory)][ValidateSet('medium', 'changes', 'large', 'release')][string]$Tier)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or !$IsWindows) {
    throw 'This comparison needs a disposable Windows hosted runner.'
}

$root = Join-Path $env:RUNNER_TEMP 'trials'
New-Item -ItemType Directory -Path $root | Out-Null
function Get-VerifiedApp([string]$url, [string]$sha, [string]$name, [string]$filename) {
    $package = Join-Path $root "$name.zip"
    Invoke-WebRequest -Uri $url -OutFile $package -MaximumRetryCount 2
    if ((Get-FileHash -LiteralPath $package).Hash -ne $sha) { throw "Invalid digest for $name" }
    $folder = Join-Path $root $name
    Expand-Archive -LiteralPath $package -DestinationPath $folder
    $apps = @(Get-ChildItem -LiteralPath $folder -Filter $filename -Recurse -File)
    if ($apps.Count -ne 1) { throw "Expected one executable for $name" }
    (Get-FileHash -LiteralPath $apps[0].FullName).Hash
    [IO.File]::WriteAllText((Join-Path $root "$name.txt"), $apps[0].FullName)
}

$base = 'https://github.com/vladimirmoushkov/simple-git-desktop/releases/download'
Get-VerifiedApp "$base/v1.0.0-rc.1/SimpleGitDesktop-1.0.0-rc.1-win-x64.zip" 'ff2ae8fc0ce84774d945564ff3538c57a55803cb1f2135a651abe08ae9b4b9cd' 'rc1' 'SimpleGitDesktop.exe'
Get-VerifiedApp "$base/v0.34.3/SimpleGitDesktop-0.34.3-win-x64.zip" '5ce5bacc5bbf03aec553d7d8d02e3ba5ca15104e756c7fd22e992c64cfb2d0b8' 'stable' 'SimpleGitDesktop.exe'
if ($Tier -eq 'release') { return }
Get-VerifiedApp 'https://github.com/desktop/desktop/releases/download/release-3.7.1/GitHubDesktop-3.7.1-x64-full.nupkg' '5efba3020f8866df9acda3cca6386914d9a970c72ad063a794836e6ed89c251a' 'gh' 'GitHubDesktop.exe'

$fixture = Join-Path $root 'fixture'
if ($Tier -eq 'changes') {
    python -I tools/gpui/new_changes_fixture.py $fixture
} else {
    & "$env:RUNNER_TEMP/bench/simplegit-bench.exe" fixture --tier $Tier --out $fixture
}
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Get-CimInstance Win32_Processor | Select-Object Name, NumberOfLogicalProcessors
git --version
