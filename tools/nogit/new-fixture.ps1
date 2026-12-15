<#
.SYNOPSIS
  Prepares a disposable fixture checkout for the process gate. This is the preparation step: it runs Git (the oracle) and
  must finish before the gate launches the app. The gate itself never runs this.

.DESCRIPTION
  Kinds:
    marker    One commit, ONE tracked modification (README.md) and ONE untracked file (sgd-marker.tmp). Two changes are
              expected; a system Git configuration with core.excludesFile naming a list that holds sgd-marker.tmp hides the
              untracked file and leaves ONE. The gate's fake Git-for-Windows layout carries exactly that configuration, so a
              candidate that reads a system configuration found through git.exe on PATH (or the seeded GitPath, locations
              cache or ProgramData) reports one change instead of two. The gate reads the traced change count
              (expectChangeCount 2, countRequired: a trace without a count cannot verify this fixture, which fails).
              (A CRLF file is no marker: Git decides "modified" from the size in the index before it converts line ends.)
    marker-untracked
              One commit, plus ONE untracked file (sgd-marker.tmp) and nothing else: the checkout is dirty unless the system
              configuration is applied, and then the trace says "checkout has no changes". The older, note-based marker
              fixture (control A4 and A5 use it: the baseline driver writes the note but no change count).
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
    [ValidateSet('marker', 'marker-untracked', 'plain', 'linked', 'unborn')] [string] $Kind = 'marker'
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
try {
    function Invoke-FixtureGit { & git.exe -C $Out @args; if ($LASTEXITCODE -ne 0) { throw "git $args failed ($LASTEXITCODE)" } }
    function WriteBytes([string] $Name, [string] $Text) {
        [IO.File]::WriteAllBytes((Join-Path $Out $Name), [Text.UTF8Encoding]::new($false).GetBytes($Text))
    }

    & git.exe init --quiet --initial-branch=main $Out
    if ($LASTEXITCODE -ne 0) { throw 'git init failed' }
    $expect = [ordered]@{ kind = $Kind; checkout = $Out; expectChanges = $true; expectChangeCount = 1; countRequired = $false }
    switch ($Kind) {
        'unborn' { WriteBytes 'untracked.txt' "one`n" }
        default {
            WriteBytes 'README.md' "# Fixture`nline two`n"
            WriteBytes 'src.txt' "alpha`nbeta`ngamma`n"
            Invoke-FixtureGit add -A
            Invoke-FixtureGit commit --quiet -m 'Initial fixture commit'
            switch ($Kind) {
                'marker' {
                    WriteBytes 'README.md' "# Fixture`nline two`nline three (modified)`n"
                    WriteBytes 'sgd-marker.tmp' "untracked marker file`n"
                    $expect.expectChangeCount = 2
                    $expect.countRequired = $true
                }
                'marker-untracked' { WriteBytes 'sgd-marker.tmp' "untracked marker file`n" }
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
    Write-Host "fixture '$Kind' ready: $($expect.checkout)"
} finally {
    # The private folder is removed even when a Git step fails.
    if (Test-Path -LiteralPath $private) { Remove-Item -Recurse -Force -LiteralPath $private }
}
