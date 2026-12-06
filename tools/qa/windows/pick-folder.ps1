# Run inside the driver (op 'eval', script ". <this file> '<path>'"): fills the folder name box of the app's open
# common folder dialog (#32770) and presses its default button (WM_COMMAND IDOK).
param([string] $Path)
if (-not ('QaDlg' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class QaDlg
{
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr dlg, int id);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageW(IntPtr h, uint msg, IntPtr w, string l);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
}
'@
}
$dlg = [QaNative]::AppWindows($AppPid, $true) | Where-Object { [QaNative]::Class($_) -eq '#32770' } | Select-Object -First 1
if (-not $dlg) { return 'no dialog' }
$combo = [QaDlg]::GetDlgItem($dlg, 1152)
$edit = $combo
if ($combo -ne [IntPtr]::Zero) {
    $inner = [QaDlg]::FindWindowExW($combo, [IntPtr]::Zero, 'ComboBox', $null)
    if ($inner -ne [IntPtr]::Zero) { $combo = $inner }
    $e = [QaDlg]::FindWindowExW($combo, [IntPtr]::Zero, 'Edit', $null)
    if ($e -ne [IntPtr]::Zero) { $edit = $e }
}
if ($edit -eq [IntPtr]::Zero) {
    # Folder pickers without a 1152 box: any Edit in the dialog tree
    $edit = [QaDlg]::FindWindowExW($dlg, [IntPtr]::Zero, 'Edit', $null)
}
[void][QaDlg]::SendMessageW($edit, 0x000C, [IntPtr]::Zero, $Path)   # WM_SETTEXT
Start-Sleep -Milliseconds 200
[void][QaDlg]::PostMessageW($dlg, 0x0111, [IntPtr]1, [IntPtr]::Zero) # WM_COMMAND IDOK: navigates into the folder
Start-Sleep -Milliseconds 1500
if ([QaNative]::IsWindow($dlg)) { [void][QaDlg]::PostMessageW($dlg, 0x0111, [IntPtr]1, [IntPtr]::Zero) } # then selects it
"dialog $dlg edit $edit"
