<#
.SYNOPSIS
  Creates a temporary Git checkout for the large-diff-scroll scenario.

.DESCRIPTION
  Uncommitted changes in the checkout:
    a-small.txt        - small edit; sorts first, so it is auto-selected at launch
    big/Large.cs       - 40,000-line C#-like file, every third line edited and 5,000 lines appended
                         (a single patch of about 58,000 lines)
    long/minified.js   - 40 lines of 12,000+ characters with edits inside each line, plus one
                         10,000-character line of CJK text (exercises the shaped fallback path)
  Prints the paths for SIMPLE_GIT_DESKTOP_BENCH_FILE and SIMPLE_GIT_DESKTOP_BENCH_LONG_FILE.
#>
param([Parameter(Mandatory)] [string] $Path, [string] $Git = 'git')

$ErrorActionPreference = 'Stop'
if (Test-Path $Path) { Remove-Item -Recurse -Force $Path }
New-Item -ItemType Directory -Force $Path, "$Path/big", "$Path/long" | Out-Null
$utf8 = [System.Text.UTF8Encoding]::new($false)

function Write-Lines([string] $file, [string[]] $lines) {
    [System.IO.File]::WriteAllText($file, ([string]::Join("`n", $lines) + "`n"), $utf8)
}

function Large([bool] $edited) {
    $lines = [System.Collections.Generic.List[string]]::new(45000)
    for ($i = 0; $i -lt 40000; $i++) {
        $n = $i % 7
        $text = switch ($n) {
            0 { "    public static int Compute$i(int value) => value * $i + 17; // helper $i" }
            1 { "    // Keeps the running total for block $i within the configured limit." }
            2 { "    private readonly string _name$i = `"segment-$i`";" }
            3 { "    if (total > Limit$($i % 13)) { return Clamp(total, $i); }" }
            4 { "    var items$i = new List<string> { `"alpha`", `"beta`", `"gamma-$i`" };" }
            5 { "    await Task.Delay($($i % 100)).ConfigureAwait(false);" }
            default { "    Console.WriteLine(`$`"row {index}: {value:N0}`"); // $i" }
        }
        if ($edited -and $i % 3 -eq 0) { $text = $text.Replace("$i", "$($i + 1)") + " /* edited */" }
        $lines.Add($text)
    }
    if ($edited) { for ($i = 0; $i -lt 5000; $i++) { $lines.Add("    // Appended line $i with a fixed note about the generated fixture.") } }
    return $lines
}

function Long([bool] $edited) {
    $lines = [System.Collections.Generic.List[string]]::new(42)
    for ($i = 0; $i -lt 40; $i++) {
        $builder = [System.Text.StringBuilder]::new()
        for ($j = 0; $j -lt 600; $j++) {
            $value = if ($edited -and $j % 97 -eq $i % 97) { "changed$j" } else { "v$j" }
            [void]$builder.Append("var a${j}=f(`"$value`",$j);")
        }
        $lines.Add($builder.ToString())
    }
    $cjk = [string]::new([char]0x6F22, 10000)
    $lines.Add($(if ($edited) { $cjk + "x" } else { $cjk }))
    return $lines
}

Push-Location $Path
try {
    & $Git init --quiet --initial-branch=main
    & $Git config user.name 'Fixture'
    & $Git config user.email 'fixture@example.invalid'
    & $Git config core.autocrlf false
    Write-Lines "$Path/a-small.txt" @('one', 'two', 'three')
    Write-Lines "$Path/big/Large.cs" (Large $false)
    Write-Lines "$Path/long/minified.js" (Long $false)
    & $Git add -A
    & $Git commit --quiet -m 'Base'
    Write-Lines "$Path/a-small.txt" @('one', 'two (edited)', 'three')
    Write-Lines "$Path/big/Large.cs" (Large $true)
    Write-Lines "$Path/long/minified.js" (Long $true)
    $patch = (& $Git diff --no-color -- big/Large.cs | Measure-Object -Line).Lines
    Write-Host "big/Large.cs patch lines: $patch"
}
finally { Pop-Location }
Write-Host 'SIMPLE_GIT_DESKTOP_BENCH_FILE=big/Large.cs'
Write-Host 'SIMPLE_GIT_DESKTOP_BENCH_LONG_FILE=long/minified.js'
