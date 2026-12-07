#requires -Version 7.4
<#
.SYNOPSIS
  Prints what an MSI says about itself, read-only: summary information, properties, folders, shortcut, registry,
  upgrade table, launch conditions, custom actions, sequences, wizard navigation and file counts.

.DESCRIPTION
  Opens the database read-only through the Windows Installer COM object; installs nothing. For reviewing a build
  of packaging/installers/windows.ps1 and for QA.

.EXAMPLE
  pwsh packaging/windows/installer/Read-MsiTables.ps1 artifacts/packages/0.33.0/GitWorktreeClient-0.33.0-win-x64.msi
#>
[CmdletBinding()]
param([Parameter(Mandatory, Position = 0)] [string] $Msi)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Msi = (Resolve-Path -LiteralPath $Msi).Path
$installer = New-Object -ComObject WindowsInstaller.Installer
$database = $installer.OpenDatabase($Msi, 0)   # msiOpenDatabaseModeReadOnly

function Get-Rows([string] $Sql, [int] $Columns) {
    $view = $database.OpenView($Sql)
    [void]$view.Execute()
    $rows = [System.Collections.Generic.List[object]]::new()
    while ($null -ne ($record = $view.Fetch())) {
        $rows.Add(@(for ($index = 1; $index -le $Columns; $index++) { $record.StringData($index) }))
    }
    [void]$view.Close()
    return , $rows
}
function Test-Table([string] $Name) { (Get-Rows "SELECT ``Name`` FROM ``_Tables`` WHERE ``Name`` = '$Name'" 1).Count -gt 0 }
function Show([string] $Title, [string] $Sql, [int] $Columns, [string] $Table) {
    Write-Host "== $Title"
    if ($Table -and -not (Test-Table $Table)) { Write-Host '   (no table)'; return }
    $rows = Get-Rows $Sql $Columns
    foreach ($row in $rows) { Write-Host ('   ' + ($row -join ' | ')) }
}

$summary = $database.SummaryInformation(0)
$names = @{ 2 = 'Title'; 3 = 'Subject'; 4 = 'Author'; 5 = 'Keywords'; 6 = 'Comments'; 7 = 'Template'; 9 = 'Package code';
            12 = 'Created'; 13 = 'Last saved'; 14 = 'Schema'; 15 = 'Word count'; 18 = 'Application'; 19 = 'Security' }
Write-Host "== Summary information ($(Split-Path $Msi -Leaf), $((Get-Item -LiteralPath $Msi).Length) bytes)"
foreach ($id in $names.Keys | Sort-Object) { Write-Host ("   {0,-13} {1}" -f $names[$id], $summary.Property($id)) }

