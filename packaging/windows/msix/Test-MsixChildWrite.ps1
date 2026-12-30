#requires -Version 7.4
<#
.SYNOPSIS
  Where a child process of the installed app writes under %LOCALAPPDATA%. Called by Test-MsixInstall.ps1 while the
  package is installed. Needs a person: one commit in the app.

.DESCRIPTION
  Makes a repository with a pre-commit hook in the user profile, outside AppData. The hook, which the app runs as a
  child process (as it runs ssh), writes a file into a new folder under %LOCALAPPDATA%. The person commits in the app
  and closes it. Returns one line: where the file landed. Removes the repository and the folder.

  Needs Git for Windows (git on PATH here; the app runs hooks with its sh.exe) and no running Simple Git Desktop.
#>
param(
    [Parameter(Mandatory)] [string] $Alias,
    [Parameter(Mandatory)] [string] $PackageData,
    [Parameter(Mandatory)] [string] $Settings,
    [Parameter(Mandatory)] [string] $Id
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (Get-Process -Name SimpleGitDesktop -ErrorAction SilentlyContinue) {
    return 'not run: close the running Simple Git Desktop first'
}
$localAppData = [Environment]::GetFolderPath('LocalApplicationData')
$probeName = "simplegit-msix-probe-$Id"
$probeReal = Join-Path $localAppData $probeName
$probePrivate = Join-Path $PackageData "LocalCache\Local\$probeName"
$repository = Join-Path ([Environment]::GetFolderPath('UserProfile')) "simplegit-msix-repo-$Id"
if (Test-Path -LiteralPath $repository) { throw "$repository already exists." }

function Invoke-Git {
    & git -C $repository @args | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "git $args failed with exit code $LASTEXITCODE" }
}
New-Item -ItemType Directory $repository | Out-Null
try {
    Invoke-Git init --quiet
    Invoke-Git config user.name 'MSIX probe'
    Invoke-Git config user.email 'probe@example.invalid'
    Invoke-Git config commit.gpgsign false
    Invoke-Git config core.hooksPath .git/hooks
    $folder = $probeReal.Replace('\', '/')
    [IO.File]::WriteAllText((Join-Path $repository '.git\hooks\pre-commit'),
        "#!/bin/sh`nmkdir -p '$($folder.Replace("'", "'\''"))' && echo ran >> '$($folder.Replace("'", "'\''"))/child.txt'`n")
    [IO.File]::WriteAllText((Join-Path $repository 'file.txt'), "one`n")
    Invoke-Git add file.txt

    $previous = $env:SIMPLE_GIT_DESKTOP_SETTINGS_PATH
    $env:SIMPLE_GIT_DESKTOP_SETTINGS_PATH = $Settings
    try { Start-Process -FilePath $Alias -ArgumentList "`"$repository`"" }
    finally { $env:SIMPLE_GIT_DESKTOP_SETTINGS_PATH = $previous }
    Read-Host 'In the app: type a message and press Commit. Then close the app and press Enter here' | Out-Null

    if (Test-Path -LiteralPath (Join-Path $probePrivate 'child.txt')) { return "virtualized: $probePrivate\child.txt" }
    if (Test-Path -LiteralPath (Join-Path $probeReal 'child.txt')) { return "not virtualized: $probeReal\child.txt" }
    return 'not found (was the commit made?)'
} finally {
    if (Test-Path -LiteralPath $probeReal) { Remove-Item -Recurse -Force -LiteralPath $probeReal }
    Get-ChildItem -LiteralPath $repository -Recurse -File -Force | ForEach-Object { $_.Attributes = 'Normal' }
    Remove-Item -Recurse -Force -LiteralPath $repository
}
