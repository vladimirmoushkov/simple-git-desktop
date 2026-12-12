<#
.SYNOPSIS
  Waits until the machine has room for another Rust build, so parallel agents do not run it out of memory.

.DESCRIPTION
  Run it before every cargo build, test or clippy:  pwsh -NoProfile -File tools/gpui/wait-memory.ps1
  It returns at once when at least -MinFreeGB of physical memory and -MinCommitGB of commit charge (what Windows runs
  out of first: memory plus page file) are free, and otherwise checks every 20 s for up to -MaxWaitMinutes.
  Exit code 0: go ahead. Exit code 1: still not enough after the wait; do not start the build, report it.
  A short random delay first keeps agents that wake together from starting their builds in the same second.
#>
param(
    [double]$MinFreeGB = 16,
    [double]$MinCommitGB = 24,
    [int]$MaxWaitMinutes = 45
)

Start-Sleep -Milliseconds (Get-Random -Minimum 0 -Maximum 5000)
$deadline = (Get-Date).AddMinutes($MaxWaitMinutes)
while ($true) {
    $os = Get-CimInstance Win32_OperatingSystem
    $free = $os.FreePhysicalMemory / 1MB
    $commit = $os.FreeVirtualMemory / 1MB
    if ($free -ge $MinFreeGB -and $commit -ge $MinCommitGB) {
        '{0:N1} GB free, {1:N1} GB commit free: go' -f $free, $commit
        exit 0
    }
    if ((Get-Date) -gt $deadline) {
        '{0:N1} GB free, {1:N1} GB commit free after {2} min: not enough memory for a build' -f $free, $commit, $MaxWaitMinutes
        exit 1
    }
    Start-Sleep -Seconds 20
}
