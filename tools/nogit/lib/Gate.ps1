# Shared functions of the no-Git process gate (dot-source this file). Windows only; see tools/nogit/README.md.
# PowerShell 7. Nothing here touches the owner's Git, PATH, registry or settings: every change applies to the
# environment block of the program the gate launches, and nothing else.

Set-StrictMode -Version 3.0

function Initialize-JobGate {
    if (-not $IsWindows) { throw 'The job-object gate runs on Windows only. Use tools/nogit/linux/gate-linux.sh on Linux.' }
    if (-not ('SgdNoGit.JobGate' -as [type])) {
        Add-Type -Path (Join-Path $PSScriptRoot 'JobGate.cs') -ErrorAction Stop
    }
}

# --- Environment -------------------------------------------------------------------------------------------------

function Get-PathFoldersWithGit {
    <# The folders of PATH that hold git.exe, git.cmd or git.bat. #>
    $found = foreach ($folder in ($env:PATH -split ';')) {
        $trimmed = $folder.Trim().Trim('"')
        if (-not $trimmed) { continue }
        foreach ($name in 'git.exe', 'git.cmd', 'git.bat') {
            if (Test-Path -LiteralPath (Join-Path $trimmed $name) -PathType Leaf -ErrorAction SilentlyContinue) { $trimmed; break }
        }
    }
    @($found)
}

function Get-PathWithoutGit {
    <# PATH without any folder that holds git.exe, git.cmd or git.bat. Returns the new PATH and what was removed. #>
    $removed = [System.Collections.Generic.List[string]]::new()
    $kept = foreach ($folder in ($env:PATH -split ';')) {
        $trimmed = $folder.Trim().Trim('"')
        if (-not $trimmed) { continue }
        $hasGit = $false
        foreach ($name in 'git.exe', 'git.cmd', 'git.bat') {
            if (Test-Path -LiteralPath (Join-Path $trimmed $name) -PathType Leaf -ErrorAction SilentlyContinue) { $hasGit = $true; break }
        }
        if ($hasGit) { $removed.Add($trimmed) } else { $folder }
    }
    [pscustomobject]@{ Path = ($kept -join ';'); Removed = @($removed) }
}

function Get-GitHidingOverrides {
    <#
      The baseline's own search (Git::find) also looks at %ProgramFiles%\Git\cmd, %ProgramFiles(x86)%\Git\cmd,
      %LOCALAPPDATA%\Programs\Git\cmd and %USERPROFILE%\scoop\apps\git\current\cmd. For a "Git absent" launch the
      variables whose location holds a Git are pointed at an empty folder, in the launched process's environment only.
    #>
    param([Parameter(Mandatory)] [string] $EmptyFolder)
    New-Item -ItemType Directory -Force $EmptyFolder | Out-Null
    $overrides = [ordered]@{}
    $probes = @(
        @{ Variable = 'ProgramFiles';       Relative = 'Git\cmd\git.exe' },
        @{ Variable = 'ProgramW6432';       Relative = 'Git\cmd\git.exe' },
        @{ Variable = 'ProgramFiles(x86)';  Relative = 'Git\cmd\git.exe' },
        @{ Variable = 'LOCALAPPDATA';       Relative = 'Programs\Git\cmd\git.exe' },
        @{ Variable = 'USERPROFILE';        Relative = 'scoop\apps\git\current\cmd\git.exe' }
    )
    foreach ($probe in $probes) {
        $value = [Environment]::GetEnvironmentVariable($probe.Variable)
        if ($value -and (Test-Path -LiteralPath (Join-Path $value $probe.Relative) -PathType Leaf)) {
            $overrides[$probe.Variable] = $EmptyFolder
        }
    }
    $overrides
}

