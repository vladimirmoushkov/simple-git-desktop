#requires -Version 7.4
<#
.SYNOPSIS
  Tests packaging/release.ps1 and publish-release.ps1: every stage, a failure at each stage, resuming, and the refusals.

.DESCRIPTION
  Everything is in one folder under the temporary folder: a checkout with its own Git configuration, a local bare
  repository as its remote, a fake gh that keeps its "GitHub" in a JSON file, fake packages, a fake msiexec that
  installs into that folder, and fake gate, fixture, version and licence scripts. Nothing is pushed, published or
  installed anywhere else. The folder is removed at the end unless -Keep is given.

.EXAMPLE
  pwsh packaging/test-release.ps1
#>
[CmdletBinding()]
param([switch] $Keep)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$version = '1.2.3-rc.1'
$tag = "v$version"
$root = Join-Path ([IO.Path]::GetTempPath()) "sgd-release-test-$PID"
$appName = "sgdreleasetest$PID"
$planted = 'Zyzzyva-Private-Name'
$script:failures = 0
$script:checks = 0

$savedEnvironment = @{}
foreach ($name in 'GIT_CONFIG_GLOBAL', 'GIT_CONFIG_NOSYSTEM', 'GIT_CEILING_DIRECTORIES', 'FAKE_GH_WORLD', 'FAKE_MSIEXEC_EXIT', 'FAKE_GATE_EXIT', 'FAKE_LICENCE_EXIT', 'FAKE_VERSION') {
    $savedEnvironment[$name] = [Environment]::GetEnvironmentVariable($name)
    [Environment]::SetEnvironmentVariable($name, $null)
}

function Check([string] $What, [bool] $Holds, [string] $Detail = '') {
    $script:checks++
    if ($Holds) { Write-Host "  ok    $What" }
    else {
        $script:failures++
        Write-Host "  FAIL  $What"
        if ($Detail) { Write-Host ($Detail -replace '(?m)^', '        ') }
    }
}

function Write-Text([string] $Path, [string] $Text) {
    New-Item -ItemType Directory -Force (Split-Path $Path) | Out-Null
    [IO.File]::WriteAllText($Path, ($Text -replace "`r`n", "`n"))
}

# ------------------------------------------------------------------------------------------------ the fakes

$fakeGh = @'
$ErrorActionPreference = 'Stop'
$a = @($args | ForEach-Object { [string]$_ })
$path = $env:FAKE_GH_WORLD
$world = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json -AsHashtable
$line = $a -join ' '
Add-Content -LiteralPath "$path.log" $line
function Option([string] $name) { $i = [Array]::IndexOf($a, $name); if ($i -ge 0) { $a[$i + 1] } }
function Save { [IO.File]::WriteAllText($path, ($world | ConvertTo-Json -Depth 8)) }
function Reply($value) { ConvertTo-Json -InputObject $value -Depth 8 -Compress }
if ($line -match '^auth (token|login|logout|refresh)' -or $line -match '^release delete' -or $line -match '--show-token') { Add-Content -LiteralPath "$path.log" "FORBIDDEN $line"; exit 99 }
foreach ($start in @($world.fail.Keys)) { if ($line.StartsWith($start)) { [Console]::Error.WriteLine("fake gh: $start fails"); exit 1 } }
switch -Regex ($line) {
    '^auth status' { exit 0 }
    '^run list' {
        $runs = @($world.runs)
        foreach ($filter in @(@('--commit', 'headSha'), @('--workflow', 'workflow'), @('--branch', 'branch'), @('--event', 'event'))) {
            $value = Option $filter[0]
            if ($value) { $runs = @($runs | Where-Object { $_[$filter[1]] -eq $value }) }
        }
        Reply $runs; exit 0
    }
    '^run view' { Reply (@($world.runs | Where-Object { [string]$_.databaseId -eq $a[2] })[0]); exit 0 }
    '^run download' {
        $name = Option '--name'; $into = Option '--dir'
        New-Item -ItemType Directory -Force $into | Out-Null
        Copy-Item -Path (Join-Path $world.artifacts $name '*') -Destination $into -Recurse
        exit 0
    }
    '^release list' { Reply @($world.releases | ForEach-Object { @{ tagName = $_.tagName; isLatest = $_.isLatest; isPrerelease = $_.isPrerelease; isDraft = $_.isDraft } }); exit 0 }
    '^release view' { Reply @{ assets = @(@($world.releases | Where-Object { $_.tagName -eq $a[2] })[0].assets) }; exit 0 }
    '^release create' {
        New-Item -ItemType Directory -Force "$path.assets" | Out-Null
        $assets = @($a | Select-Object -Skip 3 | Where-Object { (Test-Path -LiteralPath $_ -PathType Leaf) -and $_ -notlike '*notes.md' } | ForEach-Object {
                Copy-Item -LiteralPath $_ -Destination "$path.assets" -Force
                @{ name = (Split-Path $_ -Leaf); size = (Get-Item -LiteralPath $_).Length; digest = "sha256:$((Get-FileHash -LiteralPath $_).Hash.ToLowerInvariant())" }
            })
        $world.releases = @($world.releases) + @(@{ tagName = $a[2]; isLatest = $false; isPrerelease = $true; isDraft = $false; assets = $assets })
        $world.runs = @($world.runs) + @(@{ databaseId = 900; workflow = 'release-smoke.yml'; workflowName = 'Release smoke test'; event = 'release'; branch = $a[2]; headSha = ''; status = 'completed'; conclusion = $world.smoke; url = 'https://example.com/900' })
        Save; 'https://example.com/release'; exit 0
    }
    '^release edit' {
        foreach ($release in $world.releases) { if ($release.tagName -eq $a[2]) { $release.isPrerelease = $false; $release.isLatest = $true } }
        Save; exit 0
    }
    '^release download' {
        Copy-Item -LiteralPath (Join-Path "$path.assets" (Option '--pattern')) -Destination (Option '--dir') -Force
        exit 0
    }
}
[Console]::Error.WriteLine("fake gh: unknown call $line"); exit 2
'@

$fakeMsiexec = @'
$a = @($args | ForEach-Object { [string]$_ })
if ($a[0] -eq '/a') {
    $into = ($a | Where-Object { $_ -like 'TARGETDIR=*' }).Substring(10)
    [IO.Compression.ZipFile]::ExtractToDirectory($a[1], $into, $true)
    exit 0
}
Add-Content -LiteralPath "$env:FAKE_GH_WORLD.log" "msiexec $($a -join ' ')"
if ($env:FAKE_MSIEXEC_EXIT) { exit [int]$env:FAKE_MSIEXEC_EXIT }
$temporary = "$env:FAKE_GH_WORLD.unpacked"
[IO.Compression.ZipFile]::ExtractToDirectory($a[1], $temporary, $true)
$installed = Join-Path (Split-Path $env:FAKE_GH_WORLD) 'installed'
New-Item -ItemType Directory -Force $installed | Out-Null
Copy-Item -Path (Join-Path @(Get-ChildItem -LiteralPath $temporary)[0].FullName '*') -Destination $installed -Recurse -Force
Remove-Item -Recurse -Force -LiteralPath $temporary
exit 0
'@

# ------------------------------------------------------------------------------------------------ packages

function New-Zip([string] $Path, [string] $Folder) {
    New-Item -ItemType Directory -Force (Split-Path $Path) | Out-Null
    if (Test-Path -LiteralPath $Path) { Remove-Item -LiteralPath $Path }
    [IO.Compression.ZipFile]::CreateFromDirectory($Folder, $Path)
}
function New-Tar([string] $Path, [string] $Folder, [string[]] $Options) {
    & (Join-Path $env:SystemRoot 'System32\tar.exe') @Options -cf $Path -C $Folder .
    if ($LASTEXITCODE -ne 0) { throw "tar could not make $Path" }
}
# A Debian package: an ar archive of debian-binary and data.tar.gz.
function New-Deb([string] $Path, [string] $Folder) {
    $data = "$Path.data"
    New-Tar $data $Folder @('-z')
    $out = [IO.File]::Create($Path)
    try {
        $write = { param([byte[]] $bytes) $out.Write($bytes, 0, $bytes.Length) }
        & $write ([Text.Encoding]::ASCII.GetBytes("!<arch>`n"))
        foreach ($member in @(@('debian-binary', [Text.Encoding]::ASCII.GetBytes("2.0`n")), @('data.tar.gz', [IO.File]::ReadAllBytes($data)))) {
            $content = [byte[]]$member[1]
            $header = '{0,-16}{1,-12}{2,-6}{3,-6}{4,-8}{5,-10}' -f $member[0], 0, 0, 0, '100644', $content.Length
            & $write ([Text.Encoding]::ASCII.GetBytes("$header```n"))
            & $write $content
            if ($content.Length % 2) { & $write ([byte[]]@(10)) }
        }
    } finally { $out.Dispose() }
    Remove-Item -LiteralPath $data
}

