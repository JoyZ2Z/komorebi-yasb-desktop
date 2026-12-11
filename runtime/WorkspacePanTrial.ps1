#Requires -Version 7.2
[CmdletBinding()]
param(
    [ValidateSet('Start','Stop','Health','ReloadHotkeys')][string] $Mode = 'Start',
    [switch] $ManagedStartup,
    [switch] $ManagedCleanup,
    [string] $ManagedResult
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
. "$root/scripts/Native.ps1"

$bin = Join-Path $PSScriptRoot bin
$profile = Join-Path $root 'profiles/komorebi'
$daemonPath = Join-Path $bin komorebi.exe
$bridgePath = Join-Path $bin KomorebiTouchpadPan.exe
$hotkeyPath = Join-Path $bin whkd.exe
$cli = Join-Path $bin komorebic.exe
$taskHostPath = Join-Path $bin KomorebiStartup.exe

if ($Mode -eq 'Start' -and !$ManagedStartup) {
    $task = Get-ScheduledTask -TaskPath '\' -TaskName 'Komorebi DWM' -ErrorAction SilentlyContinue
    if ($task) {
        if ($task.Actions.Count -ne 1 -or $task.Actions[0].Execute -ne $taskHostPath) {
            throw 'The Komorebi DWM task belongs to a different installation.'
        }
        if ($task.State -ne 'Running') { Start-ScheduledTask -InputObject $task }
    } else {
        Start-HiddenProgram $taskHostPath | Out-Null
    }
    return
}

if ($Mode -eq 'Stop' -and !$ManagedCleanup) {
    $taskHost = Get-DesktopProcess KomorebiStartup $taskHostPath
    $stop = $null
    if ($taskHost -and [Threading.EventWaitHandle]::TryOpenExisting('Local\PortableKomorebiDesktopHalt', [ref]$stop)) {
        $null = $taskHost.Handle
        try { $null = $stop.Set() } finally { $stop.Dispose() }
        if (!$taskHost.WaitForExit(35000) -or $taskHost.ExitCode -ne 0) {
            throw 'The Komorebi startup host did not stop cleanly.'
        }
        $deadline = [DateTime]::UtcNow.AddSeconds(3)
        do {
            $task = Get-ScheduledTask -TaskPath '\' -TaskName 'Komorebi DWM' -ErrorAction SilentlyContinue
            if (!$task -or $task.Actions[0].Execute -ne $taskHostPath -or $task.State -ne 'Running') { return }
            Start-Sleep -Milliseconds 100
        } while ([DateTime]::UtcNow -lt $deadline)
        throw 'The Komorebi DWM task is still running.'
    }
}

$env:KOMOREBI_CONFIG_HOME = $profile
$env:WHKD_CONFIG_HOME = $profile
$env:Path = "$bin;$PSHOME;$env:Path"
$env:RUST_LOG = 'warn'
$env:KOMOREBI_TRIAL_LOG_DIR = Join-Path $root logs
$null = New-Item -ItemType Directory -Path $env:KOMOREBI_TRIAL_LOG_DIR -Force

$mutex = [Threading.Mutex]::new($false, 'Local\PortableKomorebiDesktopLifecycle')
$locked = $false
$newDaemon = $null
$newKeys = $null
$newBridge = $null
try {
    try { $locked = $mutex.WaitOne(15000) } catch [Threading.AbandonedMutexException] { $locked = $true }
    if (!$locked) { throw 'Another desktop startup operation is still running.' }

    $daemon = Get-DesktopProcess komorebi $daemonPath
    $hotkeys = Get-DesktopProcess whkd $hotkeyPath
    $bridge = Get-DesktopProcess KomorebiTouchpadPan $bridgePath
    if ($Mode -eq 'Health') {
        if (!$daemon -or !$hotkeys -or !$bridge) { throw 'Komorebi, whkd or the gesture bridge is missing.' }
        $state = Invoke-HiddenProgram $cli @('state') | ConvertFrom-Json
        $null = Invoke-HiddenProgram $bridgePath @('--self-test-link')
        [pscustomobject]@{
            Komorebi = $daemon.Id
            whkd = $hotkeys.Id
            Touchpad = $bridge.Id
            Workspaces = @($state.monitors.elements[0].workspaces.elements).Count
        }
        return
    }
    if ($Mode -eq 'Stop') {
        if ($bridge) {
            $null = Invoke-HiddenProgram $bridgePath @('--stop')
            if (!$bridge.WaitForExit(5000)) { throw 'The gesture bridge did not stop.' }
        }
        if ($hotkeys) {
            Stop-Process -InputObject $hotkeys
            if (!$hotkeys.WaitForExit(3000)) { throw 'whkd did not stop.' }
        }
        if ($daemon) {
            $null = Invoke-HiddenProgram $cli @('stop')
            if (!$daemon.WaitForExit(10000)) { throw 'Komorebi did not stop.' }
        }
        return
    }

    if ($Mode -eq 'ReloadHotkeys') {
        if (!$ManagedStartup -or !$daemon -or !$bridge) { throw 'Use Alt+O to reload the running hotkeys.' }
        if ($hotkeys) {
            Stop-Process -InputObject $hotkeys
            if (!$hotkeys.WaitForExit(3000)) { throw 'whkd did not stop for reload.' }
        }
        $newKeys = Start-HiddenProgram $hotkeyPath @("--config=$profile/whkdrc")
        [IO.File]::WriteAllText($ManagedResult, [string]$newKeys.Id)
        return
    }

    if (!$daemon) {
        $newDaemon = Start-HiddenProgram $daemonPath @("--config=$profile/komorebi.json", '--workspace-animation')
        $daemon = $newDaemon
    }
    $ready = $false
    $deadline = [DateTime]::UtcNow.AddSeconds(18)
    do {
        if ($daemon.HasExited) { throw "Komorebi exited with code $($daemon.ExitCode)." }
        try {
            $state = Invoke-HiddenProgram $cli @('state') -TimeoutMs 1000 | ConvertFrom-Json
            $ready = $state.monitors.elements.Count -gt 0
        } catch {
            Start-Sleep -Milliseconds 150
        }
    } until ($ready -or [DateTime]::UtcNow -ge $deadline)
    if (!$ready) { throw 'Komorebi did not respond on its control socket.' }

    if ($newDaemon) {
        $null = Invoke-HiddenProgram $cli @('animation-duration','175')
        $null = Invoke-HiddenProgram $cli @('animation-duration','140','--animation-type','movement')
        $null = Invoke-HiddenProgram $cli @('animation-duration','140','--animation-type','transparency')
    }
    if (!$hotkeys) { $newKeys = Start-HiddenProgram $hotkeyPath @("--config=$profile/whkdrc") }
    if (!$bridge) {
        $newBridge = Start-HiddenProgram $bridgePath
        if ($newBridge.WaitForExit(300)) { throw 'The gesture bridge exited during startup.' }
    }
    if ($newKeys -and $newKeys.HasExited) { throw 'whkd exited during startup.' }
    $null = Invoke-HiddenProgram $bridgePath @('--self-test-link')
    if ($newKeys) { $hotkeys = $newKeys }
    if ($newBridge) { $bridge = $newBridge }
    [IO.File]::WriteAllText($ManagedResult, "$($daemon.Id),$($hotkeys.Id),$($bridge.Id)")
} catch {
    "[{0:o}] {1}" -f [DateTime]::Now, $_.Exception.Message |
        Add-Content -LiteralPath "$root/logs/komorebi-startup-errors.txt"
    if ($newBridge -and !$newBridge.HasExited) {
        try { $null = Invoke-HiddenProgram $bridgePath @('--stop') } catch { Write-Warning $_ }
    }
    if ($newKeys -and !$newKeys.HasExited) { Stop-Process -InputObject $newKeys }
    if ($newDaemon -and !$newDaemon.HasExited) {
        try { $null = Invoke-HiddenProgram $cli @('stop') } catch { Write-Warning $_ }
    }
    throw
} finally {
    if ($locked) { $mutex.ReleaseMutex() }
    $mutex.Dispose()
}