function Get-GitForWindowsRegistry {
    <# What libgit2's Windows probe reads (sysdir.c, find_sysdir_in_registry), read-only. #>
    $result = [System.Collections.Generic.List[object]]::new()
    $keys = @(
        'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Git_is1',
        'HKCU:\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Git_is1',
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Git_is1',
        'HKLM:\SOFTWARE\Wow6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Git_is1'
    )
    foreach ($key in $keys) {
        $location = $null
        try { $location = (Get-ItemProperty -LiteralPath $key -Name InstallLocation -ErrorAction Stop).InstallLocation } catch { }
        $result.Add([pscustomobject]@{ Key = $key; InstallLocation = $location })
    }
    @($result)
}

function New-GateEnvironment {
    <#
      The complete environment of the launched program: the current one, minus Git-related variables, plus isolation
      (settings, global Git configuration, HOME) and the trace. GIT_CONFIG_NOSYSTEM stays unset on purpose: the system
      scope is exactly what the marker check looks at (the fake system config is private and never written).
    #>
    param(
        [Parameter(Mandatory)] [string] $RunDir,
        [Parameter(Mandatory)] [string] $Path,
        [hashtable] $Overrides = @{},
        [string] $TracePath,
        [string] $Scenario = 'cold-launch',
        [string] $TripwireLog,
        # {"repeat":"30"}-style scenario options (SIMPLE_GIT_DESKTOP_BENCH_OPTIONS; values are strings)
        [hashtable] $TraceOptions = @{},
        # The "seeded" lane: the tripwire is also reachable through a saved GitPath in the private settings.json, through
        # SIMPLE_GIT_DESKTOP_GIT, and through a git-locations-v1.json beside the settings (see New-LocationsCache).
        [string] $GitPath,
        [string] $LocationsCache,
        # A second launch of the same run (the reopen of the idle scenario): the home, settings and caches the first
        # launch left are kept, nothing is seeded again.
        [switch] $KeepState
    )
    $home_ = Join-Path $RunDir 'home'
    $globalConfig = Join-Path $RunDir 'gitconfig-global'
    $settings = Join-Path $RunDir 'settings.json'
    if (-not $KeepState) {
        New-Item -ItemType Directory -Force $home_ | Out-Null
        '' | Set-Content -LiteralPath $globalConfig -Encoding ascii
        Copy-Item -LiteralPath $globalConfig -Destination (Join-Path $home_ '.gitconfig') -Force
        $document = [ordered]@{ CheckForUpdates = $false }
        if ($GitPath) { $document['GitPath'] = $GitPath }
        ($document | ConvertTo-Json -Compress) | Set-Content -LiteralPath $settings -Encoding ascii -NoNewline
        if ($LocationsCache) { Set-Content -LiteralPath (Join-Path $RunDir 'git-locations-v1.json') -Value $LocationsCache -Encoding ascii -NoNewline }
    }

    $environment = [System.Collections.Generic.Dictionary[string, string]]::new([System.StringComparer]::OrdinalIgnoreCase)
    foreach ($entry in [Environment]::GetEnvironmentVariables().GetEnumerator()) {
        $environment[[string]$entry.Key] = [string]$entry.Value
    }
    foreach ($name in @($environment.Keys)) {
        if ($name -match '^(GIT_|GCM_|SIMPLE_GIT_DESKTOP_|SGD_)') { [void]$environment.Remove($name) }
    }
    $environment['PATH'] = $Path
    $environment['HOME'] = $home_
    $environment['GIT_CONFIG_GLOBAL'] = $globalConfig
    $environment['GIT_TERMINAL_PROMPT'] = '0'
    $environment['SIMPLE_GIT_DESKTOP_SETTINGS_PATH'] = $settings
    if ($TracePath) {
        $environment['SIMPLE_GIT_DESKTOP_BENCH_TRACE'] = $TracePath
        $environment['SIMPLE_GIT_DESKTOP_BENCH_SCENARIO'] = $Scenario
    }
    if ($TraceOptions.Count -gt 0) {
        $environment['SIMPLE_GIT_DESKTOP_BENCH_OPTIONS'] = ($TraceOptions | ConvertTo-Json -Compress)
    }
    if ($GitPath) { $environment['SIMPLE_GIT_DESKTOP_GIT'] = $GitPath }
    if ($TripwireLog) { $environment['SGD_TRIPWIRE_LOG'] = $TripwireLog }
    foreach ($key in $Overrides.Keys) { $environment[$key] = [string]$Overrides[$key] }
    $environment
}

