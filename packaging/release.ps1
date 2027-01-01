#requires -Version 7.4
<#
.SYNOPSIS
  Runs a release of the Rust edition in stages (docs/PACKAGING.md, "Publishing a release"). By default it only shows
  what each stage would do.

.DESCRIPTION
  Stages, in order: preflight, notes, sweep-commits, push*, ci, tag*, packages, assemble, sweep-packages, prerelease*,
  smoke, latest*, store, install*, verify-installed. A stage marked * changes what others can see, or this PC, and runs
  only with its own switch. Without -Run nothing is done: the read-only checks run and every stage says what it would do.

  A state file (artifacts/release/v<version>/state.json) records what is done, for which commit. Running again goes on
  from there, and a finished stage does nothing. No outward action is retried, no tag is moved or deleted, no release is
  deleted, the GitHub token is never read, and a running app is never closed.

  Exit code: 0 done as far as asked, 2 stopped before a stage that needs its switch, 1 a stage failed.

.EXAMPLE
  pwsh packaging/release.ps1 -Version 1.0.0-rc.2
  pwsh packaging/release.ps1 -Version 1.0.0-rc.2 -Run -ApprovePush
  pwsh packaging/release.ps1 -Version 1.0.0-rc.2 -RecordBenchmarks artifacts/nogit/perf/night-1230
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Version,
    [switch] $Run,
    [switch] $ApprovePush,
    [switch] $ApproveTag,
    [switch] $ApprovePrerelease,
    [switch] $ApproveLatest,
    [switch] $ApproveInstall,
    # The exact names of the suite steps that passed only on their second try (preflight prints them).
    [string[]] $AcceptFlaky = @(),
    [string] $Through,
    # Sets the state of an earlier attempt aside. Refused once something outward has happened.
    [switch] $Restart,
    # Instead of releasing: makes the benchmark record from a folder of the benchmark runner's logs.
    [string] $RecordBenchmarks,

    [string] $Repository,
    [string] $Remote = 'origin',
    [string] $GhConfigDir,
    [string] $Records,
    [string] $PrivacyPattern,
    # Text the private pattern may match, one regular expression a line: the project's public names (a copyright line).
    [string] $PrivacyAccepted,
    [string] $StoreDirectory,
    [int] $PollSeconds = 60,
    [double] $WaitMinutes = -1,

    # Tools. The defaults are the real ones. test-release.ps1 replaces all of them together, and then the remote must be a
    # folder under the temporary folder, so that a test cannot reach GitHub or install anything.
    [string] $GhPath,
    [string] $MsiexecPath,
    [string] $InstallDirectory,
    [string] $ProcessName,
    [string] $ProbeTools,
    [string] $GateScript,
    [string] $FixtureScript,
    [string] $LicenceCheck,
    [string] $VersionScript
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$PSNativeCommandUseErrorActionPreference = $false

$toolNames = 'GhPath', 'MsiexecPath', 'InstallDirectory', 'ProcessName', 'ProbeTools', 'GateScript', 'FixtureScript',
    'LicenceCheck', 'VersionScript'
$replaced = @($toolNames | Where-Object { $PSBoundParameters.ContainsKey($_) })
$testing = $replaced.Count -gt 0

