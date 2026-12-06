# Client side of the QA session protocol (see QaDriver.ps1). Import, then: qa $session @{ op = 'tree'; file = '...' }
$script:nextId = [int](Get-Date -UFormat %s) * 10

function Send-Qa {
    param([Parameter(Mandatory)] [string] $Session, [Parameter(Mandatory)] [hashtable] $Command, [int] $TimeoutSeconds = 120)
    $script:nextId++
    $Command.qid = $script:nextId
    $cmdFile = Join-Path $Session 'cmd.json'; $resFile = Join-Path $Session 'res.json'
    Remove-Item -LiteralPath $resFile -ErrorAction SilentlyContinue
    $tmp = "$cmdFile.tmp"
    $Command | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $tmp -Encoding utf8
    Move-Item -LiteralPath $tmp $cmdFile -Force
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        if (Test-Path -LiteralPath $resFile) {
            try { $res = Get-Content -LiteralPath $resFile -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop } catch { Start-Sleep -Milliseconds 30; continue }
            if ($res.qid -eq $Command.qid) { return $res }
        }
        if (Test-Path (Join-Path $Session 'closed.txt')) { throw "session closed" }
        Start-Sleep -Milliseconds 30
    }
    throw "no answer to $($Command.op) within $TimeoutSeconds s"
}
Set-Alias qa Send-Qa

<# Waits until the driver is ready and the app has a visible main window. #>
function Wait-QaReady {
    param([Parameter(Mandatory)] [string] $Session, [int] $TimeoutSeconds = 120)
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline -and -not (Test-Path (Join-Path $Session 'driver-ready.txt'))) { Start-Sleep -Milliseconds 200 }
    while ((Get-Date) -lt $deadline) {
        $w = Send-Qa $Session @{ op = 'windows' }
        if ($w.windows | Where-Object { ($_.rect[2] - $_.rect[0]) -gt 500 }) { return $w.windows }
        Start-Sleep -Milliseconds 500
    }
    throw 'app window did not appear'
}

<# Finds elements and returns them (name, id, type, rect, enabled ...). #>
function Find-Qa { param([string] $Session, [hashtable] $Query) (Send-Qa $Session ($Query + @{ op = 'find' })).elements }

<# Polls until a query matches (or the timeout); returns the elements. #>
function Wait-QaElement {
    param([string] $Session, [hashtable] $Query, [int] $TimeoutSeconds = 60)
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    do {
        $found = @(Find-Qa $Session $Query)
        if ($found.Count) { return $found }
        Start-Sleep -Milliseconds 300
    } while ((Get-Date) -lt $deadline)
    throw "timeout waiting for $($Query | ConvertTo-Json -Compress)"
}

function Stop-QaSession { param([string] $Session) try { Send-Qa $Session @{ op = 'quit' } -TimeoutSeconds 10 | Out-Null } catch {}; Set-Content (Join-Path $Session 'stop') '1' }

Export-ModuleMember -Function Send-Qa, Wait-QaReady, Find-Qa, Wait-QaElement, Stop-QaSession -Alias qa