# --- Tripwire ----------------------------------------------------------------------------------------------------

function New-TripwireLayout {
    <#
      Builds, under -Root, a fake Git for Windows: cmd\git.exe, cmd\git.cmd and mingw64\bin\git.exe are the tripwire, and
      etc\gitconfig holds a marker plus core.excludesFile (hides the marker fixture's untracked file). Prepend .CmdFolder to the PATH of the launched program only.
      libgit2's Windows probe finds git.exe on PATH, trims "\cmd" and then reads <root>\etc\gitconfig (sysdir.c).
    #>
    param([Parameter(Mandatory)] [string] $Root, [Parameter(Mandatory)] [string] $ProbeTools, [Parameter(Mandatory)] [string] $Log)
    $tripwire = Join-Path $ProbeTools 'git.exe'
    if (-not (Test-Path $tripwire)) { throw "The tripwire is missing: $tripwire. Run tools/nogit/build-probe-tools.ps1." }
    $fake = Join-Path $Root 'fakegit'
    foreach ($folder in 'cmd', 'mingw64\bin', 'etc') { New-Item -ItemType Directory -Force (Join-Path $fake $folder) | Out-Null }
    Copy-Item $tripwire (Join-Path $fake 'cmd\git.exe') -Force
    Copy-Item $tripwire (Join-Path $fake 'mingw64\bin\git.exe') -Force
    "@`"%~dp0git.exe`" %*`r`n" | Set-Content -LiteralPath (Join-Path $fake 'cmd\git.cmd') -Encoding ascii -NoNewline
    # The marker: the system configuration names an excludes file that hides sgd-marker.tmp (the marker fixture's only
    # change). A candidate that applies this system configuration reports the checkout clean.
    $ignoreFile = Join-Path $fake 'etc\sgd-marker-ignore'
    "sgd-marker.tmp`n" | Set-Content -LiteralPath $ignoreFile -Encoding ascii -NoNewline
    $forward = $ignoreFile -replace '\\', '/'
    "[core]`n`texcludesFile = $forward`n[sgdgate]`n`tmarker = fake-system-config-was-read`n" |
        Set-Content -LiteralPath (Join-Path $fake 'etc\gitconfig') -Encoding ascii -NoNewline
    # %ProgramData%\Git\config is the legitimate Windows system scope: a correct candidate reads and applies it (contract
    # section 4). The seeded lane therefore points ProgramData at a HARMLESS file (no excludesFile, no marker): the lane
    # proves the override is honoured without failing a candidate that does the right thing. The marker stays only where a
    # correct candidate must never read: the PATH git's etc\gitconfig, a saved GitPath, git-locations-v1.json,
    # SIMPLE_GIT_DESKTOP_GIT.
    $programData = Join-Path $Root 'programdata'
    New-Item -ItemType Directory -Force (Join-Path $programData 'Git') | Out-Null
    "[sgdgate]`n`tprogramdata = harmless`n" |
        Set-Content -LiteralPath (Join-Path $programData 'Git\config') -Encoding ascii -NoNewline
    if (Test-Path $Log) { Remove-Item $Log -Force }
    [pscustomobject]@{
        Root = $fake; CmdFolder = (Join-Path $fake 'cmd'); SystemConfig = (Join-Path $fake 'etc\gitconfig'); Log = $Log
        GitExe = (Join-Path $fake 'cmd\git.exe'); ProgramData = $programData
    }
}

function New-LocationsCache {
    <#
      The content of a git-locations-v1.json (crates/sgd_core/src/locations.rs): one entry, keyed like the app keys it
      (executable path, its size, its write time in 100 ns ticks since 1970, HOME, XDG_CONFIG_HOME, PREFIX), whose value
      is the `git var -l` text naming the fake system configuration (the marker). An entry the app does not match is
      ignored; one it matches makes it read the fake files.
    #>
    param([Parameter(Mandatory)] [string] $Executable, [Parameter(Mandatory)] [string] $HomeFolder, [Parameter(Mandatory)] $Layout, [Parameter(Mandatory)] [string] $GlobalConfig)
    $item = Get-Item -LiteralPath $Executable
    $ticks = ($item.LastWriteTimeUtc - [datetime]::new(1970, 1, 1, 0, 0, 0, [DateTimeKind]::Utc)).Ticks
    $key = @($Executable, [string]$item.Length, [string]$ticks, $HomeFolder, '', '') -join "`n"
    $text = "GIT_ATTR_SYSTEM=$($Layout.Root)\etc\gitattributes`nGIT_CONFIG_SYSTEM=$($Layout.SystemConfig)`nGIT_CONFIG_GLOBAL=$GlobalConfig`ngit version 2.46.2`n"
    (@{ $key = $text } | ConvertTo-Json -Compress)
}

function Read-TripwireLog {
    param([string] $Log)
    if (-not $Log -or -not (Test-Path -LiteralPath $Log)) { return @() }
    @(Get-Content -LiteralPath $Log | Where-Object { $_ } | ForEach-Object {
        $fields = [ordered]@{}
        foreach ($part in ($_ -split "`t")) {
            $index = $part.IndexOf('=')
            if ($index -gt 0) { $fields[$part.Substring(0, $index)] = $part.Substring($index + 1) }
        }
        [pscustomobject]$fields
    })
}

# --- Launch and analysis -----------------------------------------------------------------------------------------

function Test-GitLike {
    <# A job record that is Git: image or command line names git, git-*, or the tripwire. #>
    param($Record)
    $image = if ($Record.Image) { [IO.Path]::GetFileName($Record.Image) } else { '' }
    if ($image -match '^git([-.].*)?$') { return $true }
    if ($Record.Image -and $Record.Image -match '\\fakegit\\') { return $true }
    if ($Record.CommandLine -and $Record.CommandLine -match '(?i)(^|[\s"\\/])git(\.exe|\.cmd)?("|\s|$)') { return $true }
    $false
}

function Invoke-GatedLaunch {
    <# Runs one program under the job-object gate and returns an analysed result. #>
    param(
        [Parameter(Mandatory)] [string] $Exe,
        [string] $Arguments = '',
        [string] $WorkingDirectory = (Get-Location).Path,
        [Parameter(Mandatory)] [System.Collections.Generic.Dictionary[string, string]] $Environment,
        [Parameter(Mandatory)] [string] $RunDir,
        [switch] $PrivateDesktop,
        [int] $TimeoutSec = 120,
        [int] $SettleMs = 3000,
        [string[]] $AllowChild = @(),
        [string] $TripwireLog,
        [string] $LogSuffix = ''
    )
    Initialize-JobGate
    $stdout = Join-Path $RunDir "stdout$LogSuffix.txt"
    $stderr = Join-Path $RunDir "stderr$LogSuffix.txt"
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $dict = [System.Collections.Generic.Dictionary[string, string]]$Environment
    $raw = [SgdNoGit.JobGate]::Run($Exe, $Arguments, $WorkingDirectory, $dict, $stdout, $stderr, [bool]$PrivateDesktop, $TimeoutSec * 1000, $SettleMs)
    $watch.Stop()

    $records = @($raw.Processes)
    $children = @($records | Where-Object { -not $_.IsRoot })
    $gitLike = @($children | Where-Object { Test-GitLike $_ })
    $unreadable = @($children | Where-Object { -not $_.Image })
    $allowed = @($children | Where-Object { $_.Image -and ($AllowChild -contains [IO.Path]::GetFileName($_.Image)) })
    # A console program (the tripwire, or a real Git) gets a conhost.exe child from Windows: it belongs to that program.
    $gitPids = @($gitLike | ForEach-Object { $_.Pid })
    $consoleHosts = @($children | Where-Object { $_.Image -and [IO.Path]::GetFileName($_.Image) -ieq 'conhost.exe' -and ($gitPids -contains $_.ParentPid) })
    $others = @($children | Where-Object { $_.Image -and -not (Test-GitLike $_) -and ($allowed -notcontains $_) -and ($consoleHosts -notcontains $_) })
    $tripwire = @(Read-TripwireLog $TripwireLog)

    $result = [pscustomobject]@{
        Exe              = $Exe
        Started          = $raw.Started
        Error            = $raw.Error
        RootExited       = $raw.RootExited
        RootExitCode     = $raw.RootExitCode
        TimedOut         = $raw.TimedOut
        Seconds          = [math]::Round($watch.Elapsed.TotalSeconds, 1)
        ProcessesCreated = $raw.NewMessages
        Accounted        = $raw.AccountedProcesses
        CountMismatch    = $raw.CountMismatch
        Children         = $children.Count
        GitLike          = $gitLike.Count
        Unreadable       = $unreadable.Count
        OtherChildren    = $others.Count
        AllowedChildren  = $allowed.Count
        StillRunningAtEnd = $raw.StillRunningAtEnd
        Terminated       = $raw.Terminated
        TripwireHits     = $tripwire.Count
        Tripwire         = $tripwire
        Records          = $records
        StdoutPath       = $stdout
        StderrPath       = $stderr
    }
    $summary = $records | ForEach-Object {
        [pscustomobject]@{
            pid = $_.Pid; ppid = $_.ParentPid; root = $_.IsRoot; image = $_.Image; commandLine = $_.CommandLine
            newUtcMs = $_.NewUtcMs; exited = $_.Exited; exitUtcMs = $_.ExitUtcMs; note = $_.Note
        }
    }
    [pscustomobject]@{ summary = ($result | Select-Object * -ExcludeProperty Records, Tripwire); processes = $summary; tripwire = $tripwire } |
        ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $RunDir "job-events$LogSuffix.json") -Encoding utf8
    $result
}

