<#
.SYNOPSIS
  Convenience wrapper: starts the extracted package on a private desktop for one QA session with the private Git
  configuration, a session-local settings file and SIMPLE_GIT_DESKTOP_COMPOSITION=redirection.
.EXAMPLE
  ./Start-Qa.ps1 -WorkDir $W -Name s01-basic -AppArgs "$W\repos\basic\work" -Vars 'KEY=VALUE','KEY2=VALUE2'
#>
param(
    [Parameter(Mandatory)] [string] $WorkDir,
    [Parameter(Mandatory)] [string] $Name,
    [string[]] $AppArgs = @(),
    [string[]] $Vars = @(),
    [string] $Settings,
    [int] $TimeoutMinutes = 90,
    [int] $HoldAfterExit = 5,
    # Folder (under the work folder) holding the extracted package: pkg (first round), pkg2 (re-check build) pkg3 (final build) pkg4 (release build 5b61ed01) pkg5 (release build c286209) or pkg6 (shipping build 7935f9f).
    [string] $Package = 'pkg6'
)
$session = Join-Path $WorkDir "sessions\$Name"
if (Test-Path $session) { Remove-Item -Recurse -Force $session }
New-Item -ItemType Directory -Force $session | Out-Null
$exe = Join-Path $WorkDir "$Package\SimpleGitDesktop-0.33.0-win-x64\SimpleGitDesktop.exe"
$environment = @{
    GIT_CONFIG_GLOBAL = (Join-Path $WorkDir 'gitconfig'); GIT_CONFIG_NOSYSTEM = '1'; GIT_TERMINAL_PROMPT = '0'
    SIMPLE_GIT_DESKTOP_SETTINGS_PATH = $(if ($Settings) { $Settings } else { Join-Path $session 'settings.json' })
    SIMPLE_GIT_DESKTOP_COMPOSITION = 'redirection'
}
foreach ($pair in $Vars) { $k, $v = $pair -split '=', 2; $environment[$k] = $v }
& (Join-Path $PSScriptRoot 'Start-QaSession.ps1') -Exe $exe -AppArgs $AppArgs -Session $session -Environment $environment -TimeoutMinutes $TimeoutMinutes -HoldAfterExit $HoldAfterExit
