# Helpers for scripted QA steps on top of QaClient.psm1. Set $global:QaS (session folder), $global:QaE (evidence folder)
# and $global:QaW (work folder) first.
Import-Module (Join-Path $PSScriptRoot 'QaClient.psm1') -Force -Global

function Q([hashtable] $c, [int] $t = 120) { Send-Qa $global:QaS $c -TimeoutSeconds $t }
function F([hashtable] $q) { @(Find-Qa $global:QaS $q) }
function Sel { ((F @{ type = 'ListItem' }) | Where-Object selected | ForEach-Object name) -join ' | ' }
function ClickName([string] $name, [hashtable] $extra = @{}) { $r = Q (@{ op = 'click'; name = $name } + $extra); if (-not $r.ok) { throw $r.error }; $r }
function ClickId([string] $id, [hashtable] $extra = @{}) { $r = Q (@{ op = 'click'; id = $id } + $extra); if (-not $r.ok) { throw $r.error }; $r }
function Key([string] $key, [switch] $Ctrl, [switch] $Shift, [switch] $Alt) { $r = Q @{ op = 'key'; key = $key; ctrl = [bool]$Ctrl; shift = [bool]$Shift; alt = [bool]$Alt }; if (-not $r.ok) { throw $r.error } }
function Typ([string] $text) { [void](Q @{ op = 'text'; text = $text }) }
function Shot([string] $name) { $file = Join-Path $global:QaE "$name.png"; [void](Q @{ op = 'shot'; file = $file }); $file }
function ShotAll([string] $name) { (Q @{ op = 'shotall'; file = (Join-Path $global:QaE "$name.png") }).files }
function Tree([string] $name) { $file = Join-Path $global:QaE "$name.jsonl"; [void](Q @{ op = 'tree'; file = $file }); $file }
function Val([string] $id) { (F @{ id = $id }).value }

<# Status bar state: idle text, busy text or error text. #>
function Status {
    $idle = F @{ id = 'IdleText' } | Where-Object { -not $_.offscreen -and $_.rect }
    $busy = F @{ id = 'BusyText' } | Where-Object { -not $_.offscreen -and $_.rect }
    $err = F @{ id = 'ErrorText' } | Where-Object { -not $_.offscreen -and $_.rect }
    [pscustomobject]@{ idle = $idle.name; busy = $busy.name; error = $err.name }
}

<# Waits until no busy text is shown for 3 consecutive polls. #>
function WaitIdle([int] $TimeoutSeconds = 120) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds); $quiet = 0
    while ((Get-Date) -lt $deadline) {
        $s = Status
        if (-not $s.busy) { $quiet++ } else { $quiet = 0 }
        if ($quiet -ge 3) { return $s }
        Start-Sleep -Milliseconds 300
    }
    throw "still busy after $TimeoutSeconds s: $((Status).busy)"
}

<# Git with the private configuration of the QA work folder. #>
function G {
    $env:GIT_CONFIG_GLOBAL = Join-Path $global:QaW 'gitconfig'; $env:GIT_CONFIG_NOSYSTEM = '1'; $env:GIT_TERMINAL_PROMPT = '0'
    & git @args
}

Export-ModuleMember -Function Q, F, Sel, ClickName, ClickId, Key, Typ, Shot, ShotAll, Tree, Val, Status, WaitIdle, G
