<#
.SYNOPSIS
  Builds the disposable repositories for the Windows QA run under -Root (must be inside the QA work folder).
  Every Git call uses the private configuration <WorkDir>\gitconfig (GIT_CONFIG_GLOBAL, GIT_CONFIG_NOSYSTEM=1).

.PARAMETER Shape
  One or more of: basic, empty, bare, detached, worktrees, conflicts, renames, merges, content, twin. "all" builds all.
  Each shape is made in <Root>\<shape>; an existing folder is replaced only if it holds the .simplegit-qa marker.
#>
param(
    [Parameter(Mandatory)] [string] $Root,
    [Parameter(Mandatory)] [string] $GitConfig,
    [string[]] $Shape = @('all')
)
$ErrorActionPreference = 'Stop'
$env:GIT_CONFIG_GLOBAL = $GitConfig
$env:GIT_CONFIG_NOSYSTEM = '1'
$env:GIT_TERMINAL_PROMPT = '0'
$env:GIT_AUTHOR_DATE = $null
if ($Root -notmatch 'simplegit-qa-win-') { throw "Root must be inside the QA work folder: $Root" }
New-Item -ItemType Directory -Force $Root | Out-Null

function G { & git @args; if ($LASTEXITCODE -ne 0) { throw "git $args failed ($LASTEXITCODE)" } }
function GQ { & git @args 2>$null | Out-Null; $global:LASTEXITCODE = 0 }   # allowed to fail (merge conflicts)
function W([string] $repo, [string] $path, [string] $text) {
    $full = Join-Path $repo $path
    New-Item -ItemType Directory -Force (Split-Path $full) | Out-Null
    [IO.File]::WriteAllText($full, $text, [Text.UTF8Encoding]::new($false))
}
function Fresh([string] $name) {
    $dir = Join-Path $Root $name
    if (Test-Path $dir) {
        if (-not (Test-Path (Join-Path $dir '.simplegit-qa'))) { throw "$dir exists without marker" }
        Get-ChildItem -Recurse -Force $dir | ForEach-Object { if (-not $_.PSIsContainer) { $_.Attributes = 'Normal' } }
        Remove-Item -Recurse -Force $dir
    }
    New-Item -ItemType Directory $dir | Out-Null
    New-Item -ItemType File (Join-Path $dir '.simplegit-qa') | Out-Null
    return $dir
}
$all = $Shape -contains 'all'
$made = [ordered]@{}

# basic: a bare "remote", a clone with upstream, five commits, staged + unstaged + untracked changes
if ($all -or $Shape -contains 'basic') {
    $d = Fresh 'basic'
    G init -q --bare "$d\remote.git"
    G init -q "$d\work"; $w = "$d\work"
    W $w 'README.md' "# Basic`n`nline 2`n"
    W $w 'src/app.txt' ((1..60 | ForEach-Object { "app line $_" }) -join "`n") ; Add-Content "$w\src\app.txt" ''
    W $w 'docs/guide.md' "guide`n"
    G -C $w add -A; G -C $w commit -q -m 'Initial commit' -m 'Body of the initial commit.'
    foreach ($i in 1..4) { W $w "notes/n$i.txt" "note $i`n"; G -C $w add -A; G -C $w commit -q -m "Add note $i" }
    G -C $w remote add origin "$d\remote.git"; G -C $w push -q -u origin main
    W $w 'staged-new.txt' "staged new`n"; G -C $w add staged-new.txt
    W $w 'README.md' "# Basic`n`nline 2 changed`n"
    W $w 'src/app.txt' ((1..60 | ForEach-Object { if ($_ -eq 30) { "app line 30 edited" } else { "app line $_" } }) -join "`n")
    W $w 'untracked one.txt' "u1`n"; W $w 'untracked-two.txt' "u2`n"
    $made.basic = $w
}