# The three artifacts of the packages workflow; $Extra goes into a file inside the Debian package.
function New-Artifacts([string] $Into, [string] $Extra = 'nothing to see') {
    if (Test-Path -LiteralPath $Into) { Remove-Item -Recurse -Force -LiteralPath $Into }
    $content = Join-Path $Into 'content'
    $app = Join-Path $content "SimpleGitDesktop-$version-win-x64"
    Write-Text (Join-Path $app 'SimpleGitDesktop.exe') "the program $version`n"
    Write-Text (Join-Path $app 'licenses\LICENSE') "licence`n"
    $other = Join-Path $content 'other'
    Write-Text (Join-Path $other 'usr\share\doc\readme') "$Extra`n"
    $windows = Join-Path $Into 'rust-packages-windows-x64'
    $linux = Join-Path $Into 'rust-packages-linux-x64'
    $mac = Join-Path $Into 'rust-packages-macos-arm64'
    foreach ($folder in $windows, $linux, $mac) { New-Item -ItemType Directory -Force $folder | Out-Null }

    $zipContent = Join-Path $content 'zip'
    New-Item -ItemType Directory -Force $zipContent | Out-Null
    Copy-Item -LiteralPath $app -Destination $zipContent -Recurse
    New-Zip (Join-Path $windows "SimpleGitDesktop-$version-win-x64.zip") $zipContent
    Copy-Item (Join-Path $windows "SimpleGitDesktop-$version-win-x64.zip") (Join-Path $windows "SimpleGitDesktop-$version-win-x64.msi")
    New-Zip (Join-Path $windows "SimpleGitDesktop-$version-win-x64.msix") $zipContent
    New-Tar (Join-Path $linux "SimpleGitDesktop-$version-linux-x64.tar.gz") $other @('-z')
    New-Deb (Join-Path $linux 'simple-git-desktop_1.2.3~rc.1_amd64.deb') $other
    New-Tar (Join-Path $linux 'simple-git-desktop-1.2.3~rc.1-1.x86_64.rpm') $other @('-z')
    New-Tar (Join-Path $linux 'simple-git-desktop-1.2.3rc.1-1-x86_64.pkg.tar.zst') $other @('--zstd')
    New-Zip (Join-Path $mac "SimpleGitDesktop-$version-osx-arm64.zip") $zipContent
    Write-Text (Join-Path $mac "SimpleGitDesktop-$version-osx-arm64.dmg") "a disk image`n"

    foreach ($folder in $windows, $linux, $mac) {
        $lines = Get-ChildItem -LiteralPath $folder -File | ForEach-Object { "$((Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant())  $($_.Name)" }
        Write-Text (Join-Path $folder 'SHA256SUMS') (($lines -join "`n") + "`n")
    }
    Remove-Item -Recurse -Force -LiteralPath $content
}

# ------------------------------------------------------------------------------------------------ a fixture

function Invoke-FixtureGit([string] $Folder) {
    $output = & git -C $Folder @args 2>&1
    if ($LASTEXITCODE -ne 0) { throw "fixture: git $($args -join ' ') failed: $output" }
    $output
}

function New-Fixture([string] $Name) {
    $folder = Join-Path $root $Name
    $repo = Join-Path $folder 'checkout'
    $remote = Join-Path $folder 'origin.git'
    New-Item -ItemType Directory -Force $repo | Out-Null

    Write-Text (Join-Path $repo 'Cargo.toml') "[workspace]`nmembers = [`"crates/x`"]`n`n[workspace.package]`nversion = `"$version`"`nedition = `"2024`"`n"
    Write-Text (Join-Path $repo 'CHANGELOG.md') "# Changes`n`n## Unreleased`n`n## $version $([char]0x2014) 2026-12-22`n`n### Fixed`n- One thing.`n`n## 1.2.2 $([char]0x2014) 2026-12-01`n- Older.`n"
    Write-Text (Join-Path $repo 'docs/guide.md') "A guide.`n"
    Write-Text (Join-Path $repo 'crates/x/Cargo.toml') "[package]`nname = `"x`"`n"
    Write-Text (Join-Path $repo 'crates/x/src/lib.rs') "pub const ICON: &[u8] = include_bytes!(concat!(env!(`"CARGO_MANIFEST_DIR`"), `"/../../assets/icon.bin`"));`n"
    Write-Text (Join-Path $repo 'assets/icon.bin') "icon`n"
    Write-Text (Join-Path $repo '.gitignore') "artifacts/`n"
    Write-Text (Join-Path $repo 'packaging/release-cells.txt') "# the cells`nfinal: yes`nspeed commit files=1000`nspeed switch`n"
    # (with LF whatever the checkout has: preflight refuses CRLF in the index, and `sh` cannot run it)
    foreach ($script in 'release.ps1', 'publish-release.ps1', 'verify-sums.sh') {
        Write-Text (Join-Path $repo "packaging/$script") ([IO.File]::ReadAllText((Join-Path $PSScriptRoot $script)))
    }
    Write-Text (Join-Path $repo 'tools/nogit/check-binary-has-no-git-runner.sh') "#!/bin/sh`n[ ! -f `"`$1.has-git`" ]`n"

    & git init -q --bare --initial-branch=main $remote
    & git init -q --initial-branch=main $repo
    Invoke-FixtureGit $repo remote add origin $remote | Out-Null
    Invoke-FixtureGit $repo add -A | Out-Null
    Invoke-FixtureGit $repo commit -qm 'The last release' | Out-Null
    Invoke-FixtureGit $repo push -q origin main | Out-Null
    Write-Text (Join-Path $repo 'crates/x/src/more.rs') "// the work of this release`n"
    Invoke-FixtureGit $repo add -A | Out-Null
    Invoke-FixtureGit $repo commit -qm 'The work of this release' | Out-Null

    $fx = [pscustomobject]@{
        Folder = $folder; Repo = $repo; Remote = $remote
        World = Join-Path $folder 'world.json'; Log = Join-Path $folder 'world.json.log'
        Records = Join-Path $repo 'artifacts/nogit/suites/records'
        Pattern = Join-Path $repo 'artifacts/handoff/privacy-pattern.txt'
        Installed = Join-Path $folder 'installed'
        Release = Join-Path $repo "artifacts/release/$tag"
        Artifacts = Join-Path $folder 'artifacts'
        Head = ''
    }
    $fx.Head = (Invoke-FixtureGit $repo rev-parse HEAD) -join ''
    Write-Text $fx.Pattern "zyzzyva-private|quokka-secret`n"
    Write-Text (Join-Path $folder 'gh\gh.ps1') $fakeGh
    Write-Text (Join-Path $folder 'msiexec.ps1') $fakeMsiexec
    Write-Text (Join-Path $folder 'gate.ps1') "param(`$App, `$Fixture, `$Scenario, `$ProbeTools, `$OutDir)`nAdd-Content -LiteralPath `"`$env:FAKE_GH_WORLD.log`" `"gate `$Scenario`"`nexit [int]`$env:FAKE_GATE_EXIT`n"
    Write-Text (Join-Path $folder 'fixture.ps1') "param(`$Out, `$Kind)`nNew-Item -ItemType Directory -Force `$Out | Out-Null`nexit 0`n"
    Write-Text (Join-Path $folder 'licence.ps1') "exit [int]`$env:FAKE_LICENCE_EXIT`n"
    Write-Text (Join-Path $folder 'version.ps1') "if (`$env:FAKE_VERSION) { `$env:FAKE_VERSION } else { 'Simple Git Desktop $version' }`n"
    New-Item -ItemType Directory -Force (Join-Path $folder 'probe'), $fx.Records | Out-Null
    New-Artifacts $fx.Artifacts
    Set-World $fx
    Set-SuiteRecord $fx $fx.Head
    Set-BenchRecord $fx $fx.Head
    $fx
}