function Read-Trace {
    param([string] $Path)
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return @() }
    @(Get-Content -LiteralPath $Path | Where-Object { $_.Trim() } | ForEach-Object { try { $_ | ConvertFrom-Json } catch { } })
}

function Format-RecordLine {
    param($Record)
    $image = if ($Record.Image) { $Record.Image } else { "(unreadable) pid $($Record.Pid)" }
    $cmd = if ($Record.CommandLine) { " :: $($Record.CommandLine)" } else { '' }
    "pid $($Record.Pid) ppid $($Record.ParentPid)  $image$cmd"
}

function Invoke-GateLane {
    <#
      One launch in one lane.
        absent    PATH without any folder that holds git.exe/git.cmd/git.bat, and the install-location variables that the
                  baseline's own search reads pointed at an empty folder (launched process only).
        tripwire  the tripwire first on PATH, inside a fake Git-for-Windows layout whose etc\gitconfig carries the marker.
        seeded    PATH without any Git (as in absent), and the tripwire reachable ONLY the other ways the app finds a Git: a
                  saved GitPath in the private settings.json, SIMPLE_GIT_DESKTOP_GIT, a git-locations-v1.json beside the
                  settings (naming the fake system configuration), and a ProgramData override whose Git\config is
                  HARMLESS (no marker: that file is the legitimate Windows system scope, a correct candidate applies it).
        real      the owner's PATH unchanged (used for the baseline positive control only).
      -Phase 2 is the reopen launch of one run (same home, settings, caches and tripwire log; separate result files).
    #>
    param(
        [Parameter(Mandatory)] [ValidateSet('absent', 'tripwire', 'seeded', 'real')] [string] $Lane,
        [Parameter(Mandatory)] [string] $Exe,
        [string] $Arguments = '',
        [Parameter(Mandatory)] [string] $RunDir,
        [string] $ProbeTools,
        [switch] $Trace,
        [string] $Scenario = 'cold-launch',
        [hashtable] $TraceOptions = @{},
        [string] $Repo = '',
        [switch] $PrivateDesktop,
        [int] $TimeoutSec = 120,
        [int] $SettleMs = 3000,
        [string[]] $AllowChild = @(),
        [string] $WorkingDirectory,
        [int] $Phase = 1,
        # real lane only: also build the fake layout and hand its system configuration to Git through GIT_CONFIG_SYSTEM
        # (the marker's own positive control: Git applies it, so a clean report proves the marker detector works)
        [switch] $ApplyMarkerAsSystemConfig
    )
    New-Item -ItemType Directory -Force $RunDir | Out-Null
    $suffix = if ($Phase -gt 1) { "-$Phase" } else { '' }
    $keep = $Phase -gt 1
    $tripwireLog = Join-Path $RunDir 'tripwire.log'
    # A second launch counts its own tripwire lines: the first launch's log is kept under another name.
    if ($keep -and (Test-Path -LiteralPath $tripwireLog)) { Move-Item -LiteralPath $tripwireLog -Destination (Join-Path $RunDir 'tripwire-1.log') -Force }
    $overrides = @{}
    $removed = @()
    $layout = $null
    $gitPath = $null
    $cache = $null
    $layoutFor = {
        if ($keep) {
            $fake = Join-Path $RunDir 'fakegit'
            [pscustomobject]@{ Root = $fake; CmdFolder = (Join-Path $fake 'cmd'); SystemConfig = (Join-Path $fake 'etc\gitconfig'); Log = $tripwireLog
                GitExe = (Join-Path $fake 'cmd\git.exe'); ProgramData = (Join-Path $fake 'programdata') }
        } else { New-TripwireLayout -Root $RunDir -ProbeTools $ProbeTools -Log $tripwireLog }
    }
    switch ($Lane) {
        'absent' {
            $stripped = Get-PathWithoutGit
            $path = $stripped.Path
            $removed = $stripped.Removed
            $overrides = Get-GitHidingOverrides -EmptyFolder (Join-Path $RunDir 'empty')
        }
        'tripwire' {
            $layout = & $layoutFor
            $path = $layout.CmdFolder + ';' + $env:PATH
        }
        'seeded' {
            # PATH holds no Git at all: the tripwire is reachable ONLY through the seeds below.
            $layout = & $layoutFor
            $stripped = Get-PathWithoutGit
            $path = $stripped.Path
            $removed = $stripped.Removed
            $overrides = Get-GitHidingOverrides -EmptyFolder (Join-Path $RunDir 'empty')
            $gitPath = $layout.GitExe
            $overrides['ProgramData'] = $layout.ProgramData
            if (-not $keep) {
                $cache = New-LocationsCache -Executable $layout.GitExe -HomeFolder (Join-Path $RunDir 'home') -Layout $layout -GlobalConfig (Join-Path $RunDir 'gitconfig-global')
            }
        }
        'real' {
            $path = $env:PATH
            if ($ApplyMarkerAsSystemConfig) {
                $layout = & $layoutFor
                $overrides['GIT_CONFIG_SYSTEM'] = $layout.SystemConfig
            }
        }
    }
    $tracePath = if ($Trace) { Join-Path $RunDir "trace$suffix.jsonl" } else { $null }
    if ($tracePath) {
        if (Test-Path $tracePath) { Remove-Item $tracePath -Force }
        $utc = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        (@{ utc = $utc; ev = 'launch'; scenario = $Scenario; run = 1; target = (Split-Path $Exe -Leaf); repo = $Repo } | ConvertTo-Json -Compress) |
            Set-Content -LiteralPath $tracePath -Encoding utf8
    }
    $environment = New-GateEnvironment -RunDir $RunDir -Path $path -Overrides $overrides -TracePath $tracePath -Scenario $Scenario `
        -TripwireLog $tripwireLog -TraceOptions $TraceOptions -GitPath $gitPath -LocationsCache $cache -KeepState:$keep
    if (-not $WorkingDirectory) { $WorkingDirectory = $RunDir }
    $result = Invoke-GatedLaunch -Exe $Exe -Arguments $Arguments -WorkingDirectory $WorkingDirectory -Environment $environment -RunDir $RunDir `
        -PrivateDesktop:$PrivateDesktop -TimeoutSec $TimeoutSec -SettleMs $SettleMs -AllowChild $AllowChild -TripwireLog $tripwireLog -LogSuffix $suffix
    $result | Add-Member -NotePropertyName Lane -NotePropertyValue $Lane
    $result | Add-Member -NotePropertyName RunDir -NotePropertyValue $RunDir
    $result | Add-Member -NotePropertyName TracePath -NotePropertyValue $tracePath
    $result | Add-Member -NotePropertyName PathFoldersRemoved -NotePropertyValue $removed
    $result | Add-Member -NotePropertyName EnvironmentOverrides -NotePropertyValue ($overrides.Keys -join ',')
    $result | Add-Member -NotePropertyName FakeSystemConfig -NotePropertyValue $(if ($layout) { $layout.SystemConfig } else { $null })
    $result
}

