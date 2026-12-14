<#
.SYNOPSIS
  Prepares a disposable fixture checkout for the process gate. This is the preparation step: it runs Git (the oracle) and
  must finish before the gate launches the app. The gate itself never runs this.

.DESCRIPTION
  Kinds:
    marker    One commit, plus ONE untracked file (sgd-marker.tmp) and nothing else. The checkout is dirty (the untracked file)
              unless a system Git configuration with core.excludesFile naming a list that holds sgd-marker.tmp is applied.
              This is the marker fixture: the gate's fake Git-for-Windows layout carries exactly that configuration, so a
              candidate that reads a system configuration found through git.exe on PATH reports "no changes".
              (A CRLF file is no marker: Git decides "modified" from the size in the index before it converts line ends.)
    plain     One commit and one plainly modified file (dirty whatever the configuration).
    linked    As plain, plus a linked worktree (<Out>-linked) that is the checkout to open.
    unborn    A repository with no commit and one untracked file.
  The fixture's recipe is fixed (author, dates, messages, files). Nothing is created outside -Out (and -Out + "-linked").
  A marker file <Out>.sgd-fixture.json (beside the checkout, not inside it) records the kind and what the gate should expect.

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/new-fixture.ps1 -Out $env:TEMP\sgd-gate\marker -Kind marker
#>
param(
    [Parameter(Mandatory)] [string] $Out,
    [ValidateSet('marker', 'plain', 'linked', 'unborn')] [string] $Kind = 'marker'
)
$ErrorActionPreference = 'Stop'
$Out = [IO.Path]::GetFullPath($Out)
$markerFile = "$Out.sgd-fixture.json"   # beside the checkout, never inside it: an extra file would make a clean checkout dirty
if (Test-Path $Out) {
    if (-not (Test-Path $markerFile)) { throw "$Out exists and is not a gate fixture; refusing to touch it." }
    Remove-Item -Recurse -Force $Out
}
New-Item -ItemType Directory -Force $Out | Out-Null

# Git as the oracle, with a private configuration (AGENTS.md: keep the user's data out of it).
$private = Join-Path ([IO.Path]::GetTempPath()) ("sgd-nogit-fixture-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $private | Out-Null
$env:GIT_CONFIG_GLOBAL = Join-Path $private 'gitconfig'
'' | Set-Content $env:GIT_CONFIG_GLOBAL
$env:GIT_CONFIG_NOSYSTEM = '1'
$env:GIT_AUTHOR_NAME = 'Fixture Author'; $env:GIT_AUTHOR_EMAIL = 'author@example.com'
$env:GIT_COMMITTER_NAME = 'Fixture Author'; $env:GIT_COMMITTER_EMAIL = 'author@example.com'
$env:GIT_AUTHOR_DATE = '2020-09-13T12:26:40Z'; $env:GIT_COMMITTER_DATE = '2020-09-13T12:26:40Z'
function Invoke-FixtureGit { & git.exe -C $Out @args; if ($LASTEXITCODE -ne 0) { throw "git $args failed ($LASTEXITCODE)" } }
function WriteBytes([string] $Name, [string] $Text) {
    [IO.File]::WriteAllBytes((Join-Path $Out $Name), [Text.UTF8Encoding]::new($false).GetBytes($Text))
}

& git.exe init --quiet --initial-branch=main $Out
if ($LASTEXITCODE -ne 0) { throw 'git init failed' }
$expect = @{ kind = $Kind; checkout = $Out; expectChanges = $true }
switch ($Kind) {
    'unborn' { WriteBytes 'untracked.txt' "one`n" }
    default {
        WriteBytes 'README.md' "# Fixture`nline two`n"
        WriteBytes 'src.txt' "alpha`nbeta`ngamma`n"
        Invoke-FixtureGit add -A
        Invoke-FixtureGit commit --quiet -m 'Initial fixture commit'
        switch ($Kind) {
            'marker' { WriteBytes 'sgd-marker.tmp' "untracked marker file`n" }
            default { WriteBytes 'src.txt' "alpha`nBETA`ngamma`ndelta`n" }
        }
    }
}
if ($Kind -eq 'linked') {
    $linked = "$Out-linked"
    if (Test-Path $linked) { Remove-Item -Recurse -Force $linked }
    Invoke-FixtureGit worktree add --quiet -b linked-branch $linked
    [IO.File]::WriteAllBytes((Join-Path $linked 'linked.txt'), [Text.UTF8Encoding]::new($false).GetBytes("linked`n"))
    $expect.checkout = $linked
}
$json = $expect | ConvertTo-Json
$json | Set-Content $markerFile -Encoding utf8
if ($Kind -eq 'linked') { $json | Set-Content "$Out-linked.sgd-fixture.json" -Encoding utf8 }
Remove-Item -Recurse -Force $private
Write-Host "fixture '$Kind' ready: $($expect.checkout)"