# twin: same content as basic, for CLI comparison of write workflows (built identically with fixed dates)
if ($all -or $Shape -contains 'twin') {
    foreach ($name in 'twinA', 'twinB') {
        $d = Fresh $name
        $env:GIT_AUTHOR_DATE = '2026-01-01T10:00:00Z'; $env:GIT_COMMITTER_DATE = '2026-01-01T10:00:00Z'
        G init -q --bare "$d\remote.git"
        G init -q "$d\work"; $w = "$d\work"
        W $w 'README.md' "# Twin`n"
        W $w 'a.txt' "a`n"; W $w 'b.txt' "b`n"; W $w 'c.txt' "c`n"
        G -C $w add -A; G -C $w commit -q -m 'Initial commit'
        foreach ($i in 1..5) { W $w "c$i.txt" "commit $i`n"; G -C $w add -A; G -C $w commit -q -m "Commit $i" -m "Body $i" }
        G -C $w remote add origin "$d\remote.git"; G -C $w push -q -u origin main
        foreach ($i in 6..9) { W $w "c$i.txt" "commit $i`n"; G -C $w add -A; G -C $w commit -q -m "Local $i" }
        W $w 'a.txt' "a changed`n"; W $w 'b.txt' "b changed`n"; W $w 'c.txt' "c changed`n"; W $w 'new.txt' "new`n"
        $env:GIT_AUTHOR_DATE = $null; $env:GIT_COMMITTER_DATE = $null
        $made[$name] = $w
    }
}

if ($all -or $Shape -contains 'empty') {
    $d = Fresh 'empty'; G init -q "$d\repo"; W "$d\repo" 'first.txt' "first`n"; $made.empty = "$d\repo"
}

if ($all -or $Shape -contains 'bare') {
    $d = Fresh 'bare'; G init -q "$d\src"; W "$d\src" 'a.txt' "a`n"; G -C "$d\src" add -A; G -C "$d\src" commit -q -m 'Bare content'
    W "$d\src" 'b.txt' "b`n"; G -C "$d\src" add -A; G -C "$d\src" commit -q -m 'Second bare commit'
    G clone -q --bare "$d\src" "$d\repo.git"; $made.bare = "$d\repo.git"
}

if ($all -or $Shape -contains 'detached') {
    $d = Fresh 'detached'; $w = "$d\repo"; G init -q $w
    foreach ($i in 1..3) { W $w "f$i.txt" "f$i`n"; G -C $w add -A; G -C $w commit -q -m "Commit $i" }
    G -C $w checkout -q --detach HEAD~1; W $w 'f1.txt' "changed while detached`n"; $made.detached = $w
}

if ($all -or $Shape -contains 'worktrees') {
    $d = Fresh 'worktrees'; $w = "$d\main"; G init -q $w
    W $w 'a.txt' "a`n"; G -C $w add -A; G -C $w commit -q -m 'Base'
    G -C $w branch feature; G -C $w branch locked-branch; G -C $w branch spare; G -C $w branch merged-old
    G -C $w worktree add -q "$d\wt-feature" feature
    G -C $w worktree add -q "$d\wt-locked" locked-branch
    G -C $w worktree lock --reason 'QA lock reason' "$d\wt-locked"
    G -C $w worktree add -q --detach "$d\wt-detached" HEAD
    W "$d\wt-feature" 'feature.txt' "feature work`n"
    W $w 'main-draft.txt' "main draft`n"
    $made.worktrees = $w
}

if ($all -or $Shape -contains 'conflicts') {
    $d = Fresh 'conflicts'; $w = "$d\repo"; G init -q $w
    W $w 'both.txt' "base`n"; W $w 'deleted.txt' "keep me`n"; W $w 'common.txt' "common`n"
    G -C $w add -A; G -C $w commit -q -m 'Base'
    G -C $w checkout -q -b theirs
    W $w 'both.txt' "theirs`n"; Remove-Item "$w\deleted.txt"; W $w 'added.txt' "added by theirs`n"
    G -C $w add -A; G -C $w commit -q -m 'Theirs'
    G -C $w checkout -q main
    W $w 'both.txt' "ours`n"; W $w 'deleted.txt' "modified by ours`n"; W $w 'added.txt' "added by ours`n"
    G -C $w add -A; G -C $w commit -q -m 'Ours'
    GQ -C $w merge theirs
    $made.conflicts = $w
}

if ($all -or $Shape -contains 'renames') {
    $d = Fresh 'renames'; $w = "$d\repo"; G init -q $w
    W $w 'plain.txt' ((1..30 | ForEach-Object { "plain $_" }) -join "`n")
    W $w 'edited.txt' ((1..30 | ForEach-Object { "edited $_" }) -join "`n")
    G -C $w add -A; G -C $w commit -q -m 'Before renames'
    G -C $w mv plain.txt plain-renamed.txt
    G -C $w mv edited.txt edited-renamed.txt
    W $w 'edited-renamed.txt' ((1..30 | ForEach-Object { if ($_ -eq 15) { 'edited fifteen CHANGED' } else { "edited $_" } }) -join "`n")
    G -C $w add -A; G -C $w commit -q -m 'Rename plain and with edit'
    # an uncommitted staged rename too
    G -C $w mv plain-renamed.txt plain-again.txt
    $made.renames = $w
}

