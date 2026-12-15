<#
.SYNOPSIS
  Source scan for the process gate's blind spot: a launch the job object and the tripwire cannot see, because another
  program starts it with its own PATH (a terminal handed to a running Windows Terminal by wt.exe, a COM/DelegateExecute
  ShellExecute, a service, WMI, Task Scheduler, MSIX activation). Such a launch can only be excluded by reading the code:
  this script fails when any launch plan or argument list in crates/ names Git.

.DESCRIPTION
  Scans the production code of -Root (default: crates/ of this repository): every .rs file except test folders (tests/)
  and test files (*_tests.rs, tests.rs, test_*.rs, test_support.rs). Inside a file, only the ITEM that follows a
  `#[cfg(test)]` or `#[test]` attribute is skipped (brace-matched, or up to its `;`, aware of strings, comments and
  character literals): production code after a test module is scanned. A hit is a code line (not a comment) with
    - a string literal that is exactly "git", "git.exe" or "git.cmd" (a program name or an argument that names Git), or
    - a command text that begins with `git <verb>` or `git --option` (git show, git --no-pager show, ...), contains
      `; git <verb>`, `&& git <verb>`, or hands such a text to a shell in one literal (`cmd /c git status`, `sh -c 'git log'`), or
    - a path ending in \git.exe or /git (for example a candidate list), or
    - a terminal or shell launcher literal (wt.exe, powershell, osascript, x-terminal-emulator, xdg-open, sh, ...) on a
      line with a literal that names git, or
    - the selected Git executable handed on (`git.executable`), or an argument list with Git-only options
      (`"--no-pager"`, `"--no-ext-diff"`, `"--format=fuller"`, ...), or
    - a launch call (`Command::new`, `run_in_terminal`, `ShellExecute*`, `CreateProcess*`) whose argument is a variable or
      field with git in its name (a launch built from a variable holding a Git path).
  Known and accepted launches are listed in -AllowList (default tools/nogit/scan-allow.txt, one `path-regex|line-regex`
  per line, `#` comments): the list is the inventory of what still starts Git or looks for it, and it must be empty when
  the migration is complete. A hit that is not on the list fails the scan (exit 1); an entry that matches no hit is
  reported as stale (it never fails the scan, so the list can be cleaned up as launches go away).

  -SelfTest scans scan-fixture/ (planted launches, an empty allow list) and fails unless every line marked `// plant` is
  found and no line marked `// skip` is: the scan's positive control.

  The scan is a tripwire for the code review, not a proof: a command text built from pieces (`format!("{} show", tool)`)
  is not found. It complements the gate (which sees what runs), and the README says what neither sees.

.EXAMPLE
  pwsh -NoProfile -File tools/nogit/scan-launch-plans.ps1
  pwsh -NoProfile -File tools/nogit/scan-launch-plans.ps1 -SelfTest
#>
param(
    [string] $Root = (Join-Path $PSScriptRoot '..\..\crates'),
    [string] $AllowList = (Join-Path $PSScriptRoot 'scan-allow.txt'),
    [switch] $ShowAll,
    # Prints allow-list entries (path|line regex) for every current hit, to build or refresh the inventory.
    [switch] $PrintInventory,
    # The positive control: scans scan-fixture/ and checks the planted launches.
    [switch] $SelfTest
)
$ErrorActionPreference = 'Stop'
if ($SelfTest) { $Root = Join-Path $PSScriptRoot 'scan-fixture'; $AllowList = Join-Path ([IO.Path]::GetTempPath()) 'sgd-scan-no-such-allow-list.txt' }
$Root = [IO.Path]::GetFullPath($Root)
Add-Type -Language CSharp -TypeDefinition @'
using System;
using System.Collections.Generic;
public static class RustTestMask
{
    // Returns, per line (0-based), whether the line is inside an item that follows #[cfg(test)] or #[test].
    public static bool[] Mask(string text)
    {
        int n = text.Length;
        var lineOf = new int[n + 1];
        int line = 0;
        for (int i = 0; i < n; i++) { lineOf[i] = line; if (text[i] == '\n') line++; }
        lineOf[n] = line;
        var mask = new bool[line + 2];
        int pos = 0;
        while (pos < n)
        {
            int attr = FindAttribute(text, pos);
            if (attr < 0) break;
            int end = SkipItem(text, attr);
            for (int l = lineOf[attr]; l <= lineOf[Math.Min(end, n)]; l++) mask[l] = true;
            pos = Math.Max(end, attr + 1);
        }
        return mask;
    }

    static int FindAttribute(string t, int from)
    {
        int i = from;
        while (i < t.Length)
        {
            int s = Skip(t, i);
            if (s != i) { i = s; continue; }
            if (t[i] == '#' && i + 1 < t.Length && t[i + 1] == '[')
            {
                int close = t.IndexOf(']', i);
                if (close < 0) return -1;
                string body = t.Substring(i + 2, close - i - 2).Replace(" ", "");
                if (body == "cfg(test)" || body == "test" || body.StartsWith("cfg(all(test,")) return i;
                i = close + 1;
                continue;
            }
            i++;
        }
        return -1;
    }

    // From an attribute: skips further attributes, then the item up to its closing brace or its ';'. Returns the end index.
    static int SkipItem(string t, int attr)
    {
        int i = attr;
        int paren = 0, bracket = 0;
        while (i < t.Length)
        {
            int s = Skip(t, i);
            if (s != i) { i = s; continue; }
            char c = t[i];
            if (c == '#' && i + 1 < t.Length && t[i + 1] == '[') { int close = t.IndexOf(']', i); if (close < 0) return t.Length; i = close + 1; continue; }
            if (c == '(') paren++;
            else if (c == ')') paren--;
            else if (c == '[') bracket++;
            else if (c == ']') bracket--;
            else if (c == ';' && paren <= 0 && bracket <= 0) return i;
            else if (c == '{' && paren <= 0 && bracket <= 0)
            {
                int depth = 0;
                while (i < t.Length)
                {
                    int s2 = Skip(t, i);
                    if (s2 != i) { i = s2; continue; }
                    if (t[i] == '{') depth++;
                    else if (t[i] == '}') { depth--; if (depth == 0) return i; }
                    i++;
                }
                return t.Length;
            }
            i++;
        }
        return t.Length;
    }

