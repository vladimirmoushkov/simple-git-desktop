# Helper of run-perf-checkpoint.ps1 (the "refresh after one edit" series). Runs as its own hidden process, started and
# stopped by that script.
#
# It watches the trace files the bench runner writes under -Root. When a run's trace shows "usable" (the checkout is open and
# its first status applied) it appends one line to -File; when that run's trace shows "end" (or another run starts, or
# -MaxEditedSeconds pass) it puts the file back, byte for byte and with its old modification time. The app's own F5 refreshes
# then find exactly one edited file in the first refresh of each run (the bench scenario `refresh` presses F5 at least
# 400 ms after "usable"). It writes one line per edit to -Log. Creating the file named by -StopFile stops it; it always
# restores the file before it exits.
#
# It touches nothing but -File, which must be a file of a generated fixture.
param(
    [Parameter(Mandatory)] [string] $Root,
    [Parameter(Mandatory)] [string] $File,
    [Parameter(Mandatory)] [string] $StopFile,
    [Parameter(Mandatory)] [string] $Log,
    [int] $PollMilliseconds = 8,
    [int] $MaxEditedSeconds = 120
)
$ErrorActionPreference = 'Stop'
$File = [IO.Path]::GetFullPath($File)
$original = [IO.File]::ReadAllBytes($File)
$stamp = [IO.File]::GetLastWriteTimeUtc($File)
$line = [Text.Encoding]::UTF8.GetBytes("// perf-checkpoint edit`n")
$state = @{}       # trace path -> 'edited' | 'restored'
$editedAt = $null
$editedTrace = $null

function Write-Log([string] $Text) { Add-Content -LiteralPath $Log -Value ("{0:o} {1}" -f [DateTime]::UtcNow, $Text) }
function Restore-File {
    [IO.File]::WriteAllBytes($File, $original)
    [IO.File]::SetLastWriteTimeUtc($File, $stamp)
}
function Read-Shared([string] $Path) {
    try {
        $stream = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite, Delete')
        try { $reader = [IO.StreamReader]::new($stream); $reader.ReadToEnd() } finally { $stream.Dispose() }
    } catch { '' }
}

Write-Log "start file=$File bytes=$($original.Length)"
try {
    while (-not (Test-Path -LiteralPath $StopFile)) {
        foreach ($trace in [IO.Directory]::EnumerateFiles($Root, 'trace.jsonl', 'AllDirectories')) {
            if ($state[$trace] -eq 'restored') { continue }
            $text = Read-Shared $trace
            if (-not $state.ContainsKey($trace)) {
                # a run that has just started while an earlier one is still edited: that one is over
                if ($editedTrace -and $text -notmatch '"ev":"usable"') {
                    Restore-File; $state[$editedTrace] = 'restored'; $editedTrace = $null; Write-Log 'restored (next run started)'
                }
                if ($text -match '"ev":"usable"' -and $text -notmatch '"ev":"end"' -and -not $editedTrace) {
                    $stream = [IO.File]::Open($File, 'Append', 'Write', 'Read')
                    try { $stream.Write($line, 0, $line.Length) } finally { $stream.Dispose() }
                    $state[$trace] = 'edited'; $editedTrace = $trace; $editedAt = [DateTime]::UtcNow
                    Write-Log "edited after usable in $trace"
                } elseif ($text -match '"ev":"end"') {
                    $state[$trace] = 'restored'   # over before it was seen: never edited
                }
            } elseif ($state[$trace] -eq 'edited') {
                if ($text -match '"ev":"end"' -or ([DateTime]::UtcNow - $editedAt).TotalSeconds -gt $MaxEditedSeconds) {
                    Restore-File; $state[$trace] = 'restored'; $editedTrace = $null; Write-Log "restored after $trace"
                }
            }
        }
        Start-Sleep -Milliseconds $PollMilliseconds
    }
} finally {
    Restore-File
    Write-Log 'stopped, file restored'
}