if ($all -or $Shape -contains 'merges') {
    $d = Fresh 'merges'; $w = "$d\repo"; G init -q $w
    W $w 'base.txt' "base`n"; G -C $w add -A; G -C $w commit -q -m 'Base'
    foreach ($b in 'one', 'two', 'three') { G -C $w checkout -q -b $b main; W $w "$b.txt" "$b`n"; G -C $w add -A; G -C $w commit -q -m "Branch $b" }
    G -C $w checkout -q -b side main; W $w 'side.txt' "side`n"; G -C $w add -A; G -C $w commit -q -m 'Branch side'
    G -C $w checkout -q main; W $w 'main.txt' "main`n"; G -C $w add -A; G -C $w commit -q -m 'Main work'
    G -C $w merge -q --no-ff -m 'Merge side (two parents)' side
    G -C $w merge -q --no-ff -m 'Octopus merge one two three' one two three
    $made.merges = $w
}

if ($all -or $Shape -contains 'content') {
    $d = Fresh 'content'; $w = "$d\repo"; G init -q $w
    G -C $w config core.autocrlf false
    G -C $w config core.longpaths true
    $paths = [ordered]@{
        'кириллица/файл.txt' = "кириллица`n"; '中文/文件.txt' = "中文`n"; 'emoji/😀 smile.txt' = "emoji`n"
        'combining/café.txt' = "combining`n"; ('combining/cafe' + [char]0x301 + '-nfd.txt') = "nfd`n"; 'space dir/name with spaces.txt' = "spaces`n"
        'eol/crlf.txt' = "one`r`ntwo`r`nthree`r`n"; 'eol/lf.txt' = "one`ntwo`nthree`n"; 'eol/mixed.txt' = "one`r`ntwo`nthree`r`n"
        'ws/whitespace.txt' = "alpha beta`ngamma`n"; 'nonl.txt' = "no newline at end"; 'empty.txt' = ''
        'long/longline.txt' = ('x' * 12000) + "`n"; 'mode.sh' = "#!/bin/sh`necho hi`n"
    }
    foreach ($k in $paths.Keys) { W $w $k $paths[$k] }
    $deep = 'very-long-directory-name-number-one/very-long-directory-name-number-two/very-long-directory-name-number-three/very-long-directory-name-number-four/a-file-with-a-long-name-for-testing.txt'
    W $w $deep "deep`n"
    New-Item -ItemType Directory -Force "$w\bin" | Out-Null; [IO.File]::WriteAllBytes("$w\bin\data.bin", [byte[]](0..255))
    G -C $w add -A; G -C $w commit -q -m 'Content baseline'
    # A submodule entry (local path; protocol.file.allow only for this command)
    G init -q "$d\sub"; W "$d\sub" 's.txt' "s`n"; G -C "$d\sub" add -A; G -C "$d\sub" commit -q -m 'Sub'
    G -C $w -c protocol.file.allow=always submodule -q add "$d\sub" sub; G -C $w commit -q -m 'Add submodule'
    # Working changes of every kind
    W $w 'кириллица/файл.txt' "кириллица изменена`n"; W $w '中文/文件.txt' "中文 改变`n"; W $w 'emoji/😀 smile.txt' "emoji changed`n"
    W $w 'combining/café.txt' "combining changed`n"; W $w 'space dir/name with spaces.txt' "spaces changed`n"
    W $w 'eol/crlf.txt' "one`r`ntwo changed`r`nthree`r`n"; W $w 'eol/lf.txt' "one`r`ntwo`r`nthree`r`n"
    W $w 'eol/mixed.txt' "one`ntwo`nthree`n"; W $w 'ws/whitespace.txt' "alpha  beta  `ngamma`n"
    W $w 'nonl.txt' "no newline at end, edited"; W $w 'empty.txt' "now has text`n"
    W $w 'long/longline.txt' (('x' * 6000) + 'CHANGED' + ('x' * 6000) + "`n")
    [IO.File]::WriteAllBytes("$w\bin\data.bin", [byte[]](255..0))
    G -C $w update-index --chmod=+x mode.sh
    W $w $deep "deep changed`n"
    W $w 'new-empty.txt' ''
    $made.content = $w
}

$made | ConvertTo-Json | Set-Content (Join-Path $Root 'repos.json')
$made
