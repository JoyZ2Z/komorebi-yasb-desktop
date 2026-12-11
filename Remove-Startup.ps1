#Requires -Version 7.2
[CmdletBinding(SupportsShouldProcess)]
param([string] $Root = (Join-Path $env:LOCALAPPDATA KomoDesk))
$ErrorActionPreference = 'Stop'
$rootPath = [IO.Path]::GetFullPath($Root)
$runtime = Join-Path $rootPath runtime
$log = Join-Path $rootPath 'previous-touchpad.json'
if (!(Test-Path -LiteralPath $log)) { throw 'The installation record was not found.' }
. "$PSScriptRoot/scripts/Touchpad.ps1"
$record = Get-Content -LiteralPath $log -Raw | ConvertFrom-Json -AsHashtable
$previous = if ($record.Contains('Previous')) { $record.Previous } else { $record }
$applied = if ($record.Contains('Applied')) { $record.Applied } else { @{ FourFingerSlideEnabled=0 } }
$tasks = @(
    @{ Name='Komorebi DWM'; Script='WorkspacePanTrial.ps1' },
    @{ Name='YASB Reborn'; Script='Start-Yasb.ps1' }
)
$owned = @(foreach ($target in $tasks) {
    $task = Get-ScheduledTask -TaskPath '\' -TaskName $target.Name -ErrorAction SilentlyContinue
    if (!$task) { continue }
    $expected = Join-Path $runtime $target.Script
    if ($task.Actions.Count -ne 1 -or $task.Actions[0].Arguments -notlike "*$([WildcardPattern]::Escape($expected))*") {
        throw "Task '$($task.TaskName)' belongs to a different installation."
    }
    $task
})
if (!$PSCmdlet.ShouldProcess($rootPath, 'Stop this installation, remove its logon tasks, and restore the touchpad setting')) { return }

foreach ($task in $owned) { Disable-ScheduledTask -InputObject $task | Out-Null }
$yasbTask = $owned | Where-Object TaskName -eq 'YASB Reborn'
if ($yasbTask) { Stop-ScheduledTask -InputObject $yasbTask }
$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
$yasb = Get-Process -Name yasb -ErrorAction SilentlyContinue |
    Where-Object { $_.SessionId -eq $session -and $_.Path -eq (Join-Path $rootPath 'yasb/app/yasb.exe') }
if ($yasb) { Stop-Process -InputObject $yasb }
& "$runtime/WorkspacePanTrial.ps1" -Mode Stop
foreach ($task in $owned) { Unregister-ScheduledTask -InputObject $task -Confirm:$false }
$current = Get-PortableTouchpadSettings $applied.Keys
$revert = [ordered]@{}
foreach ($name in $applied.Keys) {
    if ($null -ne $current[$name] -and $current[$name] -eq $applied[$name]) { $revert[$name] = $previous[$name] }
}
if ($revert.Count) { Set-PortableTouchpadSettings $revert }
Write-Host "Disabled the portable desktop. Files remain at $rootPath."
