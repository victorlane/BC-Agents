# Add or remove one folder on the user's PATH (HKCU\Environment\Path), keeping every other entry and the value's
# REG_EXPAND_SZ kind. Run by the installer: NSIS strings stop at 1024 characters, too short for a real PATH.
#   powershell -NoProfile -ExecutionPolicy Bypass -File userpath.ps1 -Add    "C:\...\BC Agents\bin"
#   powershell -NoProfile -ExecutionPolicy Bypass -File userpath.ps1 -Remove "C:\...\BC Agents\bin"
param([string]$Add, [string]$Remove)
$ErrorActionPreference = 'Stop'
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$old = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
$entries = @($old -split ';' | Where-Object { $_ -ne '' })
$same = { param($a, $b) $a.TrimEnd('\') -ieq $b.TrimEnd('\') }
if ($Add) {
    if ($entries | Where-Object { & $same $_ $Add }) { exit 0 }
    $entries += $Add
}
if ($Remove) {
    $entries = @($entries | Where-Object { -not (& $same $_ $Remove) })
}
$new = $entries -join ';'
if ($new -ne $old) { $key.SetValue('Path', $new, [Microsoft.Win32.RegistryValueKind]::ExpandString) }
$key.Close()