if (-not $Repository) { $Repository = Join-Path $PSScriptRoot '..' }
$Repository = (Resolve-Path -LiteralPath $Repository).Path
$tag = "v$Version"
$releaseFolder = Join-Path $Repository "artifacts/release/$tag"
$assets = Join-Path $releaseFolder 'assets'
$files = Join-Path $assets 'files'
$notesPath = Join-Path $releaseFolder 'notes.md'
$statePath = Join-Path $releaseFolder 'state.json'
if (-not $Records) { $Records = Join-Path $Repository 'artifacts/nogit/suites/records' }
if (-not $PrivacyPattern) { $PrivacyPattern = Join-Path $Repository 'artifacts/handoff/privacy-pattern.txt' }
if (-not $PrivacyAccepted) { $PrivacyAccepted = Join-Path $Repository 'artifacts/handoff/privacy-accepted.txt' }
if (-not $StoreDirectory) { $StoreDirectory = Join-Path $releaseFolder 'store' }
if (-not $GhConfigDir) {
    $GhConfigDir = if ($env:GH_CONFIG_DIR) { $env:GH_CONFIG_DIR } else { Join-Path $env:USERPROFILE '.local-secrets\gh-simple-git-desktop' }
}
if (-not $testing) {
    $GhPath = Join-Path $GhConfigDir 'bin\gh.exe'
    $MsiexecPath = Join-Path $env:SystemRoot 'System32\msiexec.exe'
    $registered = (Get-ItemProperty -Path 'HKCU:\Software\SimpleGitDesktop' -Name InstallFolder -ErrorAction SilentlyContinue)
    $InstallDirectory = if ($registered) { $registered.InstallFolder.TrimEnd('\') } else { Join-Path $env:LOCALAPPDATA 'Programs\Simple Git Desktop' }
    $ProcessName = 'SimpleGitDesktop'
    $ProbeTools = Join-Path $Repository 'artifacts/nogit/proof/probe-tools'
    $GateScript = Join-Path $Repository 'tools/nogit/run-gate.ps1'
    $FixtureScript = Join-Path $Repository 'tools/nogit/new-fixture.ps1'
}

class StageFailure : System.Exception {
    [string] $Next
    StageFailure([string] $reason, [string] $next) : base($reason) { $this.Next = $next }
}
function Fail([string] $Reason, [string] $Next = 'Fix it and run the same command again.') { throw [StageFailure]::new($Reason, $Next) }
function Say([string] $Text) { Write-Host $Text }

# ------------------------------------------------------------------------------------------------ git and gh

function Invoke-Git {
    $output = & git -C $Repository @args 2>&1
    if ($LASTEXITCODE -ne 0) { Fail "git $($args -join ' ') failed ($LASTEXITCODE): $($output -join ' ')" }
    @($output | ForEach-Object { [string]$_ })
}
function Test-GitSuccess { & git -C $Repository @args *> $null; $LASTEXITCODE -eq 0 }
function Get-Head { @(Invoke-Git rev-parse HEAD)[0] }
function Invoke-Gh {
    $output = & $GhPath @args
    if ($LASTEXITCODE -ne 0) { Fail "gh $($args -join ' ') failed ($LASTEXITCODE)" }
    $output
}
function Get-GhJson { $text = (Invoke-Gh @args) -join "`n"; if ($text.Trim()) { $text | ConvertFrom-Json } }

# The commit a reference of the remote points at (a tag: the commit behind it), or $null.
function Get-RemoteCommit([string] $Reference) {
    $lines = @(Invoke-Git ls-remote $Remote $Reference "$Reference^{}" | Where-Object { $_ -match '^[0-9a-f]{40}\s' })
    if (-not $lines) { return $null }
    $peeled = @($lines | Where-Object { $_.EndsWith('^{}') })
    (($peeled + $lines)[0] -split '\s+')[0]
}

function Invoke-Push([string] $Refspec) {
    # The token stays with gh: Git asks it through the credential helper, and no other helper is consulted.
    $helper = "!'$($GhPath -replace '\\', '/')' auth git-credential"
    $output = & git -C $Repository -c credential.helper= -c "credential.helper=$helper" push $Remote $Refspec 2>&1
    if ($LASTEXITCODE -ne 0) {
        Fail "git push $Remote $Refspec failed ($LASTEXITCODE): $(@($output | ForEach-Object { [string]$_ }) -join ' ')" 'Nothing is retried. Look at the remote, then run the command again.'
    }
}

function Get-GitRoot { Split-Path (Split-Path (Split-Path ((& git --exec-path) -replace '/', '\'))) }

# ------------------------------------------------------------------------------------------------ records

$cellList = 'packaging/release-cells.txt'

# The files of the repository that compile a document of docs/, CHANGELOG.md or the list of cells into the app.
function Get-CompiledDocuments {
    $balanced = '(?<![A-Za-z_])(include_str|include_bytes|include)!\s*\((?>[^()]+|\((?<d>)|\)(?<-d>))*(?(d)(?!))\)'
    foreach ($source in Invoke-Git ls-files '--' '*.rs') {
        $path = Join-Path $Repository $source
        if (-not (Test-Path -LiteralPath $path)) { continue }
        $text = [IO.File]::ReadAllText($path)
        if ((Split-Path $source -Leaf) -eq 'build.rs' -and $text -match '"[^"\r\n]*(docs[/\\]|CHANGELOG|release-cells)[^"\r\n]*"|"docs"') { "$source (a build script that names docs, the changelog or the list of cells)" }
        foreach ($match in [regex]::Matches($text, $balanced)) {
            $literals = @([regex]::Matches($match.Value, '"([^"]*)"') | ForEach-Object { $_.Groups[1].Value } | Where-Object { $_ -notmatch '^(CARGO_MANIFEST_DIR|OUT_DIR)$' })
            if (-not $literals -or $match.Value -match 'OUT_DIR') { continue }
            $base = Split-Path $path
            if ($match.Value -match 'CARGO_MANIFEST_DIR') {
                while ($base.Length -gt $Repository.Length -and -not (Test-Path -LiteralPath (Join-Path $base 'Cargo.toml'))) { $base = Split-Path $base }
            }
            $target = [IO.Path]::GetFullPath((Join-Path $base (($literals -join '').TrimStart('/', '\'))))
            $relative = [IO.Path]::GetRelativePath($Repository, $target) -replace '\\', '/'
            if ($relative -like 'docs/*' -or $relative -in 'CHANGELOG.md', $cellList) { "$source (includes $relative)" }
        }
    }
}

# The lines of release-cells.txt by what they are: Asked (the cells a record must have), Accepted and Final. Comments and
# empty lines are none of them.
function Split-CellList([string[]] $Lines) {
    $said = @($Lines | Where-Object { $_ } | ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') })
    $final = @($said | Where-Object { $_ -like 'final:*' })
    $accepted = @($said | Where-Object { $_ -match '^accepted(\s|$)' })
    [pscustomobject]@{ Asked = @($said | Where-Object { $_ -notin $final -and $_ -notin $accepted }); Accepted = $accepted; Final = $final }
}

# Why the list of cells asks for something else in $Head than in $Commit; nothing when the cells are the same, line by line.
function Get-AskedChange([string] $Commit, [string] $Head) {
    $asked = foreach ($at in $Commit, $Head) {
        $lines = @(if (Test-GitSuccess cat-file -e "${at}:$cellList") { Invoke-Git show "${at}:$cellList" })
        , @((Split-CellList $lines).Asked)
    }
    for ($i = 0; $i -lt [Math]::Max($asked[0].Count, $asked[1].Count); $i++) {
        $then, $now = foreach ($cells in $asked) { if ($i -lt $cells.Count) { $cells[$i] } else { '(nothing)' } }
        if ($then -cne $now) { return "$cellList asks for other cells: '$now', and in the record's commit '$then'" }
    }
}

# The record for HEAD: of HEAD itself, or of an earlier commit when everything after it changes only CHANGELOG.md, files
# under docs/ and lines of the list of cells that ask for none, and none of those files is compiled into the app. Returns
# the record and the exception to print.
function Find-Record([string] $Prefix, [string] $Head) {
    $exact = Join-Path $Records "$Prefix$Head.txt"
    if (Test-Path -LiteralPath $exact) { return [pscustomobject]@{ Path = $exact; Commit = $Head; Exception = $null; Refusal = $null } }
    $refusal = $null
    $nearest = [int]::MaxValue
    $best = $null
    foreach ($file in @(Get-ChildItem -LiteralPath $Records -Filter "$Prefix*.txt" -File -ErrorAction SilentlyContinue)) {
        if ($file.Name -notmatch "^$Prefix([0-9a-f]{40})\.txt$") { continue }
        $commit = $Matches[1]
        if (-not (Test-GitSuccess merge-base --is-ancestor $commit $Head)) { continue }
        $distance = [int]@(Invoke-Git rev-list --count "$commit..$Head")[0]
        $changed = @(Invoke-Git diff --name-only --no-renames $commit $Head)
        $other = @($changed | Where-Object { $_ -cnotin 'CHANGELOG.md', $cellList -and $_ -notlike 'docs/*' })
        $why = $null
        if ($other) { $why = "later commits change $($other[0]) (and $($other.Count - 1) more)" }
        elseif ($changed -ccontains $cellList) { $why = Get-AskedChange $commit $Head }
        if (-not $why) {
            $compiled = @(Get-CompiledDocuments)
            if ($compiled) { $why = "documents are compiled into the app, $($compiled[0])" }
        }
        if ($why) {
            # the message is about the nearest record
            if ($distance -lt $nearest) { $nearest = $distance; $refusal = "the record of $($commit.Substring(0, 8)) does not count: $why" }
            continue
        }
        if (-not $best -or $distance -lt $best.Distance) {
            $best = [pscustomobject]@{ Path = $file.FullName; Commit = $commit; Distance = $distance; Refusal = $null
                Exception = "EXCEPTION: the record is of $($commit.Substring(0, 8)), $distance commit(s) before HEAD; they change only: $($changed -join ', ')" }
        }
    }
    if ($best) { return $best }
    [pscustomobject]@{ Path = $null; Commit = $null; Exception = $null; Refusal = $refusal }
}

function Read-Values([string] $Path) {
    $values = @{}
    foreach ($line in Get-Content -LiteralPath $Path) { if ($line -match '^([a-z]+)=(.*)$') { $values[$Matches[1]] = $Matches[2].Trim() } }
    $values
}

# cell -> ratio, from "cell<TAB>ratio" lines.
function Read-BenchmarkRecord([string] $Path) {
    $cells = @{}
    foreach ($line in Get-Content -LiteralPath $Path) {
        if ($line -match "^([^\t]+)\t([0-9]+(?:\.[0-9]+)?)$") { $cells[$Matches[1]] = [double]::Parse($Matches[2], [cultureinfo]::InvariantCulture) }
    }
    $cells
}

# The cells that may be slower than Git in this release, from the "accepted" lines of release-cells.txt: Accepted (Cell,
# Limit, Reason) and Problems. A line that says less than it has to accepts nothing.
function Read-AcceptedCells([string[]] $Lines) {
    $accepted = [System.Collections.Generic.List[object]]::new()
    $problems = [System.Collections.Generic.List[string]]::new()
    $named = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($line in $Lines) {
        if ($line -notmatch '^accepted\s+(?<limit>[0-9]+(?:\.[0-9]+)?)\s+(?<cell>[^|]*[^|\s])\s*(?:\|(?<reason>.*))?$') {
            $problems.Add("release-cells.txt: not `"accepted <highest ratio> <cell> | <reason>`": $line")
            continue
        }
        $cell = $Matches['cell']
        $reason = "$($Matches['reason'])".Trim()
        $limit = [double]::Parse($Matches['limit'], [cultureinfo]::InvariantCulture)
        $faults = @(
            if (-not $named.Add($cell)) { 'the cell is accepted twice' }
            if (-not $reason) { 'no reason' }
            if ($limit -le 1.0) { 'the highest ratio is not above 1.00' }
        )
        if ($faults) { $problems.Add("release-cells.txt: $($faults -join ', '): $line") }
        else { $accepted.Add([pscustomobject]@{ Cell = $cell; Limit = $limit; Reason = $reason }) }
    }
    [pscustomobject]@{ Accepted = $accepted; Problems = $problems }
}

function Format-Ratio([double] $Ratio) { $Ratio.ToString('0.00##', [cultureinfo]::InvariantCulture) }

function Save-BenchmarkRecord([string] $Folder) {
    $commitFile = Join-Path $Folder 'commit.txt'
    if (-not (Test-Path -LiteralPath $commitFile)) { Fail "$commitFile is missing: the runner writes the commit its programs were built from there." }
    $commit = (Get-Content -LiteralPath $commitFile -TotalCount 1).Trim()
    if ($commit -notmatch '^[0-9a-f]{40}$') { Fail "$commitFile does not hold a full commit id." }
    $logs = @(Get-ChildItem -LiteralPath $Folder -Filter '*.valid.log' -File)
    if (-not $logs) { $logs = @(Get-ChildItem -LiteralPath $Folder -Filter '*.log' -File) }
    $cells = [ordered]@{}
    $problems = @()
    foreach ($log in $logs) {
        foreach ($line in Get-Content -LiteralPath $log.FullName) {
            # the engine benches print "EVIDENCE|<topic> ...", the clone and pull benches a summary line each
            if ($line -cmatch '(MATRIX|PULL)-SUMMARY (?<what>.+?): median engine .*\bratio (?<ratio>[0-9]+\.[0-9]+)') {
                $cell = "$(if ($Matches[1] -ceq 'MATRIX') { 'clone' } else { 'pull' }) $($Matches['what'])"
                $text = $line
            } elseif ($line -cmatch 'EVIDENCE\|(?<text>(speed|reopen|largefile) .*ratio.*)$') {
                $text = $Matches['text']
                if (-not ($text -match '^(?<cell>.+?)[ |]+(?:pairs=\d+ )?git[_ ](?:ms=)?.*?\bratio[= ](?<ratio>[0-9]+\.[0-9]+)')) {
                    # a debug build's line states the limit it did not apply, not a result
                    if ($text -notmatch '\(debug build') { $problems += "$($log.Name): a ratio that cannot be read: $text" }
                    continue
                }
                $cell = ($Matches['cell'] -replace '\|', ' ').Trim()
            } else { continue }
            $ratio = [double]::Parse($Matches['ratio'], [cultureinfo]::InvariantCulture)
            if ($text -match 'functional run') { $problems += "$($log.Name): a functional run, not a measurement: $text"; continue }
            if ($text -notmatch '\bpairs=(\d+)') { $problems += "$($log.Name): a line without a pair count: $text"; continue }
            if ([int]$Matches[1] -lt 9) { $problems += "$($log.Name): fewer than 9 pairs: $cell" }
            if (-not $cells.Contains($cell) -or $ratio -gt $cells[$cell]) { $cells[$cell] = $ratio }   # the worst counts
        }
    }
    if ($problems) { Fail "The logs cannot make a record:`n  $($problems -join "`n  ")" }
    if ($cells.Count -eq 0) { Fail "No benchmark line with a ratio in $Folder." }
    New-Item -ItemType Directory -Force $Records | Out-Null
    $path = Join-Path $Records "bench-$commit.txt"
    $lines = @("commit=$commit", 'system=windows-x64') + @($cells.Keys | ForEach-Object { "$_`t$($cells[$_].ToString('0.00', [cultureinfo]::InvariantCulture))" })
    [IO.File]::WriteAllText($path, (($lines -join "`n") + "`n"))
    $slow = @($cells.Keys | Where-Object { $cells[$_] -gt 1.0 })
    Say "Recorded $($cells.Count) cells of $($commit.Substring(0, 8)) in $path"
    foreach ($cell in $slow) { Say "  above 1.00: $cell ($($cells[$cell]))" }
}

# ------------------------------------------------------------------------------------------------ privacy sweep

$fictionalDomain = '(?i)(^|\.)(example\.(com|org|net)|users\.noreply\.github\.com|invalid|example|test|localhost)$'
$allowedUsers = 'runner', 'runneradmin', 'user', 'users', 'username', 'name', 'me', 'you', 'example', 'public', 'default', 'shared', 'linuxbrew', 'alice', 'bob', 'someone', 'ada', 'alex'

# The project's own page on GitHub, taken from the remote, and the lines of the accepted file: public text.
function Get-AcceptedText {
    $url = "$(& git -C $Repository remote get-url $Remote 2>$null)"
    if ($url -match 'github\.com[:/](?<owner>[^/]+)/(?<name>[^/]+?)(\.git)?/?$') { "github\.com[:/]$([regex]::Escape($Matches['owner']))/$([regex]::Escape($Matches['name']))" }
    if (Test-Path -LiteralPath $PrivacyAccepted) { Get-Content -LiteralPath $PrivacyAccepted | ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') } }
}

# Hits of one file as "<line> <kind>"; the matched text is never returned. Tokens are always looked for.
function Find-Hits([string] $Path, [bool] $Private, [bool] $Folders, [bool] $Addresses) {
    $grep = Join-Path (Get-GitRoot) 'usr\bin\grep.exe'
    $scan = $Path
    $bytes = [IO.File]::ReadAllBytes($Path)
    if ([Array]::IndexOf($bytes, [byte]0) -ge 0) {
        # UTF-16 text in a program: scanned as it is and again with the NUL bytes removed
        $latin = [Text.Encoding]::Latin1
        $scan = [IO.Path]::GetTempFileName()
        [IO.File]::WriteAllBytes($scan, $latin.GetBytes($latin.GetString($bytes).Replace("`0", '') + "`n" + $latin.GetString($bytes)))
    }
    # grep is an MSYS program: it would expand braces and wildcards of its arguments, so the pattern goes in a file
    $patternFile = [IO.Path]::GetTempFileName()
    $msys = $env:MSYS
    $env:MSYS = 'noglob'
    function Search([string] $Pattern, [switch] $Only, [switch] $MatchCase, [string] $In = $scan) {
        $options = if ($MatchCase) { '-anEo' } elseif ($Only) { '-aniEo' } else { '-aniE' }
        [IO.File]::WriteAllText($patternFile, "$Pattern`n")
        $found = & $grep $options -f $patternFile -- $In
        if ($LASTEXITCODE -gt 1) { Fail "grep failed on $Path" }
        $found
    }
    try {
        if ($Private) {
            $pattern = ([IO.File]::ReadAllText($PrivacyPattern)).Trim()
            $found = @(Search $pattern)
            $accepted = @(Get-AcceptedText)
            if ($found -and $accepted) {
                # search again without the accepted text (the same lines, so the numbers hold)
                $latin = [Text.Encoding]::Latin1
                $text = $latin.GetString([IO.File]::ReadAllBytes($scan))
                foreach ($phrase in $accepted) { $text = [regex]::Replace($text, $phrase, '', 'IgnoreCase') }
                $rest = [IO.Path]::GetTempFileName()
                try {
                    [IO.File]::WriteAllBytes($rest, $latin.GetBytes($text))
                    $found = @(Search $pattern -In $rest)
                } finally { Remove-Item -LiteralPath $rest -Force }
            }
            foreach ($line in $found) { "$(($line -split ':', 2)[0]) private-pattern" }
        }
        foreach ($line in @(Search '(gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,})')) { "$(($line -split ':', 2)[0]) token" }
        if ($Folders) {
            # a Windows path in any case; "/Users" and "/home" only as written, or every address of a web page would count
            $found = @(Search '[A-Za-z]:[\\/]{1,2}Users[\\/]{1,2}[A-Za-z0-9._-]+' -Only) + @(Search '(^|[^A-Za-z0-9._-])/(Users|home)/[A-Za-z0-9._-]+' -MatchCase)
            foreach ($line in $found) {
                $number, $match = $line -split ':', 2
                $user = ($match -split '[\\/]+')[-1].ToLowerInvariant()
                if ($user.Length -gt 1 -and $allowedUsers -notcontains $user) { "$number user-folder" }
            }
        }
        if ($Addresses) {
            foreach ($line in @(Search '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}' -Only)) {
                $number, $match = $line -split ':', 2
                $local, $domain = $match -split '@', 2
                # reserved names, the algorithm names of SSH and file names like icon@2x.png are not addresses
                if ($domain -match $fictionalDomain -or $domain -match '(?i)(^|\.)(openssh\.com|libssh\.org|lysator\.liu\.se)$|\.(png|icns|svg|jpg)$' -or $local -match '(?i)^(noreply|git)$') { continue }
                "$number address"
            }
        }
    } finally {
        $env:MSYS = $msys
        Remove-Item -LiteralPath $patternFile -Force
        if ($scan -ne $Path) { Remove-Item -LiteralPath $scan -Force }
    }
}

function Assert-Pattern {
    if (-not (Test-Path -LiteralPath $PrivacyPattern)) { Fail "The privacy pattern file is missing: $PrivacyPattern" }
    if (-not ([IO.File]::ReadAllText($PrivacyPattern)).Trim()) { Fail "The privacy pattern file is empty: $PrivacyPattern" }
}

# The messages and the added lines of a "git log -p" dump. What a commit removes or shows around a change is published
# already, or an earlier commit of the range added it.
function Save-AddedText([string] $Dump, [string] $Into) {
    $writer = [IO.StreamWriter]::new($Into)
    try {
        $inDiff = $false
        foreach ($line in [IO.File]::ReadLines($Dump)) {
            if ($line -cmatch '^commit [0-9a-f]{40}$') { $inDiff = $false }
            elseif ($line.StartsWith('diff --git ', [StringComparison]::Ordinal)) { $inDiff = $true }
            elseif ($inDiff -and (-not $line.StartsWith('+', [StringComparison]::Ordinal) -or $line.StartsWith('+++ ', [StringComparison]::Ordinal))) { continue }
            $writer.WriteLine($line)
        }
    } finally { $writer.Dispose() }
}

# Hits in what a push of HEAD would send (diffs, messages, authors) and in the notes, as readable places.
function Get-CommitHits([string] $Base) {
    Assert-Pattern
    $hits = @()
    $temporary = New-Item -ItemType Directory -Force (Join-Path ([IO.Path]::GetTempPath()) "sgd-release-sweep-$PID")
    try {
        # The author and committer are the repository's own identity, which is not private text: their addresses must be
        # no-reply ones.
        foreach ($line in Invoke-Git log '--format=%H %ae %ce' "$Base..HEAD") {
            $id, $addresses = $line -split ' ', 2
            if (@($addresses -split ' ' | Where-Object { $_ -notmatch '^(?i)noreply@' -and ($_ -split '@')[-1] -notmatch $fictionalDomain })) { $hits += "commit $($id.Substring(0, 8)), author or committer: not a no-reply address" }
        }
        # Vendored sources and licence texts carry their authors' addresses and example paths: there, only the private
        # words and tokens count.
        foreach ($pass in 'all', 'own') {
            $own = $pass -eq 'own'
            $dump = Join-Path $temporary "$pass.txt"
            $arguments = @('-C', $Repository, '-c', 'core.quotepath=off', 'log', '--text', '-p', '--no-ext-diff', '--no-textconv', '--diff-merges=remerge', '--format=commit %H%n%B', "$Base..HEAD")
            if ($own) { $arguments += @('--', '.', ':(exclude)third_party', ':(exclude)licenses') }
            & git @arguments > "$dump.all"
            if ($LASTEXITCODE -ne 0) { Fail 'git log failed' }
            Save-AddedText "$dump.all" $dump
            $found = @(Find-Hits $dump (-not $own) $own $own | Where-Object { -not $own -or $_ -notlike '* token' })
            if (-not $found) { continue }
            $lines = [IO.File]::ReadAllLines($dump)
            foreach ($hit in $found) {
                $number, $kind = $hit -split ' ', 2
                $commit = '?'; $file = 'message'
                for ($i = [Math]::Min([int]$number, $lines.Count) - 1; $i -ge 0; $i--) {
                    if ($file -eq 'message' -and $lines[$i] -match '^diff --git a/.+ b/(.+)$') { $file = $Matches[1] }
                    if ($lines[$i] -match '^commit ([0-9a-f]{40})$') { $commit = $Matches[1].Substring(0, 8); break }
                }
                $hits += "commit $commit, ${file}: $kind"
            }
        }
        if (Test-Path -LiteralPath $notesPath) {
            foreach ($hit in @(Find-Hits $notesPath $true $true $true)) { $number, $kind = $hit -split ' ', 2; $hits += "notes.md line ${number}: $kind" }
        }
    } finally { Remove-Item -Recurse -Force -LiteralPath $temporary }
    @($hits | Sort-Object -Unique)
}

# The first and last 64 KiB of a package: the RPM header, the archive's names and comments. The rest is compressed (bytes
# in which a short word turns up by chance) and is searched after unpacking.
function Find-HitsInEnds([string] $Path, [string] $Temporary) {
    $ends = Join-Path $Temporary 'ends.bin'
    $stream = [IO.File]::OpenRead($Path)
    try {
        $take = [int][Math]::Min(65536, $stream.Length)
        $buffer = [byte[]]::new(2 * $take + 1)
        $stream.ReadExactly($buffer, 0, $take)
        $buffer[$take] = 10
        $null = $stream.Seek(-$take, [IO.SeekOrigin]::End)
        $stream.ReadExactly($buffer, $take + 1, $take)
    } finally { $stream.Dispose() }
    [IO.File]::WriteAllBytes($ends, $buffer)
    Find-Hits $ends $true $true $false
}

function Invoke-Msiexec([string[]] $Arguments, [string] $Line) {
    if ($MsiexecPath -like '*.ps1') { & $MsiexecPath @Arguments | Out-Null; return $LASTEXITCODE }
    (Start-Process -FilePath $MsiexecPath -ArgumentList $Line -Wait -PassThru -NoNewWindow).ExitCode
}

# Unpacks a package, and the packages inside it.
function Expand-Package([string] $Path, [string] $Into) {
    New-Item -ItemType Directory -Force $Into | Out-Null
    $name = Split-Path $Path -Leaf
    switch -Regex ($name) {
        '\.(zip|msix)$' { [IO.Compression.ZipFile]::ExtractToDirectory($Path, $Into, $true); break }
        '\.msi$' {
            $code = Invoke-Msiexec @('/a', $Path, '/qn', "TARGETDIR=$Into") "/a `"$Path`" /qn TARGETDIR=`"$Into`""
            if ($code -ne 0) { Fail "msiexec /a could not unpack $name (exit $code)" }
            break
        }
        default {
            & (Join-Path $env:SystemRoot 'System32\tar.exe') -xf $Path -C $Into
            if ($LASTEXITCODE -ne 0) { Fail "tar could not unpack $name" }
        }
    }
    $count = 0
    foreach ($inner in @(Get-ChildItem -LiteralPath $Into -Recurse -File | Where-Object { $_.Name -match '\.(tar(\.(gz|xz|zst|bz2))?|zip|msix)$' })) {
        Expand-Package $inner.FullName (Join-Path $Into "unpacked-$((++$count))")
    }
}

function Get-PackageHits {
    Assert-Pattern
    $hits = @()
    $temporary = Join-Path ([IO.Path]::GetTempPath()) "sgd-release-packages-$PID"
    try {
        $all = @(Get-ChildItem -LiteralPath $files -File) + @(Get-ChildItem -LiteralPath (Join-Path $assets 'store') -File -ErrorAction SilentlyContinue)
        $number = 0
        New-Item -ItemType Directory -Force $temporary | Out-Null
        foreach ($package in $all) {
            foreach ($hit in @(Find-HitsInEnds $package.FullName $temporary)) { $line, $kind = $hit -split ' ', 2; $hits += "$($package.Name) (headers): $kind" }
            if ($package.Name -match '\.dmg$') { Say "  $($package.Name): not unpacked here; CI checks that its app is the zip's"; continue }
            if ($package.Name -eq 'SHA256SUMS') { continue }
            $into = Join-Path $temporary "p$((++$number))"
            Say "  unpacking $($package.Name)"
            Expand-Package $package.FullName $into
            foreach ($file in @(Get-ChildItem -LiteralPath $into -Recurse -File -Force)) {
                foreach ($hit in @(Find-Hits $file.FullName $true $true $false)) {
                    $line, $kind = $hit -split ' ', 2
                    $hits += "$($package.Name) > $([IO.Path]::GetRelativePath($into, $file.FullName)) line ${line}: $kind"
                }
            }
        }
        foreach ($hit in @(Find-Hits $notesPath $true $true $true)) { $line, $kind = $hit -split ' ', 2; $hits += "notes.md line ${line}: $kind" }
    } finally { if (Test-Path -LiteralPath $temporary) { Remove-Item -Recurse -Force -LiteralPath $temporary } }
    @($hits | Sort-Object -Unique)
}

# ------------------------------------------------------------------------------------------------ preflight

function Get-ChangelogSection {
    $lines = @(Get-Content -LiteralPath (Join-Path $Repository 'CHANGELOG.md') -Encoding utf8)
    $start = -1
    for ($i = 0; $i -lt $lines.Count; $i++) { if ($lines[$i] -match "^## $([regex]::Escape($Version)) \p{Pd} \d{4}-\d{2}-\d{2}\s*$") { $start = $i; break } }
    if ($start -lt 0) { return $null }
    $body = @()
    for ($i = $start + 1; $i -lt $lines.Count -and $lines[$i] -notmatch '^## '; $i++) { $body += $lines[$i] }
    ($body -join "`n").Trim()
}

# What must not be in a text of the release. GitHub refuses a long one only after main and the tag are public, and a place
# that was left to fill is public for good once the tag is ("to fill" and "date" in small letters are ordinary words).
function Get-TextProblems([string] $Name, [string] $Text, [switch] $GoesOut) {
    # (.Length counts no less than GitHub does)
    if ($GoesOut -and $Text.Length -gt 125000) { "the text of the release has $($Text.Length) characters, and GitHub takes 125000: write a shorter one to $notesPath" }
    foreach ($line in $Text -split '\r?\n' -cmatch '\bTO FILL\b|\bDATE\b|<tag>|\[to be added') { "$Name still has a place to fill: $($line.Trim())" }
}

# notes.md may be written or edited after the preflight: it is looked at again before anything of it, or for it, goes out.
function Assert-Notes {
    $found = @(Get-TextProblems 'notes.md' (Get-Content -LiteralPath $notesPath -Raw -Encoding utf8) -GoesOut)
    if ($found) { Fail "the text of the release:`n  $($found -join "`n  ")" "Correct $notesPath and run the same command again." }
}

# Every check, with all failures listed. Returns Problems and Notes.
function Invoke-Preflight {
    $problems = [System.Collections.Generic.List[string]]::new()
    $notes = [System.Collections.Generic.List[string]]::new()
    $head = Get-Head

    $branch = (Invoke-Git branch --show-current) -join ''
    if ($branch -ne 'main') { $problems.Add("the branch is '$branch', not main") }
    $changed = @(Invoke-Git status --porcelain --untracked-files=no)
    if ($changed) { $problems.Add("$($changed.Count) uncommitted change(s) to tracked files, the first: $($changed[0].Trim())") }
    $untracked = @(Invoke-Git ls-files --others --exclude-standard)
    if ($untracked) { $notes.Add("untracked files, which a push does not send: $($untracked -join ', ')") }
    $remoteMain = Get-RemoteCommit 'refs/heads/main'
    if (-not $remoteMain) { $problems.Add("$Remote has no main") }
    elseif (-not (Test-GitSuccess merge-base --is-ancestor $remoteMain $head)) { $problems.Add("$Remote's main ($($remoteMain.Substring(0, 8))) is not an ancestor of HEAD: fetch and look") }
    $crlf = @(Invoke-Git ls-files --eol | Where-Object { $_ -match '^i/(crlf|mixed)' })
    if ($crlf) { $problems.Add("$($crlf.Count) file(s) have CRLF line endings in the index, the first: $(($crlf[0] -split "`t")[-1])") }

    $cargo = Get-Content -LiteralPath (Join-Path $Repository 'Cargo.toml') -Raw
    $declared = if ($cargo -match '(?ms)^\[workspace\.package\][^\[]*?^version\s*=\s*"([^"]+)"') { $Matches[1] } else { '(none)' }
    if ($declared -ne $Version) { $problems.Add("Cargo.toml says version $declared, not $Version") }
    $section = Get-ChangelogSection
    if (-not $section) { $problems.Add("CHANGELOG.md has no '## $Version - <date>' section with text") }
    $written = Test-Path -LiteralPath $notesPath
    if ($written -and $section) { foreach ($problem in Get-TextProblems 'CHANGELOG.md' $section) { $problems.Add($problem) } }
    $source = if ($written) { @('notes.md', (Get-Content -LiteralPath $notesPath -Raw -Encoding utf8)) } else { @('CHANGELOG.md', $section) }
    foreach ($problem in Get-TextProblems $source[0] $source[1] -GoesOut) { $problems.Add($problem) }
    $changelog = Get-Content -LiteralPath (Join-Path $Repository 'CHANGELOG.md') -Raw -Encoding utf8
    if ($changelog -match '(?ms)^## Unreleased\s*?\n(.*?)(?=^## |\z)' -and $Matches[1].Trim()) { $problems.Add('CHANGELOG.md still has text under ## Unreleased') }

    if (Test-GitSuccess rev-parse --verify --quiet "refs/tags/$tag") {
        if (@(Invoke-Git rev-parse "refs/tags/$tag^{commit}")[0] -ne $head) { $problems.Add("the tag $tag exists here at another commit (a tag is never moved: a new version is needed)") }
    }
    $remoteTag = Get-RemoteCommit "refs/tags/$tag"
    if ($remoteTag -and $remoteTag -ne $head) { $problems.Add("$Remote already has the tag $tag at $($remoteTag.Substring(0, 8))") }

    if ($LicenceCheck) { & $LicenceCheck *> $null } else {
        Push-Location -LiteralPath $Repository
        try { & python (Join-Path $Repository 'tools/gpui/licences.py') check *> $null } finally { Pop-Location }
    }
    if ($LASTEXITCODE -ne 0) { $problems.Add('the licences check fails (python tools/gpui/licences.py check)') }

    $suites = Find-Record '' $head
    if (-not $suites.Path) { $problems.Add("no record of passed suites for $($head.Substring(0, 8))$(if ($suites.Refusal) { ": $($suites.Refusal)" })") }
    else {
        if ($suites.Exception) { $notes.Add("suites: $($suites.Exception)") }
        $values = Read-Values $suites.Path
        if ($values['commit'] -ne $suites.Commit -or $values['suites'] -ne 'passed') { $problems.Add("the suites record $($suites.Path) does not say the suites passed for its commit") }
        if ($values['selfchecks'] -ne 'passed') { $problems.Add("the self-checks are not recorded as passed (selfchecks=$($values['selfchecks']))") }
        $flaky = @("$($values['flaky'])" -split ',' | Where-Object { $_ } | Sort-Object)
        $accepted = @($AcceptFlaky | ForEach-Object { $_ -split ',' } | Where-Object { $_ } | Sort-Object)
        if ($flaky) { $notes.Add("passed only on the second try: $($flaky -join ', ')") }
        if (($flaky -join ',') -cne ($accepted -join ',')) {
            $problems.Add($(if ($flaky) { "flaky steps need -AcceptFlaky $($flaky -join ',') (exactly these)" } else { '-AcceptFlaky names steps that are not flaky' }))
        }
    }

    $bench = Find-Record 'bench-' $head
    $list = Split-CellList (Get-Content -LiteralPath (Join-Path $Repository $cellList))
    if ($list.Final -notcontains 'final: yes') { $problems.Add("$cellList is not marked final") }
    $exceptions = Read-AcceptedCells $list.Accepted
    foreach ($problem in $exceptions.Problems) { $problems.Add($problem) }
    if (-not $list.Asked) { $problems.Add("$cellList lists no cell") }
    if (-not $bench.Path) { $problems.Add("no benchmark record for $($head.Substring(0, 8))$(if ($bench.Refusal) { ": $($bench.Refusal)" })") }
    else {
        if ($bench.Exception) { $notes.Add("benchmarks: $($bench.Exception)") }
        if ((Read-Values $bench.Path)['commit'] -ne $bench.Commit) { $problems.Add("the benchmark record $($bench.Path) names another commit") }
        $cells = Read-BenchmarkRecord $bench.Path
        # A cell counts for the longest line that it matches: one of 10,000 files is not taken for the one that names no number.
        $there = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
        foreach ($cell in $cells.Keys) {
            $lines = @($list.Asked | Where-Object { $cell -ceq $_ -or $cell.StartsWith("$_ ", [StringComparison]::Ordinal) } | Sort-Object Length -Descending)
            if ($lines) { [void] $there.Add($lines[0]) }
        }
        foreach ($entry in $list.Asked) {
            if (-not $there.Contains($entry)) { $problems.Add("benchmark cell missing: $entry") }
        }
        foreach ($cell in @($cells.Keys | Sort-Object)) {
            if ($cells[$cell] -le 1.0) { continue }
            $exception = $exceptions.Accepted | Where-Object { $_.Cell -ceq $cell }
            if (-not $exception) { $problems.Add("slower than Git: $cell, ratio $($cells[$cell])") }
            elseif ($cells[$cell] -gt $exception.Limit) { $problems.Add("slower than Git: $cell, ratio $($cells[$cell]), accepted up to $(Format-Ratio $exception.Limit)") }
            else { $notes.Add("slower than Git, accepted: $cell, ratio $(Format-Ratio $cells[$cell]), at most $(Format-Ratio $exception.Limit): $($exception.Reason)") }
        }
        # an exception does not outlive its cause
        foreach ($exception in $exceptions.Accepted) {
            $cell = @($cells.Keys | Where-Object { $_ -ceq $exception.Cell })
            if (-not $cell) { $problems.Add("release-cells.txt accepts a cell that the record does not have: $($exception.Cell)") }
            elseif ($cells[$cell[0]] -le 1.0) { $problems.Add("release-cells.txt accepts a cell that is not slower than Git, ratio $(Format-Ratio $cells[$cell[0]]): $($exception.Cell)") }
        }
    }

    if (-not (Test-Path -LiteralPath $GhPath)) { $problems.Add("gh is not at $GhPath") }
    else {
        & $GhPath auth status *> $null
        if ($LASTEXITCODE -ne 0) { $problems.Add('gh is not signed in (gh auth status fails)') }
    }
    if (-not (Test-Path -LiteralPath $PrivacyPattern)) { $problems.Add("the privacy pattern file is missing: $PrivacyPattern") }
    # what weakens the sweep is shown each time
    if (Test-Path -LiteralPath $PrivacyAccepted) {
        $notes.Add("privacy: the sweep accepts the text of these lines of ${PrivacyAccepted}:")
        foreach ($line in Get-Content -LiteralPath $PrivacyAccepted) { $notes.Add("  accepted: $line") }
    } else { $notes.Add("privacy: there is no list of accepted text ($PrivacyAccepted)") }
    if (@(Get-AcceptedText) -match '^github') { $notes.Add("privacy: the project's own GitHub page (from $Remote) is accepted too") }
    [pscustomobject]@{ Problems = $problems; Notes = $notes; Head = $head }
}

# ------------------------------------------------------------------------------------------------ state

$script:state = $null
function Read-State {
    if (Test-Path -LiteralPath $statePath) { $script:state = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json -AsHashtable }
    else { $script:state = @{ version = $Version; commit = $null; stages = @{} } }
    if ($script:state.version -ne $Version) { Fail "$statePath is of version $($script:state.version)" }
}
function Save-State {
    New-Item -ItemType Directory -Force $releaseFolder | Out-Null
    [IO.File]::WriteAllText("$statePath.new", ($script:state | ConvertTo-Json -Depth 6))
    Move-Item -LiteralPath "$statePath.new" -Destination $statePath -Force
}
function Test-Done([string] $Name) { $script:state.stages.ContainsKey($Name) }
function Get-Evidence([string] $Stage, [string] $Key) { $script:state.stages[$Stage].evidence[$Key] }

# Before anything outward: still the commit of the preflight, on main, with nothing changed.
function Assert-Candidate {
    $head = Get-Head
    if ($head -ne $script:state.commit) { Fail "HEAD is $($head.Substring(0, 8)), the release began at $($script:state.commit.Substring(0, 8))" 'Go back to that commit, or start over with -Restart (only while nothing outward has happened).' }
    if (((Invoke-Git branch --show-current) -join '') -ne 'main') { Fail 'the branch is not main' }
    if (@(Invoke-Git status --porcelain --untracked-files=no)) { Fail 'tracked files have uncommitted changes' }
}

# Polls until $Probe returns 'ok' or 'failed: ...'. Waiting is repeated; nothing outward is.
function Wait-For([string] $What, [int] $Minutes, [scriptblock] $Probe) {
    if ($WaitMinutes -ge 0) { $limit = $WaitMinutes } else { $limit = $Minutes }
    $until = (Get-Date).AddMinutes($limit)
    $said = ''
    while ($true) {
        $result = & $Probe
        if ($result.State -eq 'ok') { return $result }
        if ($result.State -eq 'failed') { Fail "$What failed: $($result.Text)" 'Look at the run. Run the same command again after a successful rerun on GitHub, or fix it in a new version.' }
        if ($result.Text -ne $said) { Say "  waiting for ${What}: $($result.Text)"; $said = $result.Text }
        if ((Get-Date) -ge $until) { Fail "$What has not finished after $limit minutes ($($result.Text))" 'Run the same command again to go on waiting.' }
        Start-Sleep -Seconds $PollSeconds
    }
}

function Get-Run([object[]] $Runs) { @($Runs | Sort-Object databaseId -Descending) | Select-Object -First 1 }
function Get-RunResult($Run, [string] $Name) {
    if (-not $Run) { return [pscustomobject]@{ State = 'waiting'; Text = "$Name has not started"; Id = $null } }
    if ($Run.status -ne 'completed') { return [pscustomobject]@{ State = 'waiting'; Text = "$Name is $($Run.status)"; Id = $Run.databaseId } }
    if ($Run.conclusion -ne 'success') { return [pscustomobject]@{ State = 'failed'; Text = "$Name ended '$($Run.conclusion)' $($Run.url)"; Id = $Run.databaseId } }
    [pscustomobject]@{ State = 'ok'; Text = "$Name succeeded"; Id = $Run.databaseId }
}

# The names the release must carry: what SHA256SUMS lists, and SHA256SUMS.
function Get-AssetNames {
    $sums = Join-Path $files 'SHA256SUMS'
    @(Get-Content -LiteralPath $sums | ForEach-Object { if ($_ -match '^[0-9a-f]{64}  (.+)$') { $Matches[1] } }) + 'SHA256SUMS'
}
function Test-Assets {
    $sums = Join-Path $files 'SHA256SUMS'
    if (-not (Test-Path -LiteralPath $sums)) { return $false }
    $listed = 0
    foreach ($line in Get-Content -LiteralPath $sums) {
        if ($line -notmatch '^([0-9a-f]{64})  (.+)$') { continue }
        $file = Join-Path $files $Matches[2]; $listed++
        if (-not (Test-Path -LiteralPath $file) -or (Get-FileHash -LiteralPath $file).Hash -ne $Matches[1]) { return $false }
    }
    $listed -eq 8
}

# The release of the tag, or $null.
function Get-Release {
    $all = @(Get-GhJson release list --limit 100 --json 'tagName,isLatest,isPrerelease,isDraft')
    $found = @($all | Where-Object { $_.tagName -ceq $tag })
    if (-not $found) { return $null }
    $view = Get-GhJson release view $tag --json 'assets'
    [pscustomobject]@{ IsLatest = $found[0].isLatest; IsPrerelease = $found[0].isPrerelease; IsDraft = $found[0].isDraft; Assets = @($view.assets) }
}

function Assert-ReleaseIsOurs($Release) {
    $want = @(Get-AssetNames | Sort-Object)
    $have = @($Release.Assets | ForEach-Object name | Sort-Object)
    if ($Release.IsDraft -or ($want -join '|') -cne ($have -join '|')) {
        Fail "a release of $tag exists with other files (or as a draft): $($have -join ', ')" 'Look at it on GitHub. The script never deletes or edits a release.'
    }
    foreach ($asset in $Release.Assets) {
        $checked = Join-Path $files $asset.name
        if ($asset.size -ne (Get-Item -LiteralPath $checked).Length) { Fail "the release's $($asset.name) has another size than the checked file" 'Look at it on GitHub.' }
        if ((Get-AssetHash $asset) -ne (Get-FileHash -LiteralPath $checked).Hash) { Fail "the release's $($asset.name) is not the checked file: another SHA-256" 'Look at it on GitHub.' }
    }
}

# The SHA-256 of a release's asset: GitHub's digest, or, where it gives none, that of the downloaded asset.
function Get-AssetHash($Asset) {
    if ($Asset.PSObject.Properties['digest'] -and "$($Asset.digest)" -match '^sha256:([0-9a-fA-F]{64})$') { return $Matches[1] }
    $folder = Join-Path ([IO.Path]::GetTempPath()) "sgd-release-asset-$PID"
    try {
        New-Item -ItemType Directory -Force $folder | Out-Null
        Invoke-Gh release download $tag --pattern $Asset.name --dir $folder --clobber | Out-Null
        (Get-FileHash -LiteralPath (Join-Path $folder $Asset.name)).Hash
    } finally { if (Test-Path -LiteralPath $folder) { Remove-Item -Recurse -Force -LiteralPath $folder } }
}

# The files of the released Windows zip that are missing or differ in the installed folder.
function Compare-Installed {
    $zip = @(Get-ChildItem -LiteralPath $files -Filter '*-win-x64.zip')[0]
    $temporary = Join-Path ([IO.Path]::GetTempPath()) "sgd-release-installed-$PID"
    try {
        [IO.Compression.ZipFile]::ExtractToDirectory($zip.FullName, $temporary, $true)
        $top = @(Get-ChildItem -LiteralPath $temporary)
        $root = if ($top.Count -eq 1 -and $top[0].PSIsContainer) { $top[0].FullName } else { $temporary }
        foreach ($file in Get-ChildItem -LiteralPath $root -Recurse -File) {
            $relative = [IO.Path]::GetRelativePath($root, $file.FullName)
            $installed = Join-Path $InstallDirectory $relative
            if (-not (Test-Path -LiteralPath $installed) -or (Get-FileHash -LiteralPath $installed).Hash -ne (Get-FileHash -LiteralPath $file.FullName).Hash) { $relative }
        }
    } finally { if (Test-Path -LiteralPath $temporary) { Remove-Item -Recurse -Force -LiteralPath $temporary } }
}

function Assert-AppNotRunning {
    $running = @(Get-Process -Name $ProcessName -ErrorAction SilentlyContinue)
    if ($running) { Fail "the app is running (process $(($running.Id) -join ', '))" 'Ask the owner to close it, then run the same command again. The script never closes it.' }
}

function Invoke-Publish([hashtable] $Arguments) {
    try { & (Join-Path $PSScriptRoot 'publish-release.ps1') @Arguments | Out-Host }
    catch [StageFailure] { throw }
    catch { Fail "publish-release.ps1: $($_.Exception.Message)" 'Look at GitHub if it was creating the release; nothing is retried. Then run the same command again.' }
}

# ------------------------------------------------------------------------------------------------ the stages

$stages = @(
    @{ Name = 'preflight'
       Plan = 'check the tree, version, changelog, licences, suite and benchmark records and tools'
       # once the tag is out, the release is that commit, wherever the checkout has moved since
       Verify = { if (-not (Test-Done 'tag')) { Assert-Candidate } }
       Act = {
           $result = Invoke-Preflight
           foreach ($note in $result.Notes) { Say "  $note" }
           if ($result.Problems.Count) { Fail "preflight:`n  $($result.Problems -join "`n  ")" }
           if (-not (Test-Path -LiteralPath $ProbeTools)) {
               Say '  building the probe tools of tools/nogit (through the build slot)'
               & pwsh -NoProfile -File (Join-Path $Repository 'tools/nogit/build-probe-tools.ps1') -OutDir $ProbeTools -SlotScript (Join-Path $Repository 'artifacts/nogit/cargo-slot.ps1') | Out-Host
               if ($LASTEXITCODE -ne 0) { Fail 'the probe tools did not build' }
           }
           $script:state.commit = $result.Head
           @{ commit = $result.Head; notes = @($result.Notes) }
       } }

    @{ Name = 'notes'
       Plan = "write the CHANGELOG section of $Version to notes.md (a file that is there stays)"
       Verify = { if (-not (Test-Path -LiteralPath $notesPath)) { Fail "notes.md is gone: $notesPath" } }
       Act = {
           if (-not (Test-Path -LiteralPath $notesPath)) {
               New-Item -ItemType Directory -Force $releaseFolder | Out-Null
               [IO.File]::WriteAllText($notesPath, "$(Get-ChangelogSection)`n")
           }
           @{ path = $notesPath }
       } }

    @{ Name = 'sweep-commits'
       Plan = "privacy sweep of $Remote/main..HEAD (diffs, messages, authors) and notes.md"
       Verify = { }
       Act = {
           $base = Get-RemoteCommit 'refs/heads/main'
           $hits = @(Get-CommitHits $base)
           if ($hits) { Fail "the privacy sweep found $($hits.Count) place(s):`n  $($hits -join "`n  ")" 'Remove them (published history is never rewritten; these commits are not published yet), then start over with -Restart.' }
           @{ from = $base }
       } }

    @{ Name = 'push'; Approve = 'ApprovePush'
       Plan = "git push $Remote <commit>:refs/heads/main (only a fast-forward, never --force)"
       Verify = {
           $main = Get-RemoteCommit 'refs/heads/main'
           if ($main -ne $script:state.commit -and -not ($main -and (Test-GitSuccess merge-base --is-ancestor $script:state.commit $main))) { Fail "$Remote's main no longer holds the pushed commit" 'Look at the remote.' }
       }
       Act = {
           Assert-Candidate
           Assert-Notes
           $main = Get-RemoteCommit 'refs/heads/main'
           if ($main -ne $script:state.commit) {
               if (-not (Test-GitSuccess merge-base --is-ancestor $main $script:state.commit)) { Fail "$Remote's main moved: the push would not be a fast-forward" 'Fetch and look. A new commit needs a new night of suites.' }
               # what the sweep looked at must be all that goes out
               if (-not (Test-GitSuccess merge-base --is-ancestor (Get-Evidence 'sweep-commits' 'from') $main)) { Fail "$Remote's main is behind what was swept" 'Start over with -Restart.' }
               Invoke-Push "$($script:state.commit):refs/heads/main"
           }
           @{ main = $script:state.commit }
       } }

    @{ Name = 'ci'
       Plan = 'wait for the Rust run of the commit'
       Verify = { }
       Act = {
           $result = Wait-For 'CI' 90 {
               $runs = @(Get-GhJson run list --commit $script:state.commit --limit 50 --json 'databaseId,workflowName,status,conclusion,url,event' | Where-Object { $_.event -eq 'push' })
               $each = @(foreach ($name in 'Rust') { Get-RunResult (Get-Run @($runs | Where-Object { $_.workflowName -eq $name })) $name })
               $failed = @($each | Where-Object State -eq 'failed')
               if ($failed) { return $failed[0] }
               $waiting = @($each | Where-Object State -ne 'ok')
               if ($waiting) { return [pscustomobject]@{ State = 'waiting'; Text = ($waiting.Text -join ', ') } }
               [pscustomobject]@{ State = 'ok'; Text = ''; Id = ($each.Id -join ',') }
           }
           @{ runs = $result.Id }
       } }

    @{ Name = 'tag'; Approve = 'ApproveTag'
       Plan = "git tag -a $tag, git push $Remote refs/tags/$tag (a tag is never moved or reused)"
       Verify = { if ((Get-RemoteCommit "refs/tags/$tag") -ne $script:state.commit) { Fail "$Remote's tag $tag is not at the released commit" 'Look at the remote. The script never moves or deletes a tag.' } }
       Act = {
           Assert-Candidate
           $there = Get-RemoteCommit "refs/tags/$tag"
           if ($there -and $there -ne $script:state.commit) { Fail "$Remote has the tag $tag at another commit" 'A new version is needed.' }
           if (-not $there) {
               if (Test-GitSuccess rev-parse --verify --quiet "refs/tags/$tag") {
                   if (@(Invoke-Git rev-parse "refs/tags/$tag^{commit}")[0] -ne $script:state.commit) { Fail "the local tag $tag is at another commit" 'A new version is needed.' }
               } else { Invoke-Git tag -a $tag -m "Simple Git Desktop $Version" $script:state.commit | Out-Null }
               Invoke-Push "refs/tags/$tag"
           }
           @{ commit = $script:state.commit }
       } }

    @{ Name = 'packages'
       Plan = "wait for the rust-packages.yml run of $tag"
       Verify = { }
       Act = {
           $result = Wait-For 'the packages' 90 {
               $runs = @(Get-GhJson run list --workflow rust-packages.yml --branch $tag --event push --limit 20 --json 'databaseId,headSha,status,conclusion,url' | Where-Object { $_.headSha -eq $script:state.commit })
               Get-RunResult (Get-Run $runs) 'rust-packages.yml'
           }
           @{ run = [string]$result.Id }
       } }

    @{ Name = 'assemble'
       Plan = 'publish-release.ps1 without -Create: download the packages, check them, write SHA256SUMS, put the MSIX aside'
       Verify = { if (-not (Test-Assets)) { Fail "the files in $files no longer match their SHA256SUMS" "Delete $assets and start over with -Restart if nothing outward followed." } }
       Act = {
           $arguments = @{ Tag = $tag; NotesFile = $notesPath; OutputDirectory = $assets; RunId = (Get-Evidence 'packages' 'run'); GhPath = $GhPath; Reuse = $true }
           Invoke-Publish $arguments
           if (-not (Test-Assets)) { Fail 'the assembled folder does not hold eight files that match SHA256SUMS' }
           @{ sums = (Get-FileHash -LiteralPath (Join-Path $files 'SHA256SUMS')).Hash }
       } }

    @{ Name = 'sweep-packages'
       Plan = 'privacy sweep of every package, unpacked, and notes.md'
       Verify = { }
       Act = {
           $hits = @(Get-PackageHits)
           if ($hits) { Fail "the privacy sweep of the packages found $($hits.Count) place(s):`n  $($hits -join "`n  ")" 'Fix the build in a new version; nothing of this one is published yet except the tag.' }
           @{ notes = (Get-FileHash -LiteralPath $notesPath).Hash }
       } }

    @{ Name = 'prerelease'; Approve = 'ApprovePrerelease'
       Plan = "publish-release.ps1 -Create: gh release create $tag --prerelease with the eight packages and SHA256SUMS"
       Verify = {
           $release = Get-Release
           if (-not $release) { Fail "the release $tag is gone" 'Look at GitHub.' }
           Assert-ReleaseIsOurs $release
       }
       Act = {
           if (-not (Test-Assets)) { Fail 'the files changed after the sweep' }
           Assert-Notes
           if ((Get-FileHash -LiteralPath $notesPath).Hash -ne (Get-Evidence 'sweep-packages' 'notes')) {
               $hits = @(Find-Hits $notesPath $true $true $true)
               if ($hits) { Fail "notes.md was edited and the privacy sweep finds $($hits.Count) place(s) in it" }
           }
           if ((Get-RemoteCommit "refs/tags/$tag") -ne $script:state.commit) { Fail "the tag $tag is not at the released commit" }
           $release = Get-Release
           if ($release) {
               # A pre-release with exactly these files is adopted. A full release is refused: this run makes one only in its
               # latest stage, which comes after this one, so one that is there now is somebody else's.
               if (-not $release.IsPrerelease -and -not (Test-Done 'smoke')) { Fail "a full release of $tag exists that this run did not make" 'A person looks at it on GitHub. The script never edits or deletes a release.' }
           } else {
               $arguments = @{ Tag = $tag; NotesFile = $notesPath; OutputDirectory = $assets; RunId = (Get-Evidence 'packages' 'run'); GhPath = $GhPath; Reuse = $true; Create = $true }
               Invoke-Publish $arguments
               $release = Get-Release
               if (-not $release) { Fail 'gh reported no error, but there is no release' 'Look at GitHub.' }
           }
           Assert-ReleaseIsOurs $release
           @{ assets = @($release.Assets | ForEach-Object name) }
       } }

    @{ Name = 'smoke'
       Plan = 'wait for the release smoke test that publishing started'
       Verify = { }
       Act = {
           $result = Wait-For 'the release smoke test' 60 {
               $runs = @(Get-GhJson run list --workflow release-smoke.yml --event release --branch $tag --limit 10 --json 'databaseId,status,conclusion,url')
               Get-RunResult (Get-Run $runs) 'release-smoke.yml'
           }
           @{ run = [string]$result.Id }
       } }

    @{ Name = 'latest'; Approve = 'ApproveLatest'
       Plan = "gh release edit $tag --prerelease=false --latest"
       Verify = { $release = Get-Release; if (-not $release -or $release.IsPrerelease) { Fail "$tag is no longer a full release" 'Look at GitHub.' } }
       Act = {
           $release = Get-Release
           if (-not $release) { Fail "there is no release of $tag" }
           Assert-ReleaseIsOurs $release
           if ($release.IsPrerelease -or -not $release.IsLatest) {
               Invoke-Gh release edit $tag '--prerelease=false' --latest | Out-Null
               $release = Get-Release
               if ($release.IsPrerelease -or -not $release.IsLatest) { Fail 'gh reported no error, but the release is not the latest' 'Look at GitHub.' }
           }
           @{ latest = $true }
       } }

    @{ Name = 'store'
       Plan = "copy the MSIX for Partner Center to $StoreDirectory"
       Verify = { if (-not (Test-Path -LiteralPath (Get-Evidence 'store' 'msix'))) { Fail 'the put-aside MSIX is gone' } }
       Act = {
           $msix = @(Get-ChildItem -LiteralPath (Join-Path $assets 'store') -Filter '*.msix' -File -ErrorAction SilentlyContinue)
           if ($msix.Count -ne 1) { Fail "expected one MSIX in $(Join-Path $assets 'store'), found $($msix.Count)" }
           New-Item -ItemType Directory -Force $StoreDirectory | Out-Null
           $copy = Join-Path $StoreDirectory $msix[0].Name
           Copy-Item -LiteralPath $msix[0].FullName -Destination $copy -Force
           $hash = (Get-FileHash -LiteralPath $copy).Hash.ToLowerInvariant()
           Say "  for Partner Center (the owner submits it): $copy, SHA-256 $hash"
           @{ msix = $copy; sha256 = $hash }
       } }

    @{ Name = 'install'; Approve = 'ApproveInstall'
       Plan = "msiexec /i the released MSI /qn over $InstallDirectory (refused while the app runs)"
       Verify = { $different = @(Compare-Installed); if ($different) { Fail "the installed app is no longer this release: $($different[0])" 'Look at the installation.' } }
       Act = {
           if (-not (Test-Assets)) { Fail 'the released files no longer match their SHA256SUMS' }
           $msi = @(Get-ChildItem -LiteralPath $files -Filter '*-win-x64.msi')[0].FullName
           $published = Join-Path ([IO.Path]::GetTempPath()) "sgd-release-sums-$PID"
           try {
               New-Item -ItemType Directory -Force $published | Out-Null
               Invoke-Gh release download $tag --pattern SHA256SUMS --dir $published --clobber | Out-Null
               if ((Get-FileHash -LiteralPath (Join-Path $published 'SHA256SUMS')).Hash -ne (Get-FileHash -LiteralPath (Join-Path $files 'SHA256SUMS')).Hash) { Fail "the release's SHA256SUMS differs from the checked one" 'Look at GitHub.' }
           } finally { Remove-Item -Recurse -Force -LiteralPath $published }
           $log = Join-Path $releaseFolder 'install.log'
           Assert-AppNotRunning
           if (@(Compare-Installed)) {
               Assert-AppNotRunning
               # without the last property a quiet install lets Windows Installer close a running app
               $code = Invoke-Msiexec @('/i', $msi, '/qn', '/norestart', 'MSIRESTARTMANAGERCONTROL=Disable', '/l*v', $log) "/i `"$msi`" /qn /norestart MSIRESTARTMANAGERCONTROL=Disable /l*v `"$log`""
               if ($code -eq 3010) { Fail 'the install is waiting for a restart of Windows (exit 3010)' 'Ask the owner to restart, then run the same command again.' }
               if ($code -ne 0) { Fail "msiexec failed with exit code $code (log: $log)" }
               $different = @(Compare-Installed)
               if ($different) { Fail "after the install these files differ from the released zip: $($different -join ', ')" "See $log" }
           }
           @{ folder = $InstallDirectory }
       } }

    @{ Name = 'verify-installed'
       Plan = 'the installed app has the version, and starts no Git (binary strings and the process gate)'
       Verify = { }
       Act = {
           $exe = Join-Path $InstallDirectory 'SimpleGitDesktop.exe'
           if ($VersionScript) { $said = (& $VersionScript $exe) -join "`n" } else {
               $out = [IO.Path]::GetTempFileName()
               try { $null = Start-Process -FilePath $exe -ArgumentList '--version' -Wait -NoNewWindow -RedirectStandardOutput $out; $said = Get-Content -LiteralPath $out -Raw } finally { Remove-Item -LiteralPath $out -Force }
           }
           if ("$said" -notmatch [regex]::Escape($Version)) { Fail "the installed app says '$said', not $Version" }
           $bash = Join-Path (Get-GitRoot) 'bin\bash.exe'
           & $bash ((Join-Path $Repository 'tools/nogit/check-binary-has-no-git-runner.sh') -replace '\\', '/') ($exe -replace '\\', '/') | Out-Host
           if ($LASTEXITCODE -ne 0) { Fail 'the installed program carries the code that starts Git' 'This release starts Git. Stop and fix it in a new version.' }
           $work = Join-Path ([IO.Path]::GetTempPath()) "sgd-release-gate-$PID"
           $logs = Join-Path $releaseFolder 'gate'
           try {
               $fixture = Join-Path $work 'fixture'
               New-Item -ItemType Directory -Force $work | Out-Null
               & pwsh -NoProfile -File $FixtureScript -Out $fixture -Kind marker | Out-Host
               if ($LASTEXITCODE -ne 0) { Fail 'the gate fixture could not be made' }
               foreach ($scenario in 'startup', 'refresh', 'history', 'select-file', 'selfcheck:shell') {
                   & pwsh -NoProfile -File $GateScript -App $exe -Fixture $fixture -Scenario $scenario -ProbeTools $ProbeTools -OutDir $logs | Out-Host
                   if ($LASTEXITCODE -ne 0) { Fail "the process gate did not pass for $scenario (exit $LASTEXITCODE; logs in $logs)" }
               }
           } finally { if (Test-Path -LiteralPath $work) { Remove-Item -Recurse -Force -LiteralPath $work } }
           @{ gate = $logs }
       } }
)

# ------------------------------------------------------------------------------------------------ run

$previousConfig = $env:GH_CONFIG_DIR
$code = 0
try {
    if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$') { Fail "'$Version' is not <major>.<minor>.<patch>[-<pre-release>]" }
    if ($testing) {
        $missing = @($toolNames | Where-Object { $replaced -notcontains $_ })
        if ($missing) { Fail "with a tool replaced, all must be: -$($missing -join ', -') are missing" }
        $url = (& git -C $Repository remote get-url $Remote 2>$null)
        $temporary = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
        if (-not $url -or -not (Test-Path -LiteralPath $url) -or -not [IO.Path]::GetFullPath($url).StartsWith($temporary, [StringComparison]::OrdinalIgnoreCase)) {
            Fail "with replaced tools the remote must be a folder under the temporary folder, not '$url'"
        }
    }
    if ($Through -and @($stages | ForEach-Object { $_.Name }) -notcontains $Through) { Fail "-Through: there is no stage '$Through'" }
    if ($RecordBenchmarks) { Save-BenchmarkRecord (Resolve-Path -LiteralPath $RecordBenchmarks).Path; exit 0 }
    $env:GH_CONFIG_DIR = $GhConfigDir
    Read-State

    if ($Restart) {
        $outward = @('push', 'tag', 'prerelease', 'latest', 'install' | Where-Object { Test-Done $_ })
        if ($outward) { Fail "-Restart is refused: $($outward -join ', ') already happened" 'A new version is needed.' }
        if (-not $Run) { Fail '-Restart needs -Run' }
        $stamp = $first = Get-Date -Format 'yyyyMMdd-HHmmss'
        # a second -Restart within the same second: the earlier one keeps its name
        for ($i = 2; (Test-Path -LiteralPath "$statePath.$stamp") -or (Test-Path -LiteralPath "$assets.$stamp"); $i++) { $stamp = "$first-$i" }
        foreach ($path in $statePath, $assets) { if (Test-Path -LiteralPath $path) { Move-Item -LiteralPath $path -Destination "$path.$stamp" } }
        Read-State
    }

    $mode = if ($Run) { 'run' } else { 'DRY RUN: nothing is changed; add -Run to do it' }
    Say "Release $tag of $Repository ($mode)"
    $number = 0
    foreach ($stage in $stages) {
        $number++
        $name = $stage.Name
        $approve = if ($stage.ContainsKey('Approve')) { $stage.Approve } else { $null }
        $approved = $approve -and (Get-Variable -Name $approve -ValueOnly).IsPresent
        $label = "[$number/$($stages.Count)] $name"
        if (Test-Done $name) {
            & $stage.Verify
            Say "${label}: done ($($script:state.stages[$name].at))"
        } elseif (-not $Run) {
            Say "${label}: would $($stage.Plan)$(if ($approve) { " [needs -$approve]" })"
            if ($name -eq 'preflight') {
                $result = Invoke-Preflight
                foreach ($note in $result.Notes) { Say "    note: $note" }
                foreach ($problem in $result.Problems) { Say "    would fail: $problem" }
                if (-not $result.Problems.Count) { Say '    every check passes now' }
            }
            if ($name -eq 'sweep-commits') {
                $base = Get-RemoteCommit 'refs/heads/main'
                if ($base -and (Test-GitSuccess cat-file -e "$base^{commit}") -and (Test-Path -LiteralPath $PrivacyPattern)) {
                    $hits = @(Get-CommitHits $base)
                    foreach ($hit in $hits) { Say "    would fail: $hit" }
                    if (-not $hits) { Say '    no hit in the outgoing commits' }
                }
            }
        } else {
            if ($approve -and -not $approved) {
                Say "${label}: stopped. It would $($stage.Plan)."
                Say "Next: run the same command with -$approve added."
                $code = 2
                break
            }
            if ($name -ne 'preflight' -and -not $script:state.commit) { Fail 'the state has no commit; start over with -Restart' }
            Say "${label}: $($stage.Plan)"
            $evidence = & $stage.Act
            $script:state.stages[$name] = @{ at = (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'); approval = $approve; evidence = $evidence }
            Save-State
            Say "${label}: done"
        }
        if ($Through -eq $name) { break }
    }
} catch {
    $failure = $_.Exception
    Say "FAILED: $($failure.Message)"
    if ($failure -is [StageFailure]) { Say "Next: $($failure.Next)" } else { Say $_.ScriptStackTrace; Say 'Next: look at the error; finished stages stay done.' }
    $code = 1
} finally {
    $env:GH_CONFIG_DIR = $previousConfig
}
exit $code
