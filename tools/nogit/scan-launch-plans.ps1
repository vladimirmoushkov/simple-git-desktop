<#
.SYNOPSIS
  Source scan for the process gate's blind spot: a launch the job object and the tripwire cannot see, because another
  program starts it with its own PATH (a terminal handed to a running Windows Terminal by wt.exe, a COM/DelegateExecute
  ShellExecute, a service, WMI, Task Scheduler, MSIX activation). Such a launch can only be excluded by reading the code:
  this script fails when any launch plan or argument list in crates/ names Git.

.DESCRIPTION
  Scans the production code of -Root (default: crates/ of this repository): every .rs file except test folders
  (tests/), test files (*_tests.rs, tests.rs, test_*.rs, test_support.rs) and everything after the first `#[cfg(test)]` of a
  file (test modules sit at the end of a file here). A hit is a code line (not a comment) with a string literal that is
    - exactly "git", "git.exe" or "git.cmd" (a program name or an argument that names Git), or
    - a command text that begins with `git <verb>` (git show, git log, ...) or contains `; git <verb>` or `&& git <verb>`, or
    - a path ending in \git.exe or /git (for example a candidate list), or
    - a terminal or shell launcher literal (wt.exe, powershell, osascript, x-terminal-emulator, xdg-open, sh, ...) on a
      line with a literal that names git, or
    - the selected Git executable handed on (`git.executable`), or an argument list with Git-only options
      (`"--no-pager"`, `"--no-ext-diff"`, `"--format=fuller"`, ...).
  Known and accepted launches are listed in -AllowList (default tools/nogit/scan-allow.txt, one `path-regex|line-regex`
  per line, `#` comments): the list is the inventory of what still starts Git, and it must be empty when the migration is
  complete. A hit that is not on the list fails the scan (exit 1); an entry that matches no hit is reported as stale
  (it never fails the scan, so the list can be cleaned up as launches go away).

  The scan is a tripwire for the code review, not a proof: a command text built from pieces (`format!("{} show", tool)`)
  is not found. It complements the gate (which sees what runs), and the README says what neither sees.

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/scan-launch-plans.ps1
#>
param(
    [string] $Root = (Join-Path $PSScriptRoot '..\..\crates'),
    [string] $AllowList = (Join-Path $PSScriptRoot 'scan-allow.txt'),
    [switch] $ShowAll,
    # Prints allow-list entries (path|line regex) for every current hit, to build or refresh the inventory.
    [switch] $PrintInventory
)
$ErrorActionPreference = 'Stop'
$Root = [IO.Path]::GetFullPath($Root)
$allow = @()
if (Test-Path -LiteralPath $AllowList) {
    $allow = @(Get-Content -LiteralPath $AllowList | Where-Object { $_.Trim() -and -not $_.TrimStart().StartsWith('#') } | ForEach-Object {
        $parts = $_ -split '\|', 2
        [pscustomobject]@{ Path = $parts[0].Trim(); Line = $(if ($parts.Count -gt 1) { $parts[1].Trim() } else { '.' }); Used = 0; Text = $_ }
    })
}
$literal = '"((?:[^"\\]|\\.)*)"'
$verbs = 'show|log|status|diff|add|commit|push|pull|fetch|clone|checkout|switch|branch|merge|rebase|reset|stash|tag|remote|config|rev-parse|rev-list|cherry-pick|worktree|submodule|apply|blame|grep|init|ls-files|ls-tree|cat-file|var|version|--version|update-index|write-tree|read-tree|for-each-ref|symbolic-ref|show-ref|restore|clean|mv|rm|gc|maintenance|fsmonitor--daemon'
function Test-Hit([string] $Code) {
    foreach ($m in [regex]::Matches($Code, $literal)) {
        $text = $m.Groups[1].Value
        if ($text -ceq 'git' -or $text -ieq 'git.exe' -or $text -ieq 'git.cmd') { return "program or argument named git: $($m.Value)" }
        if ($text -cmatch "^\s*git\s+($verbs)(\s|$)" -or $text -cmatch "(;|&&|\|\|)\s*git\s+($verbs)(\s|$)") { return "command text starting a git command: $($m.Value)" }
        if ($text -match '(?i)[\\/]git(\.exe|\.cmd)$' -or $text -match '^(/usr/bin|/usr/local/bin|/opt/homebrew/bin|/bin)/git$') { return "path of a git executable: $($m.Value)" }
    }
    if ($Code -match '\bgit\.executable\b' -or $Code -match '\.executable\.display\(\)') { return 'the selected Git executable is handed on (a launch plan or a Command)' }
    if ($Code -match '"(--no-pager|--no-ext-diff|--format=fuller|--porcelain=v2|--literal-pathspecs)"') { return 'an argument list with Git-only options' }
    $launcher = [regex]::Matches($Code, $literal) | Where-Object { $_.Groups[1].Value -match '(?i)(^|[\\/])(wt\.exe|powershell(\.exe)?|pwsh(\.exe)?|cmd(\.exe)?|osascript|x-terminal-emulator|xdg-open|open|sh|bash)$' }
    if ($launcher -and ([regex]::Matches($Code, $literal) | Where-Object { $_.Groups[1].Value -cmatch '\bgit\b' })) { return 'a terminal or shell launcher on a line with a literal that names git' }
    $null
}
$hits = [System.Collections.Generic.List[object]]::new()
$files = Get-ChildItem -LiteralPath $Root -Recurse -Filter *.rs -File | Where-Object {
    $rel = $_.FullName.Substring($Root.Length).TrimStart('\', '/')
    ($rel -notmatch '(^|[\\/])tests[\\/]') -and ($_.Name -notmatch '(_tests|^tests|^test_.*|^test_support)\.rs$')
}
foreach ($file in $files) {
    $rel = $file.FullName.Substring($Root.Length).TrimStart('\', '/') -replace '\\', '/'
    $lines = [IO.File]::ReadAllLines($file.FullName)
    for ($i = 0; $i -lt $lines.Count; $i++) {
        $line = $lines[$i]
        if ($line -match '^\s*#\[cfg\(test\)\]') { break }
        $code = $line.TrimStart()
        if ($code.StartsWith('//')) { continue }
        # drop a trailing line comment that is not inside a string (a simple, conservative cut)
        $cut = [regex]::Replace($code, '^((?:[^"/]|"(?:[^"\\]|\\.)*"|/(?!/))*)//.*$', '$1')
        $reason = Test-Hit $cut
        if ($reason) { $hits.Add([pscustomobject]@{ Path = $rel; Line = $i + 1; Text = $code.Trim(); Reason = $reason }) }
    }
}
if ($PrintInventory) { foreach ($hit in $hits) { '{0}|^{1}$' -f ('^' + [regex]::Escape($hit.Path) + '$'), [regex]::Escape($hit.Text) }; exit 0 }
$unlisted = [System.Collections.Generic.List[object]]::new()
foreach ($hit in $hits) {
    $entry = $allow | Where-Object { $hit.Path -match $_.Path -and $hit.Text -match $_.Line } | Select-Object -First 1
    if ($entry) { $entry.Used++ } else { $unlisted.Add($hit) }
}
Write-Host "scanned $($files.Count) production source file(s) under crates/: $($hits.Count) hit(s), $($hits.Count - $unlisted.Count) on the allow list, $($unlisted.Count) not"
if ($ShowAll) { foreach ($hit in $hits) { Write-Host ("  {0}:{1}  {2}`n      {3}" -f $hit.Path, $hit.Line, $hit.Reason, $hit.Text) } }
foreach ($hit in $unlisted) { Write-Host ("LAUNCH NAMES GIT  {0}:{1}  {2}`n      {3}" -f $hit.Path, $hit.Line, $hit.Reason, $hit.Text) }
foreach ($entry in $allow | Where-Object { $_.Used -eq 0 }) { Write-Host "stale allow-list entry (matches no hit): $($entry.Text)" }
if ($unlisted.Count -eq 0) { Write-Host 'SCAN PASS: no launch plan or argument list names git outside the allow list'; exit 0 }
Write-Host "SCAN FAIL: $($unlisted.Count) place(s) name git"
exit 1