    // If a comment, string, raw string or character literal starts at i, the index after it; else i.
    static int Skip(string t, int i)
    {
        int n = t.Length;
        char c = t[i];
        if (c == '/' && i + 1 < n && t[i + 1] == '/') { int e = t.IndexOf('\n', i); return e < 0 ? n : e; }
        if (c == '/' && i + 1 < n && t[i + 1] == '*')
        {
            int depth = 1, j = i + 2;
            while (j < n && depth > 0)
            {
                if (t[j] == '/' && j + 1 < n && t[j + 1] == '*') { depth++; j += 2; }
                else if (t[j] == '*' && j + 1 < n && t[j + 1] == '/') { depth--; j += 2; }
                else j++;
            }
            return j;
        }
        if (c == 'r' && i + 1 < n && (t[i + 1] == '"' || t[i + 1] == '#') && (i == 0 || !(char.IsLetterOrDigit(t[i - 1]) || t[i - 1] == '_')))
        {
            int j = i + 1, hashes = 0;
            while (j < n && t[j] == '#') { hashes++; j++; }
            if (j < n && t[j] == '"')
            {
                string close = "\"" + new string('#', hashes);
                int e = t.IndexOf(close, j + 1, StringComparison.Ordinal);
                return e < 0 ? n : e + close.Length;
            }
            return i;
        }
        if (c == '"')
        {
            int j = i + 1;
            while (j < n && t[j] != '"') { if (t[j] == '\\') j++; j++; }
            return Math.Min(j + 1, n);
        }
        if (c == '\'')
        {
            // 'x', '\n', '\u{..}' are character literals; 'a (a lifetime) is not.
            if (i + 2 < n && t[i + 1] == '\\') { int e = t.IndexOf('\'', i + 2); return e < 0 ? i : e + 1; }
            if (i + 2 < n && t[i + 2] == '\'') return i + 3;
        }
        return i;
    }
}
'@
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
        if ($text -cmatch "(^\s*|(;|&&|\|\||\|)\s*|(/c|-c|-lc|-Command)\s+['`"]?)git(\.exe)?\s+(($verbs)(\s|$|['`"])|-{1,2}[a-z])") { return "command text starting a git command: $($m.Value)" }
        if ($text -match '(?i)[\\/]git(\.exe|\.cmd)$' -or $text -match '^(/usr/bin|/usr/local/bin|/opt/homebrew/bin|/bin)/git$') { return "path of a git executable: $($m.Value)" }
    }
    if ($Code -match '\bgit\.executable\b' -or $Code -match '\.executable\.display\(\)') { return 'the selected Git executable is handed on (a launch plan or a Command)' }
    if ($Code -match '"(--no-pager|--no-ext-diff|--format=fuller|--porcelain=v2|--literal-pathspecs)"') { return 'an argument list with Git-only options' }
    $bare = [regex]::Replace($Code, $literal, '""')
    if ($bare -match '(Command::new|run_in_terminal|ShellExecute\w*|CreateProcess\w*)\s*\(\s*&?\s*(mut\s+)?[\w.:]*(?i:git)[\w.:]*') { return 'a launch call whose argument is a variable or field named for git' }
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
    $text = [IO.File]::ReadAllText($file.FullName)
    $lines = $text -split "`n"
    $skipLine = [RustTestMask]::Mask($text)
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($skipLine[$i]) { continue }
        $line = $lines[$i].TrimEnd("`r")
        $code = $line.TrimStart()
        if ($code.StartsWith('//')) { continue }
        # drop a trailing line comment that is not inside a string (a simple, conservative cut)
        $cut = [regex]::Replace($code, '^((?:[^"/]|"(?:[^"\\]|\\.)*"|/(?!/))*)//.*$', '$1')
        $reason = Test-Hit $cut
        if ($reason) { $hits.Add([pscustomobject]@{ Path = $rel; Line = $i + 1; Text = $code.Trim(); Reason = $reason }) }
    }
}
if ($SelfTest) {
    # The positive control: every `// plant` line must be a hit, no `// skip` line may be.
    $fixtureLines = @([IO.File]::ReadAllLines((Join-Path $Root 'planted_launches.rs')))
    $hitLines = @($hits | ForEach-Object { $_.Line })
    $failures = [System.Collections.Generic.List[string]]::new()
    $planted = 0
    for ($i = 0; $i -lt $fixtureLines.Count; $i++) {
        if ($fixtureLines[$i] -match '// plant$') { $planted++; if ($hitLines -notcontains ($i + 1)) { $failures.Add("MISSED planted launch at line $($i + 1): $($fixtureLines[$i].Trim())") } }
        if ($fixtureLines[$i] -match '// skip$' -and $hitLines -contains ($i + 1)) { $failures.Add("FALSE HIT at line $($i + 1): $($fixtureLines[$i].Trim())") }
    }
    foreach ($failure in $failures) { Write-Host $failure }
    Write-Host "self-test: $planted planted launch(es), $($hits.Count) hit(s), $($failures.Count) problem(s)"
    if ($failures.Count -eq 0 -and $planted -gt 0) { Write-Host 'SCAN SELFTEST PASS'; exit 0 }
    Write-Host 'SCAN SELFTEST FAIL'; exit 1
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
