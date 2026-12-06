<#
.SYNOPSIS
  Re-check helper for D1: with a slow write running in the current session, asks the window to close by -How
  (caption: the title-bar Close button; altf4: Alt+F4 sent to the window; wmclose: WM_CLOSE) and records, once per
  second, whether the app is alive, its status text, the number of Git processes for the repository and the probe value
  (a ref or HEAD subject) until the app has exited and no Git process is left.
#>
param(
    [Parameter(Mandatory)] [ValidateSet('caption', 'altf4', 'wmclose')] [string] $How,
    [Parameter(Mandatory)] [string] $Repo,
    [Parameter(Mandatory)] [scriptblock] $Probe,
    [int] $Seconds = 30
)
$appPid = (Get-Content (Join-Path $global:QaS 'host.json') | ConvertFrom-Json).appPid
$leaf = Split-Path -Leaf (Split-Path $Repo)
"before close: status=$((Status).busy) probe=$(& $Probe)"
$t0 = Get-Date
switch ($How) {
    'caption' { [void](Q @{ op = 'click'; id = 'CloseButton' }) }
    'altf4'   { [void](Q @{ op = 'key'; key = 'F4'; alt = $true }) }
    'wmclose' { [void](Q @{ op = 'state'; value = 'close' }) }
}
for ($i = 0; $i -lt $Seconds; $i++) {
    Start-Sleep 1
    $alive = [bool](Get-Process -Id $appPid -ErrorAction SilentlyContinue)
    $gits = @(Get-CimInstance Win32_Process -Filter "Name='git.exe'" | Where-Object { $_.CommandLine -match '(push|commit|receive-pack)' -and $_.ParentProcessId -ne $PID }).Count
    $st = if ($alive) { try { $s = Status; "$($s.busy)$($s.idle)$($s.error)" } catch { 'n/a' } } else { '' }
    "{0,2}s app={1} git={2} probe={3} status={4}" -f [int]((Get-Date) - $t0).TotalSeconds, $alive, $gits, (& $Probe), $st
    if (-not $alive -and $gits -eq 0 -and $i -ge 2) { break }
}
