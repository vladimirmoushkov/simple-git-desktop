<#
.SYNOPSIS
  Generates a disposable checkout for timing comparison reads (tools/nogit/README.md, "Timing the comparison reads"):
  120 small source files of about 80 lines, three commits, then 20 unstaged edits, 20 staged edits, 20 files that are
  both, 10 untracked files. Runs Git (the oracle) with a private configuration;
  nothing is created outside -Out.
#>
param([Parameter(Mandatory)] [string] $Out)
$ErrorActionPreference = 'Stop'
$Out = [IO.Path]::GetFullPath($Out)
if (Test-Path $Out) { throw "$Out exists; refusing to touch it." }
New-Item -ItemType Directory -Force $Out | Out-Null
$private = Join-Path ([IO.Path]::GetTempPath()) ("sgd-diff-fixture-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $private | Out-Null
$env:GIT_CONFIG_GLOBAL = Join-Path $private 'gitconfig'
$env:GIT_CONFIG_NOSYSTEM = '1'
$env:HOME = $private
$env:XDG_CONFIG_HOME = Join-Path $private 'xdg'
Set-Content -NoNewline -Path $env:GIT_CONFIG_GLOBAL -Value ""
function G { & git -C $Out @args; if ($LASTEXITCODE -ne 0) { throw "git $args failed" } }
G init --quiet --initial-branch=main
G config user.name 'Fixture Author'; G config user.email 'fixture@example.com'
G config core.autocrlf false; G config gc.auto 0
function Body([int]$n, [string]$tag) {
    (1..80 | ForEach-Object { if ($_ % 10 -eq 0) { "" } else { "fn item_${n}_$_() { let value = $_ + $n; $tag }" } }) -join "`n"
}
foreach ($i in 1..120) { New-Item -ItemType Directory -Force "$Out/src/m$($i % 8)" | Out-Null; [IO.File]::WriteAllText("$Out/src/m$($i % 8)/file$i.rs", (Body $i 'base') + "`n") }
G add -A; G commit --quiet -m 'base'
foreach ($i in 1..120) { if ($i % 3 -eq 0) { [IO.File]::WriteAllText("$Out/src/m$($i % 8)/file$i.rs", (Body $i 'second') + "`n") } }
G add -A; G commit --quiet -m 'second'
foreach ($i in 1..120) { if ($i % 5 -eq 0) { [IO.File]::WriteAllText("$Out/src/m$($i % 8)/file$i.rs", (Body $i 'third') + "`n") } }
G add -A; G commit --quiet -m 'third'
foreach ($i in 21..60) { [IO.File]::WriteAllText("$Out/src/m$($i % 8)/file$i.rs", (Body $i 'staged') + "`n") }
G add -A
foreach ($i in 1..20) { [IO.File]::WriteAllText("$Out/src/m$($i % 8)/file$i.rs", (Body $i 'unstaged') + "`n") }
foreach ($i in 41..60) { [IO.File]::WriteAllText("$Out/src/m$($i % 8)/file$i.rs", (Body $i 'both') + "`n") }
foreach ($i in 1..10) { [IO.File]::WriteAllText("$Out/new$i.rs", (Body $i 'untracked') + "`n") }
Remove-Item -Recurse -Force $private
Write-Output "fixture ready: $Out"
