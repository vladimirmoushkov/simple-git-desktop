# Run in its own PowerShell process. The helper owns every child and launches them on a private desktop.
[CmdletBinding()]
param([string] $Exe = 'target/dev-opt/simple-git-desktop.exe')
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Windows only' }
$binary = (Resolve-Path -LiteralPath $Exe).ProviderPath
$work = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) "sgd-caption-$([guid]::NewGuid().ToString('N'))")
$fixture = Join-Path $work 'sample checkout'
$build = Join-Path $work 'build'
$env:GIT_CONFIG_GLOBAL = Join-Path $work 'gitconfig'
$env:GIT_CONFIG_NOSYSTEM = '1'
$env:GIT_TERMINAL_PROMPT = '0'
$env:SIMPLE_GIT_DESKTOP_SETTINGS_PATH = Join-Path $work 'settings.json'
$env:SGD_LOG = $work.FullName
$env:SIMPLE_GIT_DESKTOP_BENCH_SCENARIO = $null
$env:SIMPLE_GIT_DESKTOP_BENCH_TRACE = $null
[IO.File]::WriteAllText($env:GIT_CONFIG_GLOBAL, "[user]`n name = Test Author`n email = test@example.com`n")
[IO.File]::WriteAllText($env:SIMPLE_GIT_DESKTOP_SETTINGS_PATH, '{"CheckForUpdates":false}')
git init -q -b main $fixture
if ($LASTEXITCODE) { exit $LASTEXITCODE }
dotnet build (Join-Path $PSScriptRoot 'capture.cs') -c Release --artifacts-path $build -p:PublishAot=false -p:SelfContained=false -p:NuGetAudit=false -p:UseSharedCompilation=false "-p:RestoreSources=$work"
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$helper = Join-Path $build 'bin/release/capture.exe'
foreach ($steps in @(
    "wait 1200; header; reuse $fixture; caption min; caption restore; caption max; caption restore; caption close"
    'wait 1200; caption system-close'
)) {
    & $helper --exe $binary --cwd $work.FullName --steps $steps
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}
