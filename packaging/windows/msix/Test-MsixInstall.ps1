#requires -Version 7.4
<#
.SYNOPSIS
  Installs the Microsoft Store package (MSIX) for the current user, runs its headless self-check, reports where its
  files landed, and removes everything it added. Changes machine state while it runs: run it only with the owner's OK.

.DESCRIPTION
  Two ways to install a package that the Store has not signed yet:

  -Method Register (default; changes the least)
      Needs Developer Mode to be on already; the script never turns it on. Unpacks the .msix into a work folder and
      registers that folder for the current user (Add-AppxPackage -Register). No certificate, no elevation. The app
      runs with its package identity, alias and AppData virtualization, but from the work folder rather than the
      read-only C:\Program Files\WindowsApps.

  -Method Signed
      Signs a copy of the .msix with a throwaway self-signed certificate whose subject is the package publisher,
      trusts that certificate in TrustedPeople (-CertificateStore LocalMachine, the documented store, which needs one
      UAC prompt to add and one to remove it; or CurrentUser, which Microsoft does not document for packages), and
      installs the signed copy for the current user (Add-AppxPackage -Path). This is the Store's own install path.
      The certificate is made in memory; its private key exists only in a PFX in the work folder.

  Both: refuse to start if the package is already installed (so a real Store install is never touched) or the
  SimpleGitDesktop.exe alias exists; then run SimpleGitDesktop.exe --selfcheck --area all through the alias and wait
  for its exit code; record which processes had package identity, where the app's writes under %LOCALAPPDATA% went
  (its own Git-locations cache, and a file written by a child process it started), and whether the real settings
  changed; then remove the package (Remove-AppxPackage) and the certificate, and check that both are gone. Cleanup
  runs even when a step fails.

  What it changes while running, and removes at the end: the package registration for the current user, its Start
  menu entry, the %LOCALAPPDATA%\Microsoft\WindowsApps\SimpleGitDesktop.exe alias, the package's data folder
  %LOCALAPPDATA%\Packages\VladimirMoushkov.SimpleGitDesktop_07c5drsawp5ha (Windows removes it with the package), the
  probe folder %LOCALAPPDATA%\simplegit-msix-probe-<id> if a child process wrote it outside the package, and with
  -Method Signed the certificate. Its own work folder under %TEMP% is removed unless -KeepWork. The results are
  written to <package>.install-test.json.
  The app's Git-locations cache (%LOCALAPPDATA%\SimpleGitDesktop\git-locations-v1.json, a cache every run of the app
  rewrites) may be updated; the settings file is not written by the self-check, and the script checks that.

.EXAMPLE
  pwsh packaging/windows/msix/Test-MsixInstall.ps1 -Package artifacts/packages/0.34.0/SimpleGitDesktop-0.34.0-win-x64.msix
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Package,
    [ValidateSet('Register', 'Signed')] [string] $Method = 'Register',
    [ValidateSet('LocalMachine', 'CurrentUser')] [string] $CertificateStore = 'LocalMachine',
    [int] $TimeoutMinutes = 90,
    [switch] $KeepWork
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Import-Module (Join-Path $PSScriptRoot 'MsixTools.psm1') -Force

$Name = 'VladimirMoushkov.SimpleGitDesktop'
$Publisher = 'CN=BFF2600A-C6FB-4F41-AD04-E5641B8CC5D9'
$FamilyName = 'VladimirMoushkov.SimpleGitDesktop_07c5drsawp5ha'
$AliasName = 'SimpleGitDesktop.exe'

if (-not $IsWindows) { throw 'MSIX packages install on Windows only.' }
$principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this as the user, not elevated: the package is installed and started for the current user.'
}
$Package = (Resolve-Path -LiteralPath $Package).Path
$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$fixtureScript = Join-Path $root 'src/SimpleGit.Desktop/Shots/New-ChangesFixture.ps1'
$localAppData = [Environment]::GetFolderPath('LocalApplicationData')
$alias = Join-Path $localAppData "Microsoft\WindowsApps\$AliasName"
$packageData = Join-Path $localAppData "Packages\$FamilyName"
$appData = Join-Path $localAppData 'SimpleGitDesktop'
$id = [Guid]::NewGuid().ToString('N').Substring(0, 8)
$probeName = "simplegit-msix-probe-$id"
$work = Join-Path ([IO.Path]::GetTempPath()) "simplegit-msix-test-$id"