Show 'Properties' "SELECT ``Property``, ``Value`` FROM ``Property`` WHERE ``Property`` = 'ProductName' OR ``Property`` = 'ProductVersion' OR ``Property`` = 'Manufacturer' OR ``Property`` = 'ProductCode' OR ``Property`` = 'UpgradeCode' OR ``Property`` = 'ALLUSERS' OR ``Property`` = 'MSIINSTALLPERUSER' OR ``Property`` = 'ARPPRODUCTICON' OR ``Property`` = 'ARPHELPLINK' OR ``Property`` = 'ARPURLINFOABOUT' OR ``Property`` = 'ARPURLUPDATEINFO' OR ``Property`` = 'ARPNOMODIFY' OR ``Property`` = 'ARPNOREPAIR' OR ``Property`` = 'ARPNOREMOVE' OR ``Property`` = 'WIXUI_INSTALLDIR' OR ``Property`` = 'WIXUI_EXITDIALOGOPTIONALCHECKBOX' OR ``Property`` = 'WIXUI_EXITDIALOGOPTIONALCHECKBOXTEXT' OR ``Property`` = 'WixShellExecTarget' OR ``Property`` = 'SecureCustomProperties' OR ``Property`` = 'MSIRESTARTMANAGERCONTROL' OR ``Property`` = 'DefaultUIFont'" 2
Show 'Directories (Directory, parent, DefaultDir)' 'SELECT `Directory`, `Directory_Parent`, `DefaultDir` FROM `Directory`' 3
Show 'Shortcuts (name, folder, component, target, working folder, icon, advertised if target is a feature)' 'SELECT `Name`, `Directory_`, `Component_`, `Target`, `WkDir`, `Icon_` FROM `Shortcut`' 6 'Shortcut'
Show 'Components (id, folder, attributes, key path, GUID)' 'SELECT `Component`, `Directory_`, `Attributes`, `KeyPath`, `ComponentId` FROM `Component`' 5
Show 'Registry (root 1 = HKCU)' 'SELECT `Root`, `Key`, `Name`, `Value`, `Component_` FROM `Registry`' 5 'Registry'
Show 'RemoveFile (folders removed on uninstall)' 'SELECT `FileKey`, `DirProperty`, `InstallMode`, `Component_` FROM `RemoveFile`' 4 'RemoveFile'
Show 'Upgrade (code, min, max, attributes, action property)' 'SELECT `UpgradeCode`, `VersionMin`, `VersionMax`, `Attributes`, `ActionProperty` FROM `Upgrade`' 5 'Upgrade'
Show 'Launch conditions' 'SELECT `Condition`, `Description` FROM `LaunchCondition`' 2 'LaunchCondition'
Show 'AppSearch / RegLocator' 'SELECT `Signature_`, `Root`, `Key`, `Name`, `Type` FROM `RegLocator`' 5 'RegLocator'
Show 'Custom actions' 'SELECT `Action`, `Type`, `Source`, `Target` FROM `CustomAction`' 4 'CustomAction'
Show 'InstallExecuteSequence (selected)' "SELECT ``Action``, ``Sequence``, ``Condition`` FROM ``InstallExecuteSequence`` WHERE ``Action`` = 'AppSearch' OR ``Action`` = 'FindRelatedProducts' OR ``Action`` = 'LaunchConditions' OR ``Action`` = 'CostFinalize' OR ``Action`` = 'InstallValidate' OR ``Action`` = 'RemoveExistingProducts' OR ``Action`` = 'InstallInitialize' OR ``Action`` = 'CreateShortcuts' OR ``Action`` = 'RegisterProduct' OR ``Action`` = 'PublishProduct' OR ``Action`` = 'InstallFinalize' OR ``Action`` = 'SetARPINSTALLLOCATION' OR ``Action`` = 'WixUIValidatePath'" 3
Show 'Wizard navigation (dialog, control, event, argument, condition, order)' "SELECT ``Dialog_``, ``Control_``, ``Event``, ``Argument``, ``Condition``, ``Ordering`` FROM ``ControlEvent`` WHERE ``Dialog_`` = 'WelcomeDlg' OR ``Dialog_`` = 'InstallDirDlg' OR ``Dialog_`` = 'LicenseAgreementDlg' OR ``Dialog_`` = 'ExitDialog' OR ``Dialog_`` = 'VerifyReadyDlg'" 6 'ControlEvent'
Show 'Bitmap controls (dialog, control, x, y, width, height, binary)' "SELECT ``Dialog_``, ``Control``, ``X``, ``Y``, ``Width``, ``Height``, ``Text`` FROM ``Control`` WHERE ``Type`` = 'Bitmap'" 7 'Control'
Show 'Binary streams' 'SELECT `Name` FROM `Binary`' 1 'Binary'
Show 'Icons' 'SELECT `Name` FROM `Icon`' 1 'Icon'
Show 'Media' 'SELECT `DiskId`, `LastSequence`, `Cabinet` FROM `Media`' 3
$files = Get-Rows 'SELECT `File`, `Component_`, `FileName`, `FileSize`, `Version` FROM `File`' 5
Write-Host ("== Files: {0}, {1:N0} bytes, {2} versioned, {3} unversioned" -f $files.Count, ($files | ForEach-Object { [long]$_[3] } | Measure-Object -Sum).Sum,
    @($files | Where-Object { $_[4] }).Count, @($files | Where-Object { -not $_[4] }).Count)
foreach ($row in $files | Where-Object { $_[0] -eq 'AppExe' }) { Write-Host ('   ' + ($row -join ' | ')) }
[void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($database)
[void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($installer)