# GitHub as it is when everything goes well; $Change edits it.
function Set-World($fx, [scriptblock] $Change) {
    $world = @{
        artifacts = $fx.Artifacts
        fail = @{}
        smoke = 'success'
        releases = @()
        runs = @(
            @{ databaseId = 101; workflowName = 'Rust'; workflow = 'rust.yml'; event = 'push'; branch = 'main'; headSha = $fx.Head; status = 'completed'; conclusion = 'success'; url = 'https://example.com/101'; createdAt = '2026-12-22T10:00:00Z' }
            @{ databaseId = 200; workflowName = 'Rust packages'; workflow = 'rust-packages.yml'; event = 'push'; branch = $tag; headSha = $fx.Head; status = 'completed'; conclusion = 'success'; url = 'https://example.com/200'; createdAt = '2026-12-22T11:00:00Z' }
        )
    }
    if (Test-Path -LiteralPath $fx.World) {
        $old = Get-Content -LiteralPath $fx.World -Raw | ConvertFrom-Json -AsHashtable
        $world.releases = @($old.releases)
        $world.runs += @($old.runs | Where-Object { $_.workflow -eq 'release-smoke.yml' })
    }
    if ($Change) { & $Change $world }
    [IO.File]::WriteAllText($fx.World, ($world | ConvertTo-Json -Depth 8))
}

function Set-SuiteRecord($fx, [string] $Commit, [string] $Flaky = '', [string] $SelfChecks = 'passed') {
    Write-Text (Join-Path $fx.Records "$Commit.txt") "commit=$Commit`nbranch=nogit/main`nsystem=windows-x64`nsuites=passed`nselfchecks=$SelfChecks`nflaky=$Flaky`n"
}
function Set-BenchRecord($fx, [string] $Commit, [string[]] $Cells = @("speed commit files=1000 staged=10`t0.50", "speed switch 10 changed files in 1000`t1.00")) {
    Write-Text (Join-Path $fx.Records "bench-$Commit.txt") ((@("commit=$Commit", 'system=windows-x64') + $Cells -join "`n") + "`n")
}

# Runs the release script of the fixture: Code, Text.
function Invoke-Release($fx, [hashtable] $With = @{}) {
    $env:FAKE_GH_WORLD = $fx.World
    $parameters = @{
        Version = $version; WaitMinutes = 0; PollSeconds = 0; GhConfigDir = (Join-Path $fx.Folder 'gh')
        GhPath = (Join-Path $fx.Folder 'gh\gh.ps1'); MsiexecPath = (Join-Path $fx.Folder 'msiexec.ps1'); InstallDirectory = $fx.Installed
        ProcessName = $appName; ProbeTools = (Join-Path $fx.Folder 'probe'); GateScript = (Join-Path $fx.Folder 'gate.ps1')
        FixtureScript = (Join-Path $fx.Folder 'fixture.ps1'); LicenceCheck = (Join-Path $fx.Folder 'licence.ps1'); VersionScript = (Join-Path $fx.Folder 'version.ps1')
    }
    foreach ($key in $With.Keys) { if ($null -eq $With[$key]) { $parameters.Remove($key) } else { $parameters[$key] = $With[$key] } }
    $global:LASTEXITCODE = 0
    $text = (& (Join-Path $fx.Repo 'packaging/release.ps1') @parameters *>&1 | ForEach-Object { [string]$_ }) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Text = $text }
}

function Expect($fx, [string] $What, [int] $Code, [string] $Pattern, [hashtable] $With = @{}) {
    $result = Invoke-Release $fx $With
    Check $What ($result.Code -eq $Code -and $result.Text -match $Pattern) "exit $($result.Code), wanted $Code and /$Pattern/`n$($result.Text)"
    $result
}

function Get-RemoteRefs($fx) { (& git -C $fx.Remote for-each-ref '--format=%(refname) %(objectname)') -join "`n" }
function Get-Calls($fx, [string] $Pattern) { @(if (Test-Path -LiteralPath $fx.Log) { Get-Content -LiteralPath $fx.Log | Where-Object { $_ -match $Pattern } }) }
$outwardCalls = '^(release (create|edit)|msiexec /i)'
$all = @{ Run = $true; ApprovePush = $true; ApproveTag = $true; ApprovePrerelease = $true; ApproveLatest = $true; ApproveInstall = $true }
function With([hashtable] $More) { $copy = $all.Clone(); foreach ($key in $More.Keys) { $copy[$key] = $More[$key] }; $copy }

