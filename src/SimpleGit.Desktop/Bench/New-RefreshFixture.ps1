<#
.SYNOPSIS
  Creates a disposable superproject for the refresh benchmark (--refresh-bench): about 17,000 tracked files, four
  initialized submodules (two large) with large untracked and ignored trees inside, and a linked worktree.

.DESCRIPTION
  Layout under -Root (marked with .simplegit-refresh-fixture; an existing root is replaced only when it has the marker):
    home/.gitconfig       the fixture's global Git configuration (run the app with HOME pointing here)
    super                 the superproject: src/m00..m99/d0..d9 (17,000 files), an ignored bin/ tree, three modified
                          files and one untracked file
      libs/big-a          6,000 tracked files, two modified, an ignored node_modules tree of 12,000 files
      libs/big-b          5,000 tracked files, an untracked dist/ tree of 800 files
      libs/small-c        300 tracked files, clean
      libs/small-d        150 tracked files, one untracked file
    super-wt              a linked worktree of super on branch feature/wt (submodules not initialized there)
  The submodules' Git directories are absorbed into super/.git/modules, as `git submodule update --init` leaves them.
  Nothing here uses the network. Prints the superproject path.
#>
param([string] $Root = (Join-Path ([IO.Path]::GetTempPath()) 'simplegit-refresh-fixture'), [int] $Files = 17000)

$ErrorActionPreference = 'Stop'
if (Test-Path $Root) {
    if (-not (Test-Path (Join-Path $Root '.simplegit-refresh-fixture'))) { throw "$Root exists and is not a refresh fixture." }
    Remove-Item -Recurse -Force $Root
}
New-Item -ItemType Directory -Force $Root, (Join-Path $Root 'home') | Out-Null
New-Item -ItemType File (Join-Path $Root '.simplegit-refresh-fixture') | Out-Null
$utf8 = [Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText((Join-Path $Root 'home/.gitconfig'),
    "[user]`n`tname = Bench Author`n`temail = bench@example.invalid`n[core]`n`tautocrlf = false`n[init]`n`tdefaultBranch = main`n" +
    "[gc]`n`tauto = 0`n[maintenance]`n`tauto = false`n", $utf8)
$env:HOME = Join-Path $Root 'home'
$env:GIT_CONFIG_NOSYSTEM = '1'
Remove-Item Env:GIT_CONFIG_GLOBAL -ErrorAction SilentlyContinue

function Invoke-Git {
    & git @args
    if ($LASTEXITCODE -ne 0) { throw "git $args failed ($LASTEXITCODE)" }
}

function Write-Tree([string] $base, [string] $prefix, [int] $count, [int] $perDirectory, [string] $extension) {
    for ($i = 0; $i -lt $count; $i++) {
        $directory = Join-Path $base ('{0}{1:d3}' -f $prefix, [int][math]::Floor($i / $perDirectory))
        if ($i % $perDirectory -eq 0) { [void][IO.Directory]::CreateDirectory($directory) }
        [IO.File]::WriteAllText((Join-Path $directory ("f{0:d5}.{1}" -f $i, $extension)),
            "// generated file $i`nnamespace Fixture.N$($i % 97);`npublic static class C$i { public const int Value = $i; }`n", $utf8)
    }
}

function New-Submodule([string] $super, [string] $name, [int] $count) {
    $path = Join-Path $super "libs/$name"
    [void][IO.Directory]::CreateDirectory($path)
    Invoke-Git init -q $path
    Write-Tree (Join-Path $path 'src') 'p' $count 20 'ts'
    [IO.File]::WriteAllText((Join-Path $path '.gitignore'), "node_modules/`n", $utf8)
    Invoke-Git -C $path add -A
    Invoke-Git -C $path commit -q -m "Import $name"
    # An existing repository at the path is recorded as is (no clone); the URL is never contacted.
    Invoke-Git -C $super submodule add -q "../$name.git" "libs/$name"
}

$super = Join-Path $Root 'super'
[void][IO.Directory]::CreateDirectory($super)
Invoke-Git init -q $super
$perModule = [int][math]::Ceiling($Files / 100)
for ($m = 0; $m -lt 100; $m++) {
    $count = [math]::Min($perModule, $Files - $m * $perModule)
    if ($count -gt 0) { Write-Tree (Join-Path $super ('src/m{0:d2}' -f $m)) 'd' $count 17 'cs' }
}
[IO.File]::WriteAllText((Join-Path $super '.gitignore'), "bin/`nobj/`n*.log`n", $utf8)
[IO.File]::WriteAllText((Join-Path $super 'README.md'), "# Refresh fixture`n", $utf8)
Invoke-Git -C $super add -A
Invoke-Git -C $super commit -q -m 'Import the superproject'

New-Submodule $super 'big-a' 6000
New-Submodule $super 'big-b' 5000
New-Submodule $super 'small-c' 300
New-Submodule $super 'small-d' 150
Invoke-Git -C $super commit -q -m 'Add the libraries'
Invoke-Git -C $super submodule absorbgitdirs
Invoke-Git -C $super submodule init

# Dirt inside the submodules: ignored and untracked trees, modified files.
Write-Tree (Join-Path $super 'libs/big-a/node_modules') 'pkg' 12000 30 'js'
Add-Content -Path (Join-Path $super 'libs/big-a/src/p000/f00000.ts') -Value '// edited'
Add-Content -Path (Join-Path $super 'libs/big-a/src/p001/f00020.ts') -Value '// edited'
Write-Tree (Join-Path $super 'libs/big-b/dist') 'out' 800 40 'js'
[IO.File]::WriteAllText((Join-Path $super 'libs/small-d/notes.txt'), "untracked`n", $utf8)

# The superproject's own changes and an ignored build tree.
Write-Tree (Join-Path $super 'src/m00/bin') 'b' 2000 50 'dll'
Add-Content -Path (Join-Path $super 'src/m01/d000/f00000.cs') -Value '// edited'
Add-Content -Path (Join-Path $super 'src/m02/d000/f00000.cs') -Value '// edited'
Add-Content -Path (Join-Path $super 'README.md') -Value 'Edited.'
[IO.File]::WriteAllText((Join-Path $super 'TODO.txt'), "untracked`n", $utf8)

Invoke-Git -C $super worktree add -q -b feature/wt (Join-Path $Root 'super-wt')
$super
