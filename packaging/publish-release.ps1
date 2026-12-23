#requires -Version 7.4
<#
.SYNOPSIS
  Assembles the files of a Rust-edition release from the packages workflow's artifacts and, with -Create, creates the
  GitHub pre-release. Run by the maintainer; nothing runs it by itself.

.DESCRIPTION
  1. Finds the run of .github/workflows/rust-packages.yml that the tag's push started (or takes -RunId), and checks
     that it ran on the tag's commit and succeeded (a -RunId that did not succeed is refused with -Create).
  2. Downloads its three artifacts (rust-packages-windows-x64, -linux-x64, -macos-arm64; GitHub keeps them 14 days).
  3. Checks every package against the SHA256SUMS of its own artifact, and finds the eight release packages by their
     exact names for this version (docs/PACKAGING.md, "Publishing a release"):
       SimpleGitDesktop-<version>-win-x64.zip, -win-x64.msi, -linux-x64.tar.gz, -osx-arm64.zip, -osx-arm64.dmg
       simple-git-desktop_<deb version>_amd64.deb, simple-git-desktop-<deb version>-1.x86_64.rpm,
       simple-git-desktop-<arch version>-1-x86_64.pkg.tar.zst
  4. Copies them into <OutputDirectory>. GitHub changes characters it does not accept in an asset name (the "~" of a
     pre-release's Debian and RPM version becomes "."), so the files are named that way here, and the SHA256SUMS the
     release carries is written over those names.
  5. Writes one SHA256SUMS over the eight files (sha256sum -c compatible, LF, sorted). The Microsoft Store's MSIX is
     NOT in it and not on the release (it is unsigned until the Store signs it): it is copied to <OutputDirectory>/store
     for Partner Center.
     With -Reuse, a folder that an earlier run completed is checked against its SHA256SUMS and used as it is (steps 2 to 5
     are not repeated), and one an earlier run left unfinished is assembled again.
  6. Without -Create it stops there and prints the `gh release create` command. With -Create it runs it:
     always a pre-release (`--prerelease`), on the existing tag (`--verify-tag`). Once the release smoke test passes,
     mark it the latest release by hand: gh release edit <tag> --prerelease=false --latest

  packaging/release.ps1 runs this script in its assemble and prerelease stages.

  Needs: gh (signed in with the rights to create releases, for -Create; for the downloads it needs read access to
  the repository's Actions), git, PowerShell 7.4. Never pushes, never tags.

.EXAMPLE
  pwsh packaging/publish-release.ps1 -Tag v1.0.0-rc.1 -NotesFile artifacts/release-notes-1.0.0-rc.1.md
  pwsh packaging/publish-release.ps1 -Tag v1.0.0-rc.1 -NotesFile notes.md -Create
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Tag,
    [Parameter(Mandatory)] [string] $NotesFile,
    [string] $Title,
    [string] $RunId,
    [string] $OutputDirectory,
    [string] $Repo,
    [string] $GhPath,
    [switch] $Reuse,
    [switch] $Create
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Resolve-Path (Join-Path $PSScriptRoot '..')

if ($Tag -notmatch '^v((\d+\.\d+\.\d+)(?:-([0-9A-Za-z.]+))?)$') { throw "'$Tag' is not v<major>.<minor>.<patch>[-<pre-release>]" }
$version = $Matches[1]; $numeric = $Matches[2]
$prerelease = if ($Matches.Count -gt 3 -and $Matches[3]) { $Matches[3] } else { $null }
if (-not (Test-Path -LiteralPath $NotesFile -PathType Leaf)) { throw "Release notes file not found: $NotesFile" }
$NotesFile = (Resolve-Path -LiteralPath $NotesFile).Path
if (-not $Title) {
    $Title = if ($prerelease -match '^rc\.(\d+)$' -and $numeric -match '^(\d+\.\d+)\.0$') { "Simple Git Desktop $($Matches[1]) RC$($prerelease.Substring(3))" } else { "Simple Git Desktop $version" }
}
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $root "artifacts/release/$Tag" }
if (-not $GhPath) {
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { throw 'The GitHub CLI (gh) is not on the path' }
    $GhPath = 'gh'
}
$repoArgs = if ($Repo) { @('--repo', $Repo) } else { @() }

function Invoke-Gh {
    $output = & $GhPath @args   # gh's own messages (stderr) show on the console
    if ($LASTEXITCODE -ne 0) { throw "gh $($args -join ' ') failed with exit code $LASTEXITCODE" }
    $output
}

# ---------------------------------------------------------------- 1. the run
$tagCommit = $null
if (Get-Command git -ErrorAction SilentlyContinue) {
    $tagCommit = (& git -C $root rev-parse --verify --quiet "refs/tags/$Tag^{commit}" 2>$null)
    if ($LASTEXITCODE -ne 0) { $tagCommit = $null }
}
if (-not $tagCommit) { Write-Warning "The tag $Tag is not in this checkout: the run's commit is not compared with it. (git fetch --tags)" }

if (-not $RunId) {
    $runs = Invoke-Gh run list @repoArgs --workflow rust-packages.yml --branch $Tag --event push --limit 20 --json 'databaseId,headSha,status,conclusion,createdAt' | ConvertFrom-Json
    $run = @($runs | Where-Object { $_.status -eq 'completed' -and $_.conclusion -eq 'success' } | Sort-Object createdAt -Descending) | Select-Object -First 1
    if (-not $run) {
        $seen = ($runs | ForEach-Object { "$($_.databaseId) $($_.status)/$($_.conclusion)" }) -join '; '
        throw "No successful run of rust-packages.yml for $Tag (runs: $(if ($seen) { $seen } else { 'none' })). Wait for it, or give -RunId."
    }
    $RunId = [string]$run.databaseId
    $runCommit = $run.headSha
} else {
    $run = Invoke-Gh run view $RunId @repoArgs --json 'status,conclusion,headSha,workflowName' | ConvertFrom-Json
    if ($run.conclusion -ne 'success') {
        # its artifacts are uploaded even when a test of the packages failed: they are looked at, never released
        if ($Create) { throw "Run $RunId is $($run.status)/$($run.conclusion), not a success: no release is made from it." }
        Write-Warning "Run $RunId is $($run.status)/$($run.conclusion), not a success."
    }
    $runCommit = $run.headSha
}
if ($tagCommit -and $runCommit -ne $tagCommit) { throw "Run $RunId built $runCommit, the tag $Tag is $tagCommit" }
Write-Host "Run $RunId, commit $runCommit"

# A folder an earlier run completed: its SHA256SUMS is written after the eight files, and .download goes last.
$files = Join-Path $OutputDirectory 'files'
$sumsPath = Join-Path $files 'SHA256SUMS'
$download = Join-Path $OutputDirectory '.download'
$reused = $Reuse -and (Test-Path -LiteralPath $sumsPath) -and -not (Test-Path -LiteralPath $download)
if ($reused) {
    $release = @(foreach ($line in Get-Content -LiteralPath $sumsPath) {
        if ($line -notmatch '^([0-9a-f]{64})  (.+)$') { continue }
        $hash = $Matches[1]; $name = $Matches[2]
        $path = Join-Path $files $name
        if (-not (Test-Path -LiteralPath $path) -or (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash -ne $hash) { throw "$path does not match the folder's SHA256SUMS" }
        [pscustomobject]@{ Source = $path; Name = $name; Sha256 = $hash; Size = (Get-Item -LiteralPath $path).Length }
    })
    if ($release.Count -ne 8) { throw "$sumsPath lists $($release.Count) files, not the eight packages" }
    Write-Host "Using the files already in $files (they match their SHA256SUMS)"
} else {
    if ($Reuse) { foreach ($part in $download, $files, (Join-Path $OutputDirectory 'store')) { if (Test-Path -LiteralPath $part) { Remove-Item -Recurse -Force -LiteralPath $part } } }
    if ((Test-Path -LiteralPath $OutputDirectory) -and (Get-ChildItem -LiteralPath $OutputDirectory -Force)) { throw "$OutputDirectory is not empty" }

    # ---------------------------------------------------------------- 2. the artifacts
    New-Item -ItemType Directory -Force $OutputDirectory | Out-Null
    $OutputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path
    $download = Join-Path $OutputDirectory '.download'
    $artifacts = 'windows-x64', 'linux-x64', 'macos-arm64'
    foreach ($artifact in $artifacts) {
        Write-Host "Downloading rust-packages-$artifact"
        Invoke-Gh run download $RunId @repoArgs --name "rust-packages-$artifact" --dir (Join-Path $download $artifact) | Out-Null
    }

    # ---------------------------------------------------------------- 3. the eight packages, by their exact names
    # The names packaging/build.ps1 and packaging/installers/linux.ps1 give a version (the Debian and RPM "~", Arch's dots).
    $debVersion = if ($prerelease) { "$numeric~$prerelease" } else { $numeric }
    $archVersion = if ($prerelease) { "$numeric$($prerelease -replace '-', '.')" } else { $numeric }
    $expected = @(
        @{ Artifact = 'windows-x64'; Name = "SimpleGitDesktop-$version-win-x64.zip" }
        @{ Artifact = 'windows-x64'; Name = "SimpleGitDesktop-$version-win-x64.msi" }
        @{ Artifact = 'linux-x64'; Name = "SimpleGitDesktop-$version-linux-x64.tar.gz" }
        @{ Artifact = 'linux-x64'; Name = "simple-git-desktop_${debVersion}_amd64.deb" }
        @{ Artifact = 'linux-x64'; Name = "simple-git-desktop-$debVersion-1.x86_64.rpm" }
        @{ Artifact = 'linux-x64'; Name = "simple-git-desktop-$archVersion-1-x86_64.pkg.tar.zst" }
        @{ Artifact = 'macos-arm64'; Name = "SimpleGitDesktop-$version-osx-arm64.zip" }
        @{ Artifact = 'macos-arm64'; Name = "SimpleGitDesktop-$version-osx-arm64.dmg" }
    )
    function Find-InArtifact([string] $Artifact, [string] $Name) {
        @(Get-ChildItem -LiteralPath (Join-Path $download $Artifact) -Recurse -File | Where-Object { $_.Name -ceq $Name })
    }
    function Get-ArtifactSums([string] $Artifact) {
        $sums = @{}
        foreach ($file in Get-ChildItem -LiteralPath (Join-Path $download $Artifact) -Recurse -File -Filter SHA256SUMS) {
            foreach ($line in Get-Content -LiteralPath $file.FullName) {
                if ($line -match '^([0-9a-fA-F]{64}) [ *](.+)$') { $sums[$Matches[2]] = $Matches[1].ToLowerInvariant() }
            }
        }
        $sums
    }

    $release = @()
    $problems = @()
    foreach ($item in $expected) {
        $found = @(Find-InArtifact $item.Artifact $item.Name)
        if ($found.Count -ne 1) { $problems += "$($item.Name): $($found.Count) files in rust-packages-$($item.Artifact), expected 1"; continue }
        $listed = (Get-ArtifactSums $item.Artifact)[$item.Name]
        $have = (Get-FileHash -Algorithm SHA256 -LiteralPath $found[0].FullName).Hash.ToLowerInvariant()
        if (-not $listed) { $problems += "$($item.Name): not in the artifact's SHA256SUMS"; continue }
        if ($listed -ne $have) { $problems += "$($item.Name): SHA-256 $have, the artifact's SHA256SUMS says $listed"; continue }
        $release += [pscustomobject]@{ Source = $found[0].FullName; Name = ($item.Name -replace '~', '.'); Sha256 = $have; Size = $found[0].Length }
    }
    if ($problems) { throw "The artifacts do not hold the release's files:`n  $($problems -join "`n  ")" }

    # ---------------------------------------------------------------- 4 and 5. the release folder, SHA256SUMS, the MSIX
    $files = Join-Path $OutputDirectory 'files'
    New-Item -ItemType Directory -Force $files | Out-Null
    foreach ($item in $release) { Copy-Item -LiteralPath $item.Source -Destination (Join-Path $files $item.Name) }
    $lines = $release | Sort-Object { $_.Name } -CaseSensitive | ForEach-Object { "$($_.Sha256)  $($_.Name)" }
    $sumsPath = Join-Path $files 'SHA256SUMS'
    [System.IO.File]::WriteAllText($sumsPath, (($lines -join "`n") + "`n"))

    $msix = @(Find-InArtifact 'windows-x64' "SimpleGitDesktop-$version-win-x64.msix")
    if ($msix.Count -eq 1) {
        New-Item -ItemType Directory -Force (Join-Path $OutputDirectory 'store') | Out-Null
        Copy-Item -LiteralPath $msix[0].FullName -Destination (Join-Path $OutputDirectory 'store')
        Write-Host "MSIX kept for Partner Center, not on the release: $(Join-Path $OutputDirectory 'store' $msix[0].Name)"
    } else { Write-Warning "rust-packages-windows-x64 holds $($msix.Count) copies of the MSIX (expected 1)" }
    Remove-Item -Recurse -Force $download
}

# The release folder against its own SHA256SUMS, as release-smoke.yml checks the downloaded files.
$sh = Get-Command sh -ErrorAction SilentlyContinue
if ($sh) {
    # Forward slashes: sha256sum prints a backslash before the hash when the path has one.
    $script = ((Join-Path $PSScriptRoot 'verify-sums.sh') -replace '\\', '/')
    & $sh.Source $script ($files -replace '\\', '/') | ForEach-Object { Write-Host $_ }
    if ($LASTEXITCODE -ne 0) { throw 'verify-sums.sh failed on the release folder' }
} else { Write-Warning 'sh is not on the path: verify-sums.sh was not run on the release folder' }

Write-Host ''
$release | Sort-Object Name | Format-Table Name, @{ n = 'MB'; e = { '{0:N1}' -f ($_.Size / 1MB) } }, Sha256 -AutoSize | Out-String -Width 200 | Write-Host
$arguments = @('release', 'create', $Tag, '--prerelease', '--verify-tag', '--title', $Title, '--notes-file', $NotesFile) + $repoArgs +
    @($release | Sort-Object Name | ForEach-Object { Join-Path $files $_.Name }) + @($sumsPath)

if (-not $Create) {
    Write-Host "Release folder: $files"
    Write-Host 'Not created (no -Create). The command would be:'
    Write-Host ('  gh ' + (($arguments | ForEach-Object { if ($_ -match '\s') { "`"$_`"" } else { $_ } }) -join ' '))
    return
}

Invoke-Gh @arguments | ForEach-Object { Write-Host $_ }
Write-Host "Pre-release $Tag created. The Release smoke test starts when it is published; when it passes: gh release edit $Tag --prerelease=false --latest"
