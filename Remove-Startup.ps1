#Requires -Version 7.2
[CmdletBinding(SupportsShouldProcess)]
param([string] $Root = (Join-Path $env:LOCALAPPDATA KomoDesk))
$ErrorActionPreference = 'Stop'
$rootPath = [IO.Path]::GetFullPath($Root)
$runtime = Join-Path $rootPath runtime
$log = Join-Path $rootPath 'previous-touchpad.json'
if (!(Test-Path -LiteralPath $log)) { throw 'The installation record was not found.' }
$previous = Get-Content -LiteralPath $log -Raw | ConvertFrom-Json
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
$touchpad = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad'
$current = (Get-ItemProperty -LiteralPath $touchpad -Name FourFingerSlideEnabled -ErrorAction SilentlyContinue).FourFingerSlideEnabled
if ($null -ne $current -and $current -eq 0) {
    if ($null -eq $previous.FourFingerSlideEnabled) {
        Remove-ItemProperty -LiteralPath $touchpad -Name FourFingerSlideEnabled
    } else {
        Set-ItemProperty -LiteralPath $touchpad -Name FourFingerSlideEnabled -Value $previous.FourFingerSlideEnabled
    }
}
Write-Host "Disabled the portable desktop. Files remain at $rootPath."