function Read-FixtureExpectation {
    <# The marker file beside a fixture (new-fixture.ps1), or $null. #>
    param([string] $Fixture)
    $full = [IO.Path]::GetFullPath($Fixture).TrimEnd('\')
    foreach ($candidate in "$full.sgd-fixture.json", (($full -replace '-linked$', '') + '.sgd-fixture.json')) {
        if (Test-Path -LiteralPath $candidate) { return (Get-Content -Raw -LiteralPath $candidate | ConvertFrom-Json) }
    }
    $null
}

function Test-StartupTrace {
    <#
      What the startup trace must show for a launch that worked. Returns the facts and the reasons that fail it.
      The marker check: a fixture whose expectation says countRequired is verified through the traced change count
      (the trace event `changes` with a `count` field: unstaged + staged paths, written by the driver's cold launch); the
      count is lower than expected when a system configuration with the marker's core.excludesFile was applied. A trace
      without that event cannot verify such a fixture, which FAILS (never passes unchecked). Other fixtures fall back to
      the "no changes" note. -MinIdleSec: the time between `usable` and `end` must be at least that long (the idle
      scenario), so the 1.5 s warm-up and the 2 s tool discovery have run.
    #>
    param($Events, $Expectation, [double] $MinIdleSec = 0)
    $has = { param($name) @($Events | Where-Object { $_.ev -eq $name }).Count -gt 0 }
    $last = { param($name) @($Events | Where-Object { $_.ev -eq $name } | Select-Object -Last 1) }
    $facts = [ordered]@{
        window  = (& $has 'window')
        usable  = (& $has 'usable')
        end     = (& $has 'end')
        errors  = @($Events | Where-Object { $_.ev -eq 'error' } | ForEach-Object { "$($_.what): $($_.exception)" })
        first   = @($Events | Where-Object { $_.ev -eq 'first' -and $_.id -eq 'startup' }).Count -gt 0
        done    = @($Events | Where-Object { $_.ev -eq 'done' -and $_.id -eq 'startup' }).Count -gt 0
        noChangesNote = @($Events | Where-Object { $_.ev -eq 'note' -and "$($_.text)" -match 'no changes' }).Count -gt 0
    }
    $endEvent = @(& $last 'end')
    $facts['endExit'] = if ($endEvent.Count) { $endEvent[0].exit } else { $null }
    $changes = @(& $last 'changes')
    $facts['changeCount'] = if ($changes.Count -and $null -ne $changes[0].count) { [int]$changes[0].count } else { $null }
    $usable = @(& $last 'usable')
    $facts['idleSeconds'] = if ($usable.Count -and $endEvent.Count) { [math]::Round(([double]$endEvent[0].utc - [double]$usable[0].utc) / 1000, 1) } else { $null }
    $reasons = [System.Collections.Generic.List[string]]::new()
    if (-not $facts.window) { $reasons.Add('trace: no first frame (window)') }
    if (-not $facts.usable) { $reasons.Add('trace: the workspace never became usable') }
    if (-not $facts.end) { $reasons.Add('trace: no end event') } elseif ($facts.endExit -ne 0) { $reasons.Add("trace: scenario ended with exit $($facts.endExit)") }
    foreach ($e in $facts.errors) { $reasons.Add("trace error: $e") }
    if ($MinIdleSec -gt 0) {
        if ($null -eq $facts.idleSeconds) { $reasons.Add('idle: the trace has no usable/end pair to measure the idle time') }
        elseif ($facts.idleSeconds -lt $MinIdleSec) { $reasons.Add("idle: the app was up $($facts.idleSeconds) s after usable, less than the required $MinIdleSec s (the warm-up and tool discovery may not have run)") }
    }
    if ($Expectation) {
        $required = $Expectation.PSObject.Properties['countRequired'] -and $Expectation.countRequired
        $expected = if ($Expectation.PSObject.Properties['expectChangeCount']) { [int]$Expectation.expectChangeCount } else { $null }
        if ($Expectation.expectChanges) {
            if ($null -ne $facts.changeCount -and $null -ne $expected) {
                if ($facts.changeCount -ne $expected) { $reasons.Add("marker: the checkout reported $($facts.changeCount) change(s), the fixture has $expected (a system configuration whose core.excludesFile hides the marker file was applied, or a change was missed)") }
            } elseif ($required) {
                $reasons.Add('marker: this fixture is verified through the traced change count, and the trace has none (the driver must write a `changes` event with a count); the marker cannot be checked')
            } elseif ($facts.noChangesNote) {
                $reasons.Add('marker: the checkout was reported clean, but the fixture is dirty (a system configuration with the marker''s core.excludesFile was applied)')
            }
            if (-not ($facts.first -and $facts.done) -and -not $facts.noChangesNote) { $reasons.Add('trace: the startup diff of the changed file never appeared') }
            if (-not ($facts.first -and $facts.done) -and $facts.noChangesNote -and $reasons.Count -eq 0) { $reasons.Add('trace: the checkout was reported clean, but the fixture is dirty') }
        } elseif (-not $facts.noChangesNote) {
            $reasons.Add('trace: a clean fixture was expected to report no changes')
        }
    }
    [pscustomobject]@{ Facts = [pscustomobject]$facts; Reasons = @($reasons) }
}

function Hide-UserFolders {
    <#
      Replaces the account name in a text: any <drive>:\Users\<name> (long or 8.3 name, with single or doubled
      backslashes or slashes, and the /c/Users/<name> form) becomes %USERPROFILE%, and the user name itself
      %USERNAME%. Evidence files keep no personal data.
    #>
    param([AllowEmptyString()] [string] $Text)
    if (-not $Text) { return $Text }
    $out = [regex]::Replace($Text, '(?i)(?:[a-z]:|(?<=/)[a-z](?=/Users/))?(?:\\\\|\\|/)+Users(?:\\\\|\\|/)+[^\\/"\s''<>|]+', '%USERPROFILE%')
    foreach ($name in @($env:USERNAME, (Split-Path $env:USERPROFILE -Leaf)) | Where-Object { $_ -and $_.Length -ge 4 } | Select-Object -Unique) {
        $out = [regex]::Replace($out, [regex]::Escape($name), '%USERNAME%', 'IgnoreCase')
    }
    $out
}