# ---------------------------------------------------------------- preconditions (nothing changed yet)
if (Get-AppxPackage -Name $Name) { throw "$Name is already installed for this user. This test never touches an existing install: remove it first, or test on another account." }
if (Test-Path -LiteralPath $alias) { throw "$alias already exists; the test would collide with it." }
if ($Method -eq 'Register') {
    $developerMode = try { Get-ItemPropertyValue 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock' -Name AllowDevelopmentWithoutDevLicense } catch { 0 }
    if ($developerMode -ne 1) {
        throw 'Developer Mode is off. -Method Register needs it, and this script does not turn it on; use -Method Signed.'
    }
}
if (-not (Get-Command pwsh -ErrorAction SilentlyContinue) -or -not (Get-Command git -ErrorAction SilentlyContinue)) {
    throw 'The self-check needs pwsh and git on PATH.'
}
New-Item -ItemType Directory $work | Out-Null
$results = [ordered]@{}
function Step([string] $Name, [string] $Value) { $results[$Name] = $Value; Write-Host ("{0,-34} {1}" -f $Name, $Value) }
function Get-FileState([string] $Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return 'absent' }
    $item = Get-Item -LiteralPath $Path
    return '{0} bytes, written {1:yyyy-MM-ddTHH:mm:ss}, sha256 {2}' -f $item.Length, $item.LastWriteTimeUtc, (Get-FileHash -LiteralPath $Path).Hash.Substring(0, 16).ToLowerInvariant()
}

