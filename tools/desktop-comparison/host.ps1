# Run one child on SimpleGit.Bench's private desktop. The job owns the entire process tree.
param(
    [Parameter(Mandatory)][ValidateSet('stable', 'rc1', 'candidate', 'setup', 'open', 'gh')][string]$Mode,
    [Parameter(Mandatory)][ValidateSet('medium', 'changes', 'large', 'refresh')][string]$Tier,
    [Parameter(Mandatory)][ValidatePattern('^[a-z0-9-]+$')][string]$Label
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or !$IsWindows) { throw 'Hosted Windows only' }
$root = Join-Path $env:RUNNER_TEMP trials
$repo = Join-Path $root 'fixture/repo'
$fixtureHome = Join-Path $root home
$trial = New-Item -ItemType Directory -Path (Join-Path $root $Label)
$native = $Mode -in 'rc1', 'stable', 'candidate'
$app = if ($native) { $Mode } else { 'gh' }
$exe = Get-Content -Raw -LiteralPath (Join-Path $root "$app.txt")
if (!$exe.StartsWith((Join-Path $root "$app\"), [StringComparison]::OrdinalIgnoreCase)) { throw 'Unexpected application path' }
if (!(Test-Path "$repo/.git") -or !(Test-Path "$fixtureHome/.gitconfig")) { throw 'Missing fixture' }

# Start from a short list. Leave the Actions environment and the runner's Git configuration out.
$vars = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($key in @('SystemRoot','windir','ComSpec','PATHEXT','Path','ProgramData','ProgramFiles(x86)',
    'ProgramFiles','ProgramW6432','CommonProgramFiles','CommonProgramFiles(x86)','ALLUSERSPROFILE',
    'NUMBER_OF_PROCESSORS','PROCESSOR_ARCHITECTURE','OS','SystemDrive','PUBLIC','SESSIONNAME','USERNAME','USERDOMAIN')) {
    $val = [Environment]::GetEnvironmentVariable($key)
    if ($val) { $vars[$key] = $val }
}
$vars['HOME'] = $fixtureHome
$vars['GIT_TERMINAL_PROMPT'] = '0'
$vars['GIT_OPTIONAL_LOCKS'] = '0'
$vars['USERPROFILE'] = $fixtureHome
$vars['APPDATA'] = Join-Path $fixtureHome 'AppData/Roaming'
$vars['LOCALAPPDATA'] = Join-Path $fixtureHome 'AppData/Local'
$vars['TEMP'] = Join-Path $fixtureHome tmp
$vars['TMP'] = $vars['TEMP']
if ($native) {
    $arguments = @($repo)
    $vars['SIMPLE_GIT_DESKTOP_SETTINGS_PATH'] = Join-Path $trial 'settings.json'
    $vars['SIMPLE_GIT_DESKTOP_BENCH_TRACE'] = Join-Path $trial 'trace.jsonl'
    $vars['SIMPLE_GIT_DESKTOP_BENCH_SCENARIO'] = @{
        medium='history'; large='large-diff'; changes='select-file'; refresh='refresh'
    }[$Tier]
    $vars['SIMPLE_GIT_DESKTOP_BENCH_OPTIONS'] = '{}'
    $vars['SIMPLE_GIT_DESKTOP_COMPOSITION'] = 'redirection'
    [IO.File]::WriteAllText($vars['SIMPLE_GIT_DESKTOP_SETTINGS_PATH'], '{"recent":[]}')
    [IO.File]::WriteAllText($vars['SIMPLE_GIT_DESKTOP_BENCH_TRACE'], '')
} else {
    $vars['GIT_CONFIG_GLOBAL'] = Join-Path $fixtureHome '.gitconfig'
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GCM_INTERACTIVE'] = 'Never'
    $vars['HTTP_PROXY'] = 'http://127.0.0.1:1'
    $vars['HTTPS_PROXY'] = $vars['HTTP_PROXY']
    $vars['NO_PROXY'] = 'localhost,127.0.0.1'
    $arguments = @("--user-data-dir=$root/profile",'--remote-debugging-address=127.0.0.1',
        '--remote-debugging-port=0','--disable-background-networking','--proxy-server=http://127.0.0.1:1',
        '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost')
    if ($Mode -eq 'open') { $arguments += "--cli-open=$repo" }
}
$assembly = [Reflection.Assembly]::LoadFrom("$env:RUNNER_TEMP/bench/simplegit-bench.dll")
$launcher = $assembly.GetType("SimpleGit.Bench.Runner.WindowsLauncher", $true)
$bench = [Activator]::CreateInstance($launcher, [object[]]@($true))
try {
    if (!$bench.DesktopName) { throw 'Private desktop required' }
    $start = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $bench.Start($exe, [string[]]$arguments, $vars, (Split-Path -Parent $exe))
    [Console]::WriteLine("START $start $($bench.ProcessId)")
    [Console]::Out.Flush()
    if ($native) {
        if (!$bench.WaitForExit([TimeSpan]::FromSeconds(400))) { throw 'Scenario timed out' }
    } else {
        [Console]::In.ReadLine() | Out-Null
        $bench.WaitForExit([TimeSpan]::FromSeconds(5)) | Out-Null
    }
    $load = $bench.CpuLoad()
    [Console]::WriteLine("STOP $($bench.HasExited) $($load.Item3)")
} finally {
    $bench.Dispose()
}
