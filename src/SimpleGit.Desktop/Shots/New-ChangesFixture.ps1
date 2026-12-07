<#
.SYNOPSIS
  Creates a disposable repository under %TEMP% for the Changes renders and checks: committed history with a local
  (unpushed) tip, staged and unstaged changes (modified, added, deleted, renamed, untracked), Unicode and space
  paths, CRLF and LF files, a binary file, and a linked worktree. Uses an isolated global Git config.
.OUTPUTS
  The checkout path. Set GIT_CONFIG_GLOBAL to "<root>\gitconfig" when running the app against it.
#>
param([string] $Root = (Join-Path $env:TEMP 'simplegit-changes-fixture'))
$ErrorActionPreference = 'Stop'
if (Test-Path $Root) {
    if (-not (Test-Path (Join-Path $Root '.simplegit-changes-fixture'))) { throw "$Root exists and is not a fixture." }
    Remove-Item -Recurse -Force $Root
}
New-Item -ItemType Directory -Force $Root | Out-Null
New-Item -ItemType File (Join-Path $Root '.simplegit-changes-fixture') | Out-Null
$config = Join-Path $Root 'gitconfig'
Set-Content $config "[user]`n`tname = Alex Morgan`n`temail = alex@example.invalid`n[core]`n`tautocrlf = false`n[init]`n`tdefaultBranch = main`n"
$env:GIT_CONFIG_GLOBAL = $config
$env:GIT_CONFIG_NOSYSTEM = '1'
$repo = Join-Path $Root 'orchard'
git init -q $repo
function W([string] $path, [string] $text) {
    $full = Join-Path $repo $path
    New-Item -ItemType Directory -Force (Split-Path $full) | Out-Null
    [IO.File]::WriteAllText($full, $text)
}
W 'README.md' "# Orchard`n`nA small sample project.`n"
W 'docs/notes/publishing.md' "Publishing notes`n`nThe site is served from docs.`n"
W 'src/app/Main.cs' "namespace Orchard;`n`npublic static class Program`n{`n    public static int Main() => 0;`n}`n"
W 'src/app/Routes.cs' "namespace Orchard;`n`npublic static class Routes`n{`n}`n"
W 'src/legacy/OldHelper.cs' "// old helper`n"
W 'space dir/file with spaces.txt' "spaces`n"
W 'unicode/zażółć gęślą.txt' "unicode`n"
W 'eol/crlf.txt' "line one`r`nline two`r`n"
W 'eol/lf.txt' "line one`nline two`n"
W 'eol/crlf-to-nonl.txt' "keep`r`nlast`r`n"
W 'src/app/Large.cs' ((1..400 | ForEach-Object { "    var line$_ = $_;" }) -join "`n")
New-Item -ItemType Directory -Force (Join-Path $repo 'assets') | Out-Null
[IO.File]::WriteAllBytes((Join-Path $repo 'assets/logo.bin'), [byte[]](0..255))
git -C $repo add -A
git -C $repo commit -q -m "Initial import"
W 'docs/redirects.md' "| From | To |`n| --- | --- |`n| /docs/* | /guide/ |`n"
git -C $repo add -A
git -C $repo commit -q -m "Add redirect table for the old documentation URLs" -m "The site used to be served from docs, so old links still arrive there."
git -C $repo worktree add -q -b feature/redirect-cleanup (Join-Path $Root 'orchard-redirect-cleanup')
# Staged: a rename, an added file, a modification.
git -C $repo mv src/legacy/OldHelper.cs src/app/Helper.cs
W 'src/app/Settings.cs' "namespace Orchard;`n`npublic sealed record Settings(string Root);`n"
git -C $repo add src/app/Settings.cs
W 'docs/notes/publishing.md' "Publishing notes`n`nThe site is served from guide.`n"
git -C $repo add docs/notes/publishing.md
# Unstaged: modifications (one also staged), a deletion, untracked files with spaces and Unicode.
W 'README.md' "# Orchard`n`nA small sample project.`n`nSee docs/redirects.md for moved pages.`n"
W 'src/app/Main.cs' "namespace Orchard;`n`npublic static class Program`n{`n    public static int Main(string[] args) => args.Length;`n}`n"
W 'docs/notes/publishing.md' "Publishing notes`n`nThe site is served from guide.`nThe publish root is configured in the host.`n"
Remove-Item (Join-Path $repo 'src/app/Routes.cs')
W 'space dir/new notes.txt' "untracked with spaces`n"
W 'unicode/новый файл.md' "untracked unicode`n"
W 'eol/crlf.txt' "line one`r`nline two changed`r`n"
# The last line loses its line ending: "No newline at end of file" on the new side.
W 'eol/crlf-to-nonl.txt' "keep`r`nlast"
W 'src/app/Large.cs' ((1..400 | ForEach-Object { if ($_ % 4 -eq 0) { "    var line$_ = $_ * 2;" } else { "    var line$_ = $_;" } }) -join "`n")
$repo