$installed = $null
$thumbprint = $null
$failed = $false
try {
    Step 'method' $(if ($Method -eq 'Signed') { "Signed (certificate in $CertificateStore\TrustedPeople)" } else { 'Register (Developer Mode already on; no certificate)' })
    Step 'package' "$Package ($((Get-FileHash -LiteralPath $Package).Hash.ToLowerInvariant()))"
    $cacheFile = Join-Path $appData 'git-locations-v1.json'
    $settingsFile = Join-Path $appData 'settings.json'
    $cacheBefore = Get-FileState $cacheFile
    $settingsBefore = Get-FileState $settingsFile
    Step 'before: Git-locations cache' $cacheBefore
    Step 'before: settings.json' $settingsBefore
    Step 'before: package data folder' $(if (Test-Path -LiteralPath $packageData) { 'exists' } else { 'absent' })

    # ------------------------------------------------------------ install
    if ($Method -eq 'Register') {
        $tools = Get-MsixTools $work
        $layout = Join-Path $work 'layout'
        & $tools.makeappx unpack /p $Package /d $layout /o | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "makeappx unpack failed with exit code $LASTEXITCODE" }
        Add-AppxPackage -Register (Join-Path $layout 'AppxManifest.xml')
    } else {
        $tools = Get-MsixTools $work
        $rsa = [System.Security.Cryptography.RSA]::Create(3072)
        $request = [System.Security.Cryptography.X509Certificates.CertificateRequest]::new($Publisher, $rsa,
            [System.Security.Cryptography.HashAlgorithmName]::SHA256, [System.Security.Cryptography.RSASignaturePadding]::Pkcs1)
        $request.CertificateExtensions.Add([System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($false, $false, 0, $true))
        $request.CertificateExtensions.Add([System.Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new('DigitalSignature', $true))
        $usages = [System.Security.Cryptography.OidCollection]::new()
        [void]$usages.Add([System.Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3'))   # code signing
        $request.CertificateExtensions.Add([System.Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($usages, $false))
        $certificate = $request.CreateSelfSigned([DateTimeOffset]::UtcNow.AddMinutes(-10), [DateTimeOffset]::UtcNow.AddDays(1))
        $thumbprint = $certificate.Thumbprint
        $password = [Convert]::ToBase64String([System.Security.Cryptography.RandomNumberGenerator]::GetBytes(24))
        $pfx = Join-Path $work 'throwaway.pfx'
        $cer = Join-Path $work 'throwaway.cer'
        [IO.File]::WriteAllBytes($pfx, $certificate.Export('Pfx', $password))
        [IO.File]::WriteAllBytes($cer, $certificate.Export('Cert'))
        $signed = Join-Path $work (Split-Path $Package -Leaf)
        Copy-Item -LiteralPath $Package -Destination $signed
        & $tools.signtool sign /fd SHA256 /f $pfx /p $password $signed | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "signtool sign failed with exit code $LASTEXITCODE" }
        Remove-Item -LiteralPath $pfx
        Step 'throwaway certificate' "$Publisher, thumbprint $thumbprint, valid 1 day"
        $store = "Cert:\$CertificateStore\TrustedPeople"
        if ($CertificateStore -eq 'LocalMachine') {
            # The only elevated step (a UAC prompt); the matching removal is in finally.
            $command = "Import-Certificate -FilePath '$cer' -CertStoreLocation '$store' | Out-Null"
            Start-Process pwsh -Verb RunAs -Wait -ArgumentList '-NoProfile', '-NonInteractive', '-Command', $command
        } else {
            Import-Certificate -FilePath $cer -CertStoreLocation $store | Out-Null
        }
        if (-not (Test-Path "$store\$thumbprint")) { throw "The certificate did not reach $store" }
        Add-AppxPackage -Path $signed
    }
    $installed = Get-AppxPackage -Name $Name
    if (-not $installed) { throw 'Add-AppxPackage reported no error, but the package is not installed.' }
    Step 'installed' "$($installed.PackageFullName) at $($installed.InstallLocation)"
    Step 'alias' $(if (Test-Path -LiteralPath $alias) { $alias } else { 'MISSING' })
    if (-not (Test-Path -LiteralPath $alias)) { throw "The $AliasName alias was not created." }

    # ------------------------------------------------------------ self-check through the alias
    # A child process the app starts (the fixture script) writes a new folder under %LOCALAPPDATA%: where it lands
    # shows whether the app's child processes share its AppData virtualization.
    $probe = Join-Path $work 'probe-fixture.ps1'
    [IO.File]::WriteAllText($probe, @'
param([Parameter(Mandatory)] [string] $Root)
$ErrorActionPreference = 'Stop'
$folder = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) $env:SG_MSIX_PROBE
New-Item -ItemType Directory -Force $folder | Out-Null
Add-Content -LiteralPath (Join-Path $folder 'child.txt') -Value "pid $PID"
& pwsh -NoProfile -NonInteractive -File $env:SG_MSIX_FIXTURE -Root $Root
exit $LASTEXITCODE
'@)
    $env:SIMPLE_GIT_DESKTOP_FIXTURE_SCRIPT = $probe
    $env:SG_MSIX_PROBE = $probeName
    $env:SG_MSIX_FIXTURE = $fixtureScript
    $out = Join-Path $work 'selfcheck.out.txt'
    $err = Join-Path $work 'selfcheck.err.txt'
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $process = Start-Process -FilePath $alias -ArgumentList '--selfcheck', '--area', 'all' -NoNewWindow -PassThru `
        -RedirectStandardOutput $out -RedirectStandardError $err
    if (-not $process.WaitForExit([TimeSpan]::FromMinutes($TimeoutMinutes))) {
        $process.Kill($true)   # only the process this script started, and its children
        throw "The self-check did not finish in $TimeoutMinutes minutes (see $out)"
    }
    $process.WaitForExit()
    Remove-Item Env:SIMPLE_GIT_DESKTOP_FIXTURE_SCRIPT, Env:SG_MSIX_PROBE, Env:SG_MSIX_FIXTURE
    $output = @(Get-Content -LiteralPath $out -ErrorAction SilentlyContinue)
    Step 'self-check exit code' "$($process.ExitCode) after $([int]$clock.Elapsed.TotalSeconds) s"
    foreach ($line in $output | Where-Object { $_ -match '^(PASS|FAIL)  [a-z]+ +exit' }) { Step '  area' $line }
    $identities = @($output | Where-Object { $_ -like 'Package identity:*' } | Sort-Object -Unique)
    Step 'package identity seen' ($identities -join ' | ')
    if ($process.ExitCode -ne 0) { $failed = $true; $output | Where-Object { $_ -like 'FAIL*' } | Select-Object -First 20 | ForEach-Object { Write-Host "  | $_" } }

    # ------------------------------------------------------------ where the writes went
    $cacheAfter = Get-FileState $cacheFile
    Step 'after: Git-locations cache (real)' $cacheAfter
    $privateCache = Join-Path $packageData 'LocalCache\Local\SimpleGitDesktop\git-locations-v1.json'
    Step 'after: Git-locations cache (pkg)' (Get-FileState $privateCache)
    $settingsAfter = Get-FileState $settingsFile
    Step 'after: settings.json (real)' $(if ($settingsAfter -eq $settingsBefore) { "unchanged ($settingsAfter)" } else { "CHANGED: $settingsAfter" })
    if ($settingsAfter -ne $settingsBefore) { $failed = $true }
    $probeReal = Join-Path $localAppData "$probeName\child.txt"
    $probePrivate = Join-Path $packageData "LocalCache\Local\$probeName\child.txt"
    Step 'child process write' $(if (Test-Path -LiteralPath $probePrivate) { "virtualized: $probePrivate" }
        elseif (Test-Path -LiteralPath $probeReal) { "not virtualized: $probeReal" } else { 'not found (the fixture script did not run?)' })
    if (Test-Path -LiteralPath $packageData) {
        $files = @(Get-ChildItem -LiteralPath $packageData -Recurse -File -Force -ErrorAction SilentlyContinue)
        Step 'package data folder' "$($files.Count) file(s)"
        foreach ($file in $files | Select-Object -First 40) { Write-Host "    $($file.FullName.Substring($packageData.Length + 1)) ($($file.Length) bytes)" }
        $results['package data files'] = ($files | ForEach-Object { $_.FullName.Substring($packageData.Length + 1) }) -join '; '
    } else { Step 'package data folder' 'absent' }
} catch {
    $failed = $true
    Write-Host "FAILED: $($_.Exception.Message)" -ForegroundColor Red
} finally {
    # ------------------------------------------------------------ cleanup: only what this script added
    Remove-Item Env:SIMPLE_GIT_DESKTOP_FIXTURE_SCRIPT, Env:SG_MSIX_PROBE, Env:SG_MSIX_FIXTURE -ErrorAction SilentlyContinue
    $mine = Get-AppxPackage -Name $Name
    if ($mine) {
        try { Remove-AppxPackage -Package $mine.PackageFullName; Step 'uninstalled' $mine.PackageFullName }
        catch { $failed = $true; Step 'uninstall' "FAILED: $($_.Exception.Message)" }
    }
    if ($thumbprint) {
        $store = "Cert:\$CertificateStore\TrustedPeople"
        if (Test-Path "$store\$thumbprint") {
            if ($CertificateStore -eq 'LocalMachine') {
                Start-Process pwsh -Verb RunAs -Wait -ArgumentList '-NoProfile', '-NonInteractive', '-Command', "Remove-Item '$store\$thumbprint'"
            } else { Remove-Item "$store\$thumbprint" }
        }
        Step 'certificate removed' $(if (Test-Path "$store\$thumbprint") { $failed = $true; "NO: $store\$thumbprint is still there" } else { "yes ($store\$thumbprint)" })
    }
    $probeReal = Join-Path $localAppData $probeName
    if (Test-Path -LiteralPath $probeReal) { Remove-Item -Recurse -Force -LiteralPath $probeReal }
    Step 'after uninstall: package' $(if (Get-AppxPackage -Name $Name) { $failed = $true; 'STILL INSTALLED' } else { 'gone' })
    Step 'after uninstall: alias' $(if (Test-Path -LiteralPath $alias) { $failed = $true; "STILL THERE: $alias" } else { 'gone' })
    Step 'after uninstall: package data' $(if (Test-Path -LiteralPath $packageData) { "still there: $packageData" } else { 'gone' })
    if (-not $KeepWork -and (Test-Path -LiteralPath $work)) {
        Get-ChildItem -LiteralPath $work -Recurse -File -Force | ForEach-Object { $_.Attributes = 'Normal' }
        Remove-Item -Recurse -Force -LiteralPath $work
    } elseif (Test-Path -LiteralPath $work) { Write-Host "work folder kept: $work" }
}
$results | ConvertTo-Json | Set-Content -LiteralPath "$Package.install-test.json"
Write-Host "results: $Package.install-test.json"
Write-Host $(if ($failed) { 'RESULT: FAIL' } else { 'RESULT: PASS' })
exit $(if ($failed) { 1 } else { 0 })