$app = $null
try {
    New-Item -ItemType Directory -Force $root | Out-Null
    $env:GIT_CONFIG_GLOBAL = Join-Path $root 'gitconfig'
    $env:GIT_CONFIG_NOSYSTEM = '1'
    $env:GIT_CEILING_DIRECTORIES = $root
    Write-Text $env:GIT_CONFIG_GLOBAL "[user]`n`tname = Fixture`n`temail = fixture@example.com`n[core]`n`tautocrlf = false`n"

    # -------------------------------------------------------------------------------- preflight
    Write-Host 'preflight'
    $fx = New-Fixture 'preflight'
    $before = Get-RemoteRefs $fx
    $dry = Expect $fx 'a dry run of a good checkout passes every check' 0 'every check passes now'
    Check 'preflight says that there is no list of accepted text' ($dry.Text -match 'note: privacy: there is no list of accepted text \(\S+privacy-accepted\.txt\)') $dry.Text
    $accepted = Join-Path $fx.Repo 'artifacts/handoff/privacy-accepted.txt'
    Write-Text $accepted "# public on purpose`nCopyright Fixture`n"
    $shown = Invoke-Release $fx
    Check 'preflight prints each line of the list' ($shown.Text -match 'accepted: # public on purpose\r?\n\s*note:\s+accepted: Copyright Fixture') $shown.Text
    Remove-Item -LiteralPath $accepted
    Check 'the dry run names all 15 stages' ([regex]::Matches($dry.Text, '(?m)^\[\d+/15\] \S+: would ').Count -eq 15) $dry.Text
    Check 'the dry run writes and sends nothing' (-not (Test-Path -LiteralPath $fx.Release) -and (Get-RemoteRefs $fx) -eq $before -and -not (Get-Calls $fx $outwardCalls))
    $only = @{ Run = $true; Through = 'preflight' }
    function Fails([string] $What, [string] $Pattern, [hashtable] $More = @{}) {
        $with = $only.Clone(); foreach ($key in $More.Keys) { $with[$key] = $More[$key] }
        $null = Expect $fx $What 1 $Pattern $with
    }
    Write-Text (Join-Path $fx.Repo 'docs/guide.md') "Changed.`n"
    Fails 'an uncommitted change to a tracked file fails' 'uncommitted change'
    Invoke-FixtureGit $fx.Repo checkout -q -- docs/guide.md | Out-Null
    Write-Text (Join-Path $fx.Repo 'notes-of-mine.txt') "mine`n"
    $listed = Expect $fx 'an untracked file is listed and does not fail' 0 'untracked files.*notes-of-mine\.txt' $only
    Remove-Item -LiteralPath (Join-Path $fx.Repo 'notes-of-mine.txt'), (Join-Path $fx.Release 'state.json') -ErrorAction Ignore
    Invoke-FixtureGit $fx.Repo switch -q -c other | Out-Null
    Fails 'another branch fails' "the branch is 'other'"
    Invoke-FixtureGit $fx.Repo switch -q main | Out-Null
    $env:FAKE_LICENCE_EXIT = '1'
    Fails 'a failing licences check fails' 'licences check fails'
    $env:FAKE_LICENCE_EXIT = $null
    Fails 'another version than Cargo.toml''s fails' 'Cargo\.toml says version' @{ Version = '1.2.4' }
    Set-World $fx { param($w) $w.fail['auth status'] = 1 }
    Fails 'gh not signed in fails' 'gh is not signed in'
    Set-World $fx
    Fails 'a missing privacy pattern file fails' 'privacy pattern file is missing' @{ PrivacyPattern = (Join-Path $fx.Folder 'none.txt') }
    $long = Join-Path $fx.Release 'notes.md'
    Write-Text $long ('x' * 125001)
    Fails 'a text that GitHub refuses fails' 'has 125001 characters'
    Write-Text $long ('x' * 125000)
    $null = Expect $fx 'the longest text that GitHub takes does not fail' 0 'preflight' $only
    # (a preflight that passed is not run again while its state is there)
    Remove-Item -LiteralPath (Join-Path $fx.Release 'state.json')
    foreach ($left in 'Speed: TO FILL', 'Released on DATE.', 'See blob/<tag>/docs.', '[to be added with this release]') {
        Write-Text $long "# Notes`n`n$left`n"
        Fails "a place left to fill in notes.md fails: $left" "notes\.md still has a place to fill: $([regex]::Escape($left))"
    }
    Write-Text $long "A disk is hard to fill, the date of an UPDATE and GIT_AUTHOR_DATE are kept, and a <branch> and a tag stay.`n"
    $null = Expect $fx 'ordinary words that look alike do not fail' 0 'preflight' $only
    Remove-Item -LiteralPath $long, (Join-Path $fx.Release 'state.json') -ErrorAction Ignore
    $changes = Join-Path $fx.Repo 'CHANGELOG.md'
    Write-Text $changes ([IO.File]::ReadAllText($changes).Replace('- One thing.', "- One thing.`n- Speed: TO FILL"))
    Fails 'a place left to fill in the version''s section fails' 'CHANGELOG\.md still has a place to fill: - Speed: TO FILL'
    Invoke-FixtureGit $fx.Repo checkout -q -- CHANGELOG.md | Out-Null

    Remove-Item -LiteralPath (Join-Path $fx.Records "$($fx.Head).txt")
    Fails 'no suite record fails' 'no record of passed suites'
    Set-SuiteRecord $fx $fx.Head -SelfChecks 'not-run'
    Fails 'self-checks not run fails' 'self-checks are not recorded as passed'
    Set-SuiteRecord $fx $fx.Head -Flaky 'core-02,selfcheck-changes'
    Fails 'a flaky step needs -AcceptFlaky' 'flaky steps need -AcceptFlaky core-02,selfcheck-changes'
    Fails 'naming one of two flaky steps is not enough' 'need -AcceptFlaky' @{ AcceptFlaky = @('core-02') }
    $null = Expect $fx 'the exact names are accepted and printed' 0 'passed only on the second try: core-02, selfcheck-changes' (@{ Run = $true; Through = 'preflight'; AcceptFlaky = @('selfcheck-changes', 'core-02') })
    Remove-Item -LiteralPath (Join-Path $fx.Release 'state.json') -ErrorAction Ignore
    Set-SuiteRecord $fx $fx.Head
    Fails '-AcceptFlaky without a flaky step fails' 'not flaky' @{ AcceptFlaky = @('core-02') }

    Set-BenchRecord $fx $fx.Head @("speed commit files=1000 staged=10`t0.50")
    Fails 'a missing benchmark cell fails' 'benchmark cell missing: speed switch'
    Set-BenchRecord $fx $fx.Head @("speed commit files=10000 staged=10`t0.50", "speed switch a`t0.90")
    Fails 'a cell of another size does not count' 'benchmark cell missing: speed commit files=1000'
    Set-BenchRecord $fx $fx.Head @("speed commit files=1000 staged=10`t1.01", "speed switch a`t0.90")
    Fails 'a ratio above 1.00 fails' 'slower than Git: speed commit files=1000 staged=10, ratio 1\.01'
    Set-BenchRecord $fx $fx.Head
    $cells = Join-Path $fx.Repo 'packaging/release-cells.txt'
    Write-Text $cells "final: no`nspeed commit`n"
    $null = Invoke-FixtureGit $fx.Repo commit -qam 'cells not final'
    $fx.Head = (Invoke-FixtureGit $fx.Repo rev-parse HEAD) -join ''
    Set-SuiteRecord $fx $fx.Head; Set-BenchRecord $fx $fx.Head
    Fails 'a cell list that is not final fails' 'not marked final'

    # cells that may be slower than Git: the list and the record of one commit, and what preflight says of them
    $fast = "speed switch a`t0.90"
    $slow = "speed commit files=1000 staged=10`t1.25"
    function Get-Preflight([string[]] $Accepted, [string[]] $Record) {
        Write-Text $cells ((@('final: yes', 'speed commit files=1000', 'speed switch') + $Accepted -join "`n") + "`n")
        if (Invoke-FixtureGit $fx.Repo status --porcelain --untracked-files=no) { Invoke-FixtureGit $fx.Repo commit -qam 'the list of cells' | Out-Null }
        $fx.Head = (Invoke-FixtureGit $fx.Repo rev-parse HEAD) -join ''
        Set-SuiteRecord $fx $fx.Head; Set-BenchRecord $fx $fx.Head $Record
        $result = Invoke-Release $fx $only
        Remove-Item -LiteralPath (Join-Path $fx.Release 'state.json') -ErrorAction Ignore
        $result
    }
    # exactly these problems, one for each pattern, and no other
    function Refuses([string] $What, [string[]] $Patterns, [string[]] $Accepted, [string[]] $Record = @($slow, $fast)) {
        Test-Problems $What $Patterns (Get-Preflight $Accepted $Record)
    }
    function Test-Problems([string] $What, [string[]] $Patterns, $result) {
        $said = @(if ($result.Text -match '(?s)FAILED: preflight:\r?\n(?<problems>.*?)\r?\nNext: ') { $Matches['problems'] -split '\r?\n' | ForEach-Object { $_.Trim() } })
        $right = $result.Code -eq 1 -and $said.Count -eq $Patterns.Count
        foreach ($pattern in $Patterns) { if (-not ($said -match "^$pattern$")) { $right = $false } }
        Check $What $right "wanted only /$($Patterns -join '/ and /')/`n$($result.Text)"
    }
    $cell = 'speed commit files=1000 staged=10'
    $why = 'the hooks are asked first'
    Refuses 'a cell counts for the longest line that it matches, and for no other' 'benchmark cell missing: speed commit files=1000' $cell "$cell`t0.90", $fast
    $passes = Get-Preflight $cell "$cell`t0.90", "speed commit files=1000 staged=1`t0.90", $fast
    Check 'a cell for each of two lines that begin alike passes' ($passes.Code -eq 0) $passes.Text
    $passes = Get-Preflight "accepted 1.30 $cell | $why" $slow, $fast
    Check 'an accepted cell passes, and a note has its ratio, its limit and the reason' ($passes.Code -eq 0 -and
        $passes.Text -match "(?m)^\s*slower than Git, accepted: $cell, ratio 1\.25, at most 1\.30: $why\r?$") $passes.Text
    $passes = Get-Preflight "accepted 1.25 $cell | $why" $slow, $fast
    Check 'the highest ratio itself passes' ($passes.Code -eq 0 -and $passes.Text -match 'ratio 1\.25, at most 1\.25') $passes.Text
    Refuses 'a cell above its highest ratio fails' "slower than Git: $cell, ratio 1\.25, accepted up to 1\.20" "accepted 1.2 $cell | $why"
    Refuses 'another slow cell is not covered' 'slower than Git: speed switch a, ratio 1\.01' "accepted 1.30 $cell | $why" $slow, "speed switch a`t1.01"
    Refuses 'the beginning of a cell''s name accepts nothing' "slower than Git: $cell, ratio 1\.25", 'release-cells\.txt accepts a cell that the record does not have: speed commit files=1000' 'accepted 1.30 speed commit files=1000 | the hooks'
    Refuses 'other capitals are another cell' "slower than Git: $cell, ratio 1\.25", 'release-cells\.txt accepts a cell that the record does not have: Speed commit files=1000 staged=10' 'accepted 1.30 Speed commit files=1000 staged=10 | the hooks'
    Refuses 'an accepted cell that is not in the record fails' 'release-cells\.txt accepts a cell that the record does not have: speed fetch' "accepted 1.30 $cell | $why", 'accepted 1.10 speed fetch | the line is long'
    foreach ($ratio in '1.00', '0.80') {
        Refuses "an accepted cell with the ratio $ratio is not slower any more" "release-cells\.txt accepts a cell that is not slower than Git, ratio $([regex]::Escape($ratio)): $cell" "accepted 1.30 $cell | $why" "$cell`t$ratio", $fast
    }
    foreach ($limit in '1.00', '0.95') {
        Refuses "a highest ratio of $limit accepts nothing" "release-cells\.txt: the highest ratio is not above 1\.00: accepted $([regex]::Escape($limit)) $cell \| $why", "slower than Git: $cell, ratio 1\.25" "accepted $limit $cell | $why"
    }
    foreach ($end in '', ' |', ' | ') {
        Refuses "a line without a reason accepts nothing (it ends with '$end')" "release-cells\.txt: no reason: accepted 1\.30 $cell.*", "slower than Git: $cell, ratio 1\.25" "accepted 1.30 $cell$end"
    }
    Refuses 'the same cell twice fails' "release-cells\.txt: the cell is accepted twice: accepted 1\.40 $cell \| again" "accepted 1.30 $cell | $why", "accepted 1.40 $cell | again"
    foreach ($line in 'accepted', "accepted $cell | $why", "accepted 1,30 $cell | $why", 'accepted 1.30 | the hooks') {
        Refuses "a line that can't be read accepts nothing: $line" "release-cells\.txt: not `"accepted <highest ratio> <cell> \| <reason>`": $([regex]::Escape($line))", "slower than Git: $cell, ratio 1\.25" $line
    }

    # the list of cells changes after the records were made: only what asks for no cell may
    $asked = 'final: yes', 'speed commit files=1000', 'speed switch'
    $accepts = "accepted 1.30 $cell | $why"
    function Get-LaterPreflight([string[]] $Then, [string[]] $Now, [string[]] $Record = @($slow, $fast), [string] $AlsoChanged) {
        Get-ChildItem -LiteralPath $fx.Records -File | Remove-Item   # (an older record with the same cells would count)
        Write-Text $cells (($Then -join "`n") + "`n")
        Invoke-FixtureGit $fx.Repo commit --allow-empty -qam 'the list the records were made with' | Out-Null
        $at = (Invoke-FixtureGit $fx.Repo rev-parse HEAD) -join ''
        Set-SuiteRecord $fx $at; Set-BenchRecord $fx $at $Record
        Write-Text $cells (($Now -join "`n") + "`n")
        if ($AlsoChanged) { [IO.File]::AppendAllText((Join-Path $fx.Repo $AlsoChanged), "# later`n") }
        Invoke-FixtureGit $fx.Repo commit -qam 'the list of the release' | Out-Null
        $fx.Head = (Invoke-FixtureGit $fx.Repo rev-parse HEAD) -join ''
        $result = Invoke-Release $fx $only
        Remove-Item -LiteralPath (Join-Path $fx.Release 'state.json') -ErrorAction Ignore
        $result
    }
    function StillCounts([string] $What, $Result) {
        $notes = [regex]::Matches($Result.Text, '(?m)^\s*(suites|benchmarks): EXCEPTION: the record is of [0-9a-f]{8}, 1 commit\(s\) before HEAD; they change only: packaging/release-cells\.txt\r?$')
        Check $What ($Result.Code -eq 0 -and $notes.Count -eq 2) $Result.Text
    }
    # both records are refused for this reason, and nothing else is wrong
    function CountsNoMore([string] $What, [string] $Reason, $Result) {
        $refused = "for [0-9a-f]{8}: the record of [0-9a-f]{8} does not count: $Reason"
        Test-Problems $What "no record of passed suites $refused", "no benchmark record $refused" $Result
    }
    $later = Get-LaterPreflight $asked ($asked + $accepts)
    StillCounts 'an accepted line added after the records passes, and the notes name the file' $later
    Check 'the cell is judged by the line of HEAD' ($later.Text -match 'slower than Git, accepted: .*, ratio 1\.25, at most 1\.30') $later.Text
    StillCounts 'an accepted line taken away after the records passes' (Get-LaterPreflight ($asked + $accepts) $asked "$cell`t0.90", $fast)
    StillCounts '"final: yes" after the records passes' (Get-LaterPreflight (@('final: no') + $asked[1..2] + $accepts) ($asked + $accepts))
    StillCounts 'other comments and empty lines pass' (Get-LaterPreflight ($asked + $accepts) (@('# later', '') + $asked + '' + $accepts + '# the end'))
    Test-Problems 'a lower limit in HEAD counts, not the one of the records'' commit' "slower than Git: $cell, ratio 1\.25, accepted up to 1\.20" (Get-LaterPreflight ($asked + $accepts) ($asked + "accepted 1.20 $cell | $why"))
    $says = "packaging/release-cells\.txt asks for other cells: '{0}', and in the record's commit '{1}'"
    CountsNoMore 'a cell taken away after the records is refused' ($says -f '\(nothing\)', 'speed switch') (Get-LaterPreflight ($asked + $accepts) ($asked[0..1] + $accepts))
    CountsNoMore 'a cell added after the records is refused' ($says -f 'speed switch a', '\(nothing\)') (Get-LaterPreflight ($asked + $accepts) ($asked + 'speed switch a' + $accepts))
    CountsNoMore 'a cell changed after the records is refused' ($says -f 'speed commit', 'speed commit files=1000') (Get-LaterPreflight ($asked + $accepts) ('final: yes', 'speed commit', 'speed switch', $accepts))
    CountsNoMore 'cells in another order are refused' ($says -f 'speed switch', 'speed commit files=1000') (Get-LaterPreflight ($asked + $accepts) ('final: yes', 'speed switch', 'speed commit files=1000', $accepts))
    CountsNoMore 'a changed cell beside a new accepted line is refused, also when only its case changed' ($says -f 'speed Switch', 'speed switch') (Get-LaterPreflight $asked ('final: yes', 'speed commit files=1000', 'speed Switch', $accepts))
    CountsNoMore 'another file of packaging beside the list is refused' 'later commits change packaging/verify-sums\.sh \(and 0 more\)' (Get-LaterPreflight $asked ($asked + $accepts) -AlsoChanged 'packaging/verify-sums.sh')
    Write-Text $cells "final: yes`nspeed commit files=1000`nspeed switch`n"
    $null = Invoke-FixtureGit $fx.Repo commit -qam 'cells final, and none accepted'
    $fx.Head = (Invoke-FixtureGit $fx.Repo rev-parse HEAD) -join ''
    Set-SuiteRecord $fx $fx.Head; Set-BenchRecord $fx $fx.Head
    $recorded = $fx.Head

    # records of an earlier commit
    Write-Text (Join-Path $fx.Repo 'docs/guide.md') "A better guide.`n"
    [IO.File]::AppendAllText((Join-Path $fx.Repo 'CHANGELOG.md'), "- Added later.`n")
    $null = Invoke-FixtureGit $fx.Repo commit -qam 'Docs only'
    $docs = Expect $fx 'records of an earlier commit count when only docs and the changelog changed since' 0 "EXCEPTION: the record is of $($recorded.Substring(0, 8))" $only
    Check 'the exception names the files' ($docs.Text -match 'they change only: CHANGELOG\.md, docs/guide\.md') $docs.Text
    Remove-Item -LiteralPath (Join-Path $fx.Release 'state.json') -ErrorAction Ignore
    $lib = Join-Path $fx.Repo 'crates/x/src/lib.rs'
    $original = Get-Content -LiteralPath $lib -Raw
    foreach ($case in @(
            @('include_str! of a document', "pub const G: &str = include_str!(`"../../../docs/guide.md`");`n"),
            @('include_str! of the changelog by CARGO_MANIFEST_DIR', "pub const G: &str = include_str!(concat!(env!(`"CARGO_MANIFEST_DIR`"), `"/../../CHANGELOG.md`"));`n"),
            @('#[path] is not needed: include! of a file under docs', "include!(`"../../../docs/table.rs`");`n"),
            @('include_str! of the list of cells', "pub const G: &str = include_str!(`"../../../packaging/release-cells.txt`");`n"))) {
        Write-Text $lib ($original + $case[1])
        $null = Invoke-FixtureGit $fx.Repo commit -qam 'compiles a document'
        $recorded = (Invoke-FixtureGit $fx.Repo rev-parse HEAD) -join ''
        Set-SuiteRecord $fx $recorded; Set-BenchRecord $fx $recorded
        Write-Text (Join-Path $fx.Repo 'docs/guide.md') "Another guide $($case[0]).`n"
        $null = Invoke-FixtureGit $fx.Repo commit -qam 'Docs only again'
        Fails "no exception with $($case[0])" 'documents are compiled into the app'
    }
    Write-Text $lib $original
    foreach ($read in 'docs/guide.md', 'packaging/release-cells.txt') {
        Write-Text (Join-Path $fx.Repo 'crates/x/build.rs') "fn main() { println!(`"cargo:rerun-if-changed=../../$read`"); }`n"
        Invoke-FixtureGit $fx.Repo add -A | Out-Null
        $null = Invoke-FixtureGit $fx.Repo commit -qm 'a build script reads a document'
        $recorded = (Invoke-FixtureGit $fx.Repo rev-parse HEAD) -join ''
        Set-SuiteRecord $fx $recorded; Set-BenchRecord $fx $recorded
        Write-Text (Join-Path $fx.Repo 'docs/guide.md') "Once more, beside $read.`n"
        $null = Invoke-FixtureGit $fx.Repo commit -qam 'Docs only, a third time'
        Fails "no exception with a build script that names $read" 'documents are compiled into the app'
    }
    Write-Text (Join-Path $fx.Repo 'crates/x/src/more.rs') "// code after the record`n"
    $null = Invoke-FixtureGit $fx.Repo commit -qam 'Code'
    Fails 'the record of an earlier commit does not count after a code change' 'later commits change crates/x/src/more\.rs'

    # -------------------------------------------------------------------------------- the chain
    Write-Host 'every stage: it fails, is fixed, and the run resumes'
    $fx = New-Fixture 'chain'
    $start = Get-RemoteRefs $fx
    $null = Expect $fx 'without a switch it stops before the push' 2 '\[4/15\] push: stopped\.[\s\S]*-ApprovePush' @{ Run = $true }
    Check 'nothing was pushed' ((Get-RemoteRefs $fx) -eq $start)

    # sweep: a restart is needed after removing a hit from the commits
    $hit = New-Fixture 'sweep'
    Write-Text (Join-Path $hit.Repo 'crates/x/src/who.rs') "// written by $planted`n"
    Write-Text (Join-Path $hit.Repo 'crates/x/src/test.rs') "// test@example.invalid, x@host.example, C:\Users\Ada\repo, /home/a/x`n"
    Invoke-FixtureGit $hit.Repo add -A | Out-Null
    $null = Invoke-FixtureGit $hit.Repo commit -qm 'who'
    $hit.Head = (Invoke-FixtureGit $hit.Repo rev-parse HEAD) -join ''
    Set-SuiteRecord $hit $hit.Head; Set-BenchRecord $hit $hit.Head
    $swept = Expect $hit 'a private word in an outgoing commit stops the sweep, naming the file' 1 'commit [0-9a-f]{8}, crates/x/src/who\.rs: private-pattern' $all
    Check 'the word itself is not printed' ($swept.Text -notmatch [regex]::Escape($planted)) $swept.Text
    Check 'reserved addresses and made-up user folders are no hit' ($swept.Text -notmatch 'test\.rs') $swept.Text
    $accepted = Join-Path $hit.Repo 'artifacts/handoff/privacy-accepted.txt'
    Write-Text $accepted "# public text`n$planted`n"
    $null = Expect $hit 'text on the accepted list passes the sweep' 0 'sweep-commits: done' (With @{ Restart = $true; Through = 'sweep-commits' })
    Remove-Item -LiteralPath $accepted
    # put together here, so that this file is no hit itself
    Write-Text (Join-Path $hit.Release 'notes.md') "Write to someone$([char]64)real-domain.net.`n"
    $null = Expect $hit 'an address in the notes stops the sweep' 1 'notes\.md line \d+: address' (With @{ Restart = $true; Through = 'sweep-commits' })
    Invoke-FixtureGit $hit.Repo reset -q --hard HEAD~1 | Out-Null
    $hit.Head = (Invoke-FixtureGit $hit.Repo rev-parse HEAD) -join ''
    Set-SuiteRecord $hit $hit.Head; Set-BenchRecord $hit $hit.Head
    Write-Text (Join-Path $hit.Release 'notes.md') "Fixed one thing.`n"
    $null = Expect $hit 'after removing it, -Restart goes through' 0 'sweep-commits: done' (With @{ Restart = $true; Through = 'sweep-commits' })
    # what an earlier -Restart of the same second set aside keeps its name (made here for the next two minutes)
    $now = Get-Date
    foreach ($second in 0..120) { Write-Text (Join-Path $hit.Release "state.json.$($now.AddSeconds($second).ToString('yyyyMMdd-HHmmss'))") "earlier`n" }
    $null = Expect $hit 'a -Restart whose set-aside name is taken takes another' 0 'sweep-commits: done' (With @{ Restart = $true; Through = 'sweep-commits' })

    # push: notes.md is looked at again, however long ago the preflight passed
    $notes = Join-Path $fx.Release 'notes.md'
    $written = [IO.File]::ReadAllText($notes)
    Write-Text $notes "$written`nSpeed: TO FILL`n"
    $null = Expect $fx 'a place left to fill in notes.md stops the push' 1 'notes\.md still has a place to fill: Speed: TO FILL' @{ Run = $true; ApprovePush = $true; Through = 'push' }
    Check 'the remote''s main did not move' ((Get-RemoteRefs $fx) -eq $start)
    Write-Text $notes $written

    # push: the remote moved
    $moved = Join-Path $fx.Folder 'other'
    & git clone -q $fx.Remote $moved
    Write-Text (Join-Path $moved 'elsewhere.txt') "x`n"
    Invoke-FixtureGit $moved add -A | Out-Null
    Invoke-FixtureGit $moved commit -qm 'Elsewhere' | Out-Null
    Invoke-FixtureGit $moved push -q origin main | Out-Null
    $afterMove = Get-RemoteRefs $fx
    $null = Expect $fx 'push refuses a remote that moved (no --force)' 1 'would not be a fast-forward' $all
    Check 'the remote keeps what it had' ((Get-RemoteRefs $fx) -eq $afterMove)
    Invoke-FixtureGit $moved push -q --force origin HEAD~1:main | Out-Null

    # ci
    Set-World $fx { param($w) $w.runs[0].conclusion = 'failure' }
    $null = Expect $fx 'a failed CI run stops at ci' 1 "CI failed: Rust ended 'failure'" $all
    Check 'the push happened' ((Get-RemoteRefs $fx) -match "refs/heads/main $($fx.Head)")
    Set-World $fx { param($w) $w.runs = @($w.runs | Where-Object { $_.databaseId -ne 101 }) }
    $null = Expect $fx 'a CI run that is missing is not success' 1 'Rust has not started' $all
    $null = Expect $fx '-Restart is refused after the push' 1 '-Restart is refused' (With @{ Restart = $true })
    Set-World $fx

    # tag
    Invoke-FixtureGit $moved tag $tag | Out-Null
    Invoke-FixtureGit $moved push -q origin "refs/tags/$tag" | Out-Null
    $null = Expect $fx 'a tag elsewhere on the remote stops; it is not moved' 1 'at another commit' $all
    Check 'the remote tag is as it was' ((Get-RemoteRefs $fx) -match "refs/tags/$tag (?!$($fx.Head))")
    Invoke-FixtureGit $moved push -q origin ":refs/tags/$tag" | Out-Null

    # packages
    Set-World $fx { param($w) $w.runs[1].conclusion = 'failure' }
    $null = Expect $fx 'failed packages stop at packages' 1 "the packages failed: rust-packages\.yml ended 'failure'" $all
    Check 'the tag is on the remote' ((Get-RemoteRefs $fx) -match "refs/tags/$tag ")
    Set-World $fx

    # assemble
    Add-Content -LiteralPath (Join-Path $fx.Artifacts "rust-packages-macos-arm64\SimpleGitDesktop-$version-osx-arm64.dmg") 'damaged'
    $null = Expect $fx 'a package that does not match its SHA256SUMS stops at assemble' 1 'publish-release\.ps1: The artifacts do not hold' $all
    New-Artifacts $fx.Artifacts "built by $planted"

    # sweep-packages
    $found = Expect $fx 'a private word inside a package stops at the package sweep' 1 'sweep of the packages found[\s\S]*amd64\.deb > \S*readme line 1: private-pattern' $all
    Check 'the word itself is not printed' ($found.Text -notmatch [regex]::Escape($planted)) $found.Text
    Check 'no release was created' (-not (Get-Calls $fx '^release create'))
    New-Artifacts $fx.Artifacts
    Remove-Item -Recurse -Force -LiteralPath (Join-Path $fx.Release 'assets')
    $state = Get-Content -LiteralPath (Join-Path $fx.Release 'state.json') -Raw | ConvertFrom-Json -AsHashtable
    $state.stages.Remove('assemble')
    Write-Text (Join-Path $fx.Release 'state.json') ($state | ConvertTo-Json -Depth 6)

    # prerelease: notes.md edited after the tag is out
    foreach ($edit in @(@("$written`nSpeed: TO FILL`n", 'notes\.md still has a place to fill: Speed: TO FILL'), @(('x' * 125001), 'has 125001 characters'))) {
        Write-Text $notes $edit[0]
        $null = Expect $fx "an edit after the tag stops at prerelease: $($edit[1])" 1 $edit[1] $all
        Check 'no release was created' (-not (Get-Calls $fx '^release create'))
    }
    Write-Text $notes $written

    # prerelease: the corrected text goes on
    Set-World $fx { param($w) $w.fail['release create'] = 1 }
    $null = Expect $fx 'a failed release create stops' 1 'release create[\s\S]*failed' $all
    Check 'it was tried once' (@(Get-Calls $fx '^release create').Count -eq 1)
    Set-World $fx { param($w) $w.releases = @(@{ tagName = $tag; isLatest = $false; isPrerelease = $true; isDraft = $false; assets = @(@{ name = 'something.else'; size = 1 }); sums = '' }) }
    $null = Expect $fx 'a release with other files is left alone' 1 'exists with other files' $all
    Check 'nothing was created over it' (@(Get-Calls $fx '^release create').Count -eq 1)
    Set-World $fx { param($w) $w.releases = @() }

    # smoke
    Set-World $fx { param($w) $w.smoke = 'failure' }
    $null = Expect $fx 'a failed smoke test stops before latest' 1 'release smoke test failed' $all
    Check 'the release is still a pre-release' (-not (Get-Calls $fx '^release edit'))

    # the released files are compared by SHA-256, not by name and size alone
    $dmg = "SimpleGitDesktop-$version-osx-arm64.dmg"
    Set-World $fx { param($w) foreach ($asset in $w.releases[0].assets) { if ($asset.name -eq $dmg) { $asset.digest = 'sha256:' + ('0' * 64) } } }
    $null = Expect $fx 'an asset of the same name and size with another digest stops' 1 'osx-arm64\.dmg is not the checked file: another SHA-256' $all
    Set-World $fx { param($w) foreach ($asset in $w.releases[0].assets) { $asset.Remove('digest') } }
    $null = Expect $fx 'without a digest the assets are downloaded and hashed' 1 'prerelease: done \([\s\S]*release smoke test failed' $all
    Check 'every asset was downloaded' (@(Get-Calls $fx '^release download .* --pattern \S+ ').Count -eq 9) ((Get-Calls $fx '^release download') -join "`n")
    $released = Join-Path "$($fx.World).assets" $dmg
    $kept = [IO.File]::ReadAllText($released)
    [IO.File]::WriteAllText($released, $kept.ToUpperInvariant())
    $null = Expect $fx 'a downloaded asset with other bytes stops' 1 'osx-arm64\.dmg is not the checked file: another SHA-256' $all
    [IO.File]::WriteAllText($released, $kept)

    # a full release this run did not make is not adopted
    $stateFile = Join-Path $fx.Release 'state.json'
    $state = Get-Content -LiteralPath $stateFile -Raw | ConvertFrom-Json -AsHashtable
    $state.stages.Remove('prerelease')
    Write-Text $stateFile ($state | ConvertTo-Json -Depth 6)
    Set-World $fx { param($w) $w.releases[0].isPrerelease = $false; $w.releases[0].isLatest = $true }
    $creates = @(Get-Calls $fx '^release create').Count
    $null = Expect $fx 'a full release that this run did not make stops at prerelease' 1 'a full release of \S+ exists that this run did not make' $all
    Check 'it was neither created again nor edited' (@(Get-Calls $fx '^release create').Count -eq $creates -and -not (Get-Calls $fx '^release edit'))
    Set-World $fx { param($w) $w.releases[0].isPrerelease = $true; $w.releases[0].isLatest = $false }
    $null = Expect $fx 'as a pre-release with these files it is adopted' 1 'prerelease: done[\s\S]*release smoke test failed' $all
    Check 'without a second create' (@(Get-Calls $fx '^release create').Count -eq $creates)

    Set-World $fx { param($w) foreach ($run in $w.runs) { if ($run.workflow -eq 'release-smoke.yml') { $run.conclusion = 'success' } } }

    # latest
    Set-World $fx { param($w) $w.fail['release edit'] = 1 }
    $null = Expect $fx 'a failed release edit stops' 1 'gh release edit .* failed' $all
    Set-World $fx
    $null = Expect $fx 'without -ApproveLatest it stops before latest' 2 'latest: stopped' @{ Run = $true; ApprovePush = $true; ApproveTag = $true; ApprovePrerelease = $true }

    # store
    $msix = Join-Path $fx.Release "assets\store\SimpleGitDesktop-$version-win-x64.msix"
    Move-Item -LiteralPath $msix -Destination "$msix.away"
    $null = Expect $fx 'a missing MSIX stops at store' 1 'expected one MSIX' $all
    Move-Item -LiteralPath "$msix.away" -Destination $msix

    # install
    $null = Expect $fx 'without -ApproveInstall it stops before the install' 2 'install: stopped' (With @{ ApproveInstall = $false })
    Check 'nothing was installed' (-not (Get-Calls $fx '^msiexec /i'))
    $copy = Join-Path $root "$appName.exe"
    Copy-Item -LiteralPath (Join-Path $env:SystemRoot 'System32\PING.EXE') -Destination $copy
    $app = Start-Process -FilePath $copy -ArgumentList '-n', '600', '127.0.0.1' -PassThru -NoNewWindow -RedirectStandardOutput (Join-Path $root 'app.log')
    $null = Expect $fx 'a running app stops the install, which names it and asks' 1 "the app is running \(process $($app.Id)\)[\s\S]*Ask the owner to close it" $all
    Check 'the app still runs and nothing was installed' (-not $app.HasExited -and -not (Get-Calls $fx '^msiexec /i'))
    Stop-Process -Id $app.Id -Force
    $app.WaitForExit()
    $env:FAKE_MSIEXEC_EXIT = '1603'
    $null = Expect $fx 'a failed msiexec stops' 1 'exit code 1603' $all
    $env:FAKE_MSIEXEC_EXIT = '3010'
    $null = Expect $fx 'an install that waits for a restart stops' 1 'waiting for a restart' $all
    $env:FAKE_MSIEXEC_EXIT = $null
    Check 'the install command keeps Windows from closing apps' ((Get-Calls $fx '^msiexec /i' | Select-Object -First 1) -match '/qn /norestart MSIRESTARTMANAGERCONTROL=Disable /l\*v ')

    # verify-installed
    $env:FAKE_VERSION = 'Simple Git Desktop 0.0.1'
    $null = Expect $fx 'another version installed stops at verify-installed' 1 'the installed app says' $all
    $env:FAKE_VERSION = $null
    Write-Text (Join-Path $fx.Installed 'SimpleGitDesktop.exe.has-git') "x`n"
    $null = Expect $fx 'a program with the Git runner stops' 1 'carries the code that starts Git' $all
    Remove-Item -LiteralPath (Join-Path $fx.Installed 'SimpleGitDesktop.exe.has-git')
    $env:FAKE_GATE_EXIT = '3'
    $null = Expect $fx 'a gate that is not PASS stops' 1 'process gate did not pass for startup \(exit 3' $all
    $env:FAKE_GATE_EXIT = $null

    # -------------------------------------------------------------------------------- the end, and again
    $done = Expect $fx 'the run ends with every stage done' 0 '\[15/15\] verify-installed: done' $all
    Check 'the gate ran five scenarios in the last run' ((Get-Calls $fx '^gate ' | Select-Object -Last 5) -join ',' -eq 'gate startup,gate refresh,gate history,gate select-file,gate selfcheck:shell') ((Get-Calls $fx '^gate ') -join "`n")
    $release = (Get-Content -LiteralPath $fx.World -Raw | ConvertFrom-Json).releases[0]
    Check 'the release is the latest, with nine files and no MSIX' ($release.isLatest -and -not $release.isPrerelease -and @($release.assets).Count -eq 9 -and -not @($release.assets | Where-Object name -like '*.msix'))
    Check 'main and the tag are at the released commit' ((Get-RemoteRefs $fx) -match "refs/heads/main $($fx.Head)" -and (Invoke-FixtureGit $fx.Remote rev-parse "$tag^{commit}") -eq $fx.Head)
    Check 'the MSIX is put aside' (Test-Path -LiteralPath (Join-Path $fx.Release "store\SimpleGitDesktop-$version-win-x64.msix"))
    $refs = Get-RemoteRefs $fx
    $count = @(Get-Calls $fx $outwardCalls).Count
    $again = Expect $fx 'running again does nothing' 0 '\[15/15\] verify-installed: done \(' $all
    Check 'all 15 stages say done' ([regex]::Matches($again.Text, '(?m)^\[\d+/15\] \S+: done \(').Count -eq 15) $again.Text
    Check 'no further outward call, and the remote is unchanged' (@(Get-Calls $fx $outwardCalls).Count -eq $count -and (Get-RemoteRefs $fx) -eq $refs)
    Write-Text (Join-Path $fx.Repo 'docs/guide.md') "After the release.`n"
    $null = Invoke-FixtureGit $fx.Repo commit -qam 'Work goes on'
    $null = Expect $fx 'a finished release stays done after further commits' 0 '\[15/15\] verify-installed: done \(' $all
    $null = Expect $fx 'and needs no switch' 0 '\[15/15\] verify-installed: done \(' @{ Run = $true }
    Check 'no forbidden gh call in any run' (-not (Get-ChildItem -LiteralPath $root -Recurse -Filter 'world.json.log' | Select-String -SimpleMatch 'FORBIDDEN'))

    # -------------------------------------------------------------------------------- guards and the benchmark record
    Write-Host 'guards, -RecordBenchmarks'
    $null = Expect $fx 'some tools replaced, not all: refused' 1 'all must be' @{ Run = $true; GateScript = $null }
    Invoke-FixtureGit $fx.Repo remote set-url origin 'https://example.com/x.git' | Out-Null
    $null = Expect $fx 'replaced tools with a remote that is not a temporary folder: refused' 1 'must be a folder under the temporary folder' @{ Run = $true }
    Invoke-FixtureGit $fx.Repo remote set-url origin $fx.Remote | Out-Null
    $null = Expect $fx 'a version that is not one: refused' 1 'is not <major>' @{ Version = 'latest' }

    # publish-release.ps1 by itself: a run that failed still has artifacts, and no release is made from them
    Set-World $fx { param($w) $w.runs[1].conclusion = 'failure' }
    $env:FAKE_GH_WORLD = $fx.World
    $creates = @(Get-Calls $fx '^release create').Count
    $publish = @{ Tag = $tag; NotesFile = (Join-Path $fx.Release 'notes.md'); RunId = '200'; GhPath = (Join-Path $fx.Folder 'gh\gh.ps1'); OutputDirectory = (Join-Path $fx.Folder 'refused'); Create = $true }
    $said = try { & (Join-Path $fx.Repo 'packaging/publish-release.ps1') @publish *>&1 | Out-String } catch { $_.Exception.Message }
    Check 'publish-release.ps1 -Create refuses a run that did not succeed' ($said -match 'not a success: no release is made' -and @(Get-Calls $fx '^release create').Count -eq $creates) $said
    Set-World $fx

    $logs = Join-Path $root 'logs'
    $commit = 'a' * 40
    Write-Text (Join-Path $logs 'commit.txt') "$commit`n"
    Write-Text (Join-Path $logs '01-a.valid.log') @"
