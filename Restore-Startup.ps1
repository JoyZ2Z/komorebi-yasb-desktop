#Requires -Version 7.2
[CmdletBinding(SupportsShouldProcess)]
param([string] $Root = (Join-Path $env:LOCALAPPDATA KomoDesk), [switch] $NoStart)

$ErrorActionPreference = 'Stop'
$Root = [IO.Path]::GetFullPath($Root)
. "$PSScriptRoot/scripts/Startup.ps1"
. "$PSScriptRoot/scripts/Touchpad.ps1"
$actions = Get-PortableStartupActions $Root
$owned = @{}
foreach ($name in $actions.Keys) { $owned[$name] = Get-OwnedPortableTask $Root $name }
foreach ($relative in 'runtime/bin/KomorebiStartup.exe','runtime/bin/komorebi.exe','runtime/bin/whkd.exe',
    'runtime/bin/KomorebiTouchpadPan.exe','runtime/WorkspacePanTrial.ps1','runtime/Start-Yasb.ps1',
    'profiles/komorebi/komorebi.json','profiles/komorebi/whkdrc','yasb/app/yasb.exe','previous-touchpad.json') {
    if (!(Test-Path -LiteralPath (Join-Path $Root $relative) -PathType Leaf)) {
        throw "Missing $relative. Run setup.cmd into a new directory to rebuild the installation."
    }
}
$record = Get-Content -LiteralPath (Join-Path $Root 'previous-touchpad.json') -Raw | ConvertFrom-Json -AsHashtable
if (!$record.Applied) { throw 'This installation has no saved touchpad settings. Run setup.cmd to install the current version.' }
if (!$PSCmdlet.ShouldProcess($Root, 'Restore logon tasks and touchpad settings for this installation')) { return }

$before = Get-PortableTouchpadSettings $record.Applied.Keys
$rollback = [ordered]@{}
$applyingTouchpad = $false
try {
    foreach ($name in $actions.Keys) {
        $task = $owned[$name]
        $action = $actions[$name]
        if ($task) {
            $current = $task.Actions[0]
            $different = $current.Execute -ne $action.Execute -or $current.Arguments -ne $action.Arguments -or
                $current.WorkingDirectory -ne $action.WorkingDirectory
            if (!$different -and $task.Settings.Enabled) { continue }
            $rollback[$name] = Export-ScheduledTask -TaskPath '\' -TaskName $name
            if ($different) { $null = Set-ScheduledTask -TaskPath '\' -TaskName $name -Action $action }
            if (!$task.Settings.Enabled) { $null = Enable-ScheduledTask -TaskPath '\' -TaskName $name }
        } else {
            $null = Register-PortableStartupTask $name $action
            $rollback[$name] = $null
        }
    }
    $applyingTouchpad = $true
    Set-PortableTouchpadSettings $record.Applied
} catch {
    try {
        if ($applyingTouchpad) { Set-PortableTouchpadSettings $before }
    } finally {
        foreach ($name in $rollback.Keys) {
            if ($rollback[$name]) {
                $null = Register-ScheduledTask -TaskPath '\' -TaskName $name -Xml $rollback[$name] -Force
            } else {
                Unregister-ScheduledTask -TaskPath '\' -TaskName $name -Confirm:$false
            }
        }
    }
    throw
}
if (!$NoStart) {
    foreach ($name in $actions.Keys) {
        $task = Get-ScheduledTask -TaskPath '\' -TaskName $name
        if ($task.State -ne 'Running') { Start-ScheduledTask -InputObject $task }
    }
}
Write-Host "Restored startup for $Root."
