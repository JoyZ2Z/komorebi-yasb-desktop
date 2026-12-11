#Requires -Version 7.2
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
. "$root/scripts/Native.ps1"
$null = New-Item -ItemType Directory -Path "$root/logs" -Force
try {
    $file = Join-Path $root 'yasb/app/yasb.exe'
    $env:YASB_CONFIG_HOME = Join-Path $root 'profiles/yasb'
    $env:KOMOREBI_CONFIG_HOME = Join-Path $root 'profiles/komorebi'
    $env:PATH = "$PSScriptRoot/bin;$PSHOME;$env:PATH"
    $env:PORTABLE_DESKTOP_PWSH = Join-Path $PSHOME 'pwsh.exe'
    $current = Get-DesktopProcess yasb $file
    if ($current) { return }
    # Keep this task active until YASB exits, so Task Scheduler blocks duplicate starts.
    $app = Start-HiddenProgram $file
    $app.WaitForExit()
    if ($app.ExitCode -ne 0) { throw "YASB exited with code $($app.ExitCode)." }
} catch {
    "[{0:o}] {1}" -f [DateTime]::Now, $_.Exception.Message |
        Add-Content -LiteralPath "$root/logs/yasb-startup-errors.txt"
    throw
}
