<#
.SYNOPSIS
  Release check of worktree removal (real input, QaSteps session): optionally opens worktree -Name first, reads in
  History and Changes, deletes it from the worktree flyout and records the status row, the open checkout,
  `git worktree list --porcelain`, the admin folder, the folder and `git worktree prune --dry-run`.
  -HoldSeconds > 0 opens .git\worktrees\<name>\HEAD for reading without delete sharing just before the confirmation
  and closes it that many seconds later, so Git's own removal of the entry fails.
#>
param(
    [Parameter(Mandatory)] [string] $Name,
    [Parameter(Mandatory)] [string] $Root,
    [switch] $Open,
    [double] $HoldSeconds = 0
)
$main = Join-Path $Root 'main'
if ($Open -and (Status).idle -notlike "*\$Name") {
    Key T -Ctrl -Shift; Start-Sleep 1
    [void](Q @{ op = 'text'; text = $Name; popup = $true }); Start-Sleep 0.6
    $row = F @{ type = 'ListItem' } | Where-Object { $_.name -like "$Name,*" } | Select-Object -First 1
    [void](Q @{ op = 'select'; name = $row.name }); Start-Sleep 0.3; Key Enter; Start-Sleep 2; [void](WaitIdle 60)
}
$opened = (Status).idle -replace '.*\\', ''
Key 2 -Ctrl; Start-Sleep 1.5; Key 1 -Ctrl; Start-Sleep 0.5
Key T -Ctrl -Shift; Start-Sleep 1
[void](Q @{ op = 'text'; text = $Name; popup = $true }); Start-Sleep 0.6
$row = F @{ type = 'ListItem' } | Where-Object { $_.name -like "$Name,*" } | Select-Object -First 1
[void](Q @{ op = 'select'; name = $row.name }); Start-Sleep 0.5
$button = F @{ type = 'Button' } | Where-Object { $_.name -eq "Delete $Name" } | Select-Object -First 1
$actions = (F @{ type = 'Button' } | Where-Object { $_.name -like "* $Name" } | Select-Object -Unique name).name -join ', '
if (-not $button) {
    Key Escape
    return [pscustomobject]@{ name = $Name; opened = $opened; result = "no Delete action (row actions: $actions)"; error = ''; listed = $true; adminDir = (Test-Path "$main\.git\worktrees\$Name"); folder = (Test-Path "$Root\$Name"); nowOpen = $opened; pruneDryRun = '' }
}
ClickName $button.name | Out-Null
$confirm = $null; $t0 = Get-Date
while (-not $confirm -and ((Get-Date) - $t0).TotalSeconds -lt 15) { Start-Sleep 0.4; $confirm = F @{ id = 'PrimaryButton' } | Where-Object { $_.name -like 'Delete*' } }
$dialogText = (F @{ type = 'Text' } | Where-Object { $_.rect -and $_.rect[0] -gt 600 -and $_.rect[1] -gt 400 -and $_.rect[1] -lt 1100 -and $_.name -match 'Delete|Git|clean|lock' } | Select-Object -First 3).name -join ' | '
$handle = $null
if ($HoldSeconds -gt 0) { $handle = [System.IO.File]::Open("$main\.git\worktrees\$Name\HEAD", 'Open', 'Read', 'Read') }
$clicked = Get-Date
[void](Q @{ op = 'click'; id = 'PrimaryButton' })
$samples = @()
if ($handle -and $HoldSeconds -le 2) {
    # Short holds: exact timing, no polling in between.
    Start-Sleep -Milliseconds ([int]($HoldSeconds * 1000) - [int]((Get-Date) - $clicked).TotalMilliseconds)
    $handle.Dispose(); $samples += ('closed after {0:0.00} s' -f ((Get-Date) - $clicked).TotalSeconds)
}
elseif ($handle) {
    while (((Get-Date) - $clicked).TotalSeconds -lt $HoldSeconds) { Start-Sleep 0.5; $s = Status; $samples += ('{0:0.0}s {1}{2}{3}' -f ((Get-Date) - $clicked).TotalSeconds, $s.busy, $s.idle, $(if ($s.error) { 'ERROR ' + $s.error })) }
    $handle.Dispose()
}
Start-Sleep 2; [void](WaitIdle 60); Start-Sleep 1
$s = Status
$listed = [bool]((G -C $main worktree list --porcelain) | Where-Object { $_ -like "worktree */$Name" })
[pscustomobject]@{
    name = $Name; opened = $opened; dialog = $dialogText; result = $s.idle; error = $s.error; listed = $listed
    adminDir = (Test-Path "$main\.git\worktrees\$Name"); folder = (Test-Path "$Root\$Name"); nowOpen = ($s.idle -replace '.*\\', '')
    pruneDryRun = ((G -C $main worktree prune --dry-run --verbose 2>&1) -join ' ; '); whileHeld = ($samples -join ' || ')
}