running 1 test
test a ... EVIDENCE|speed commit|files=1000 staged=10 pairs=9 git_ms=10.0 ours_ms=5.0 ratio=0.50 git_range=1.0-2.0
EVIDENCE|speed commit|files=1000 staged=10 pairs=9 git_ms=10.0 ours_ms=7.0 ratio=0.70
EVIDENCE|speed switch 10 changed files in 1000|pairs=18 git 12 ms; ours 9 ms; ratio 0.75; in turns
EVIDENCE|speed stash-push untracked files=1000 pairs=9 git_ms=20 ours_ms=24 ratio=1.20
EVIDENCE|reopen small count pairs=9 git_ms=8.0 ours_ms=2.0 ratio=0.25
MATRIX files=1000 attrs=none round 0: engine 1.00s, git 2.00s, ratio 0.50
MATRIX-SUMMARY files=1000 attrs=none: median engine 1.00s, git 2.00s, pairs=9 ratio 0.50
EVIDENCE|speed worktree-remove (debug build: worst ratio 2.00, limit 1.5 not applied)
"@
    $recorded = Expect $fx '-RecordBenchmarks makes the record from the logs' 0 'Recorded 5 cells' @{ RecordBenchmarks = $logs }
    $made = Get-Content -LiteralPath (Join-Path $fx.Records "bench-$commit.txt") -Raw
    Check 'the worst ratio of a repeated cell counts' ($made -match "speed commit files=1000 staged=10`t0\.70\n") $made
    Check 'the other benches are read' ($made -match "speed switch 10 changed files in 1000`t0\.75" -and $made -match "reopen small count`t0\.25" -and $made -match "clone files=1000 attrs=none`t0\.50") $made
    Check 'cells above 1.00 are named' ($recorded.Text -match 'above 1\.00: speed stash-push untracked files=1000') $recorded.Text
    Write-Text (Join-Path $logs '02-b.valid.log') "EVIDENCE|speed commit|files=1000 staged=10 pairs=1 git_ms=10.0 ours_ms=5.0 ratio=0.50 (functional run, not a measurement)`n"
    $null = Expect $fx 'a functional run makes no record' 1 'not a measurement' @{ RecordBenchmarks = $logs }
    Write-Text (Join-Path $logs '02-b.valid.log') "EVIDENCE|speed stash-push tracked files=1000 git_ms=20 ours_ms=10 ratio=0.50`n"
    $null = Expect $fx 'a line without a pair count makes no record' 1 'without a pair count: speed stash-push tracked' @{ RecordBenchmarks = $logs }
    Write-Text (Join-Path $logs '02-b.valid.log') "PULL-SUMMARY files=6000 attrs=none change=small: median engine 1.00s, git 2.00s, pairs=3 ratio 0.50 (functional run, not a measurement)`n"
    $null = Expect $fx 'a short run of the clone and pull benches makes no record' 1 'not a measurement: PULL-SUMMARY' @{ RecordBenchmarks = $logs }
} finally {
    if ($app -and -not $app.HasExited) { Stop-Process -Id $app.Id -Force }
    foreach ($name in $savedEnvironment.Keys) { [Environment]::SetEnvironmentVariable($name, $savedEnvironment[$name]) }
    if ($Keep) { Write-Host "kept: $root" }
    elseif (Test-Path -LiteralPath $root) { Start-Sleep -Milliseconds 500; Remove-Item -Recurse -Force -LiteralPath $root -ErrorAction Continue }
}
Write-Host ''
Write-Host "--- $($script:checks - $script:failures) passed, $script:failures failed"
if ($script:failures) { exit 1 }
exit 0
