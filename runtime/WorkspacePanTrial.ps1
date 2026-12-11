#Requires -Version 7.2
[CmdletBinding()]
param([ValidateSet('Start','Stop','Health')][string] $Mode = 'Start', [switch] $AtLogon)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
. "$root/scripts/Native.ps1"

$bin = Join-Path $PSScriptRoot bin
$profile = Join-Path $root 'profiles/komorebi'
$daemonPath = Join-Path $bin komorebi.exe
$bridgePath = Join-Path $bin KomorebiTouchpadPan.exe
$hotkeyPath = Join-Path $bin whkd.exe
$cli = Join-Path $bin komorebic.exe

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
$stopSignal = $null
$signalName = 'Local\PortableKomorebiDesktopStop'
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
        $runningSignal = $null
        if ([Threading.EventWaitHandle]::TryOpenExisting($signalName, [ref]$runningSignal)) {
            try { $null = $runningSignal.Set() } finally { $runningSignal.Dispose() }
        }
        if ($bridge) {
            $null = Invoke-HiddenProgram $bridgePath @('--stop')
            if (!$bridge.WaitForExit(5000)) { throw 'The gesture bridge did not stop.' }
        }
        if ($hotkeys) { Stop-Process -InputObject $hotkeys }
        if ($daemon) {
            $null = Invoke-HiddenProgram $cli @('stop')
            if (!$daemon.WaitForExit(10000)) { throw 'Komorebi did not stop.' }
        }
        return
    }

    if ($AtLogon) {
        Add-Type -Namespace PortableDesktop -Name Win32 -MemberDefinition @'
        [System.Runtime.InteropServices.DllImport("user32.dll")]
        public static extern System.IntPtr GetShellWindow();
'@
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        while ([PortableDesktop.Win32]::GetShellWindow() -eq [IntPtr]::Zero) {
            if ([DateTime]::UtcNow -ge $deadline) { throw 'Windows Explorer is not ready.' }
            Start-Sleep -Milliseconds 150
        }
        $stopSignal = [Threading.EventWaitHandle]::new($false, [Threading.EventResetMode]::ManualReset, $signalName)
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
    if ($AtLogon) {
        $bridgeProcess = if ($newBridge) { $newBridge } else { $bridge }
        $daemonExit = [Threading.EventWaitHandle]::new($false, [Threading.EventResetMode]::ManualReset)
        $bridgeExit = [Threading.EventWaitHandle]::new($false, [Threading.EventResetMode]::ManualReset)
        $daemonExit.SafeWaitHandle = [Microsoft.Win32.SafeHandles.SafeWaitHandle]::new($daemon.Handle, $false)
        $bridgeExit.SafeWaitHandle = [Microsoft.Win32.SafeHandles.SafeWaitHandle]::new($bridgeProcess.Handle, $false)
        $mutex.ReleaseMutex()
        $locked = $false
        try {
            if ([Threading.WaitHandle]::WaitAny(@($stopSignal,$daemonExit,$bridgeExit)) -ne 0) {
                throw 'Komorebi or the gesture bridge exited unexpectedly.'
            }
        } finally {
            $daemonExit.Dispose()
            $bridgeExit.Dispose()
        }
    }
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
    if ($stopSignal) { $stopSignal.Dispose() }
    if ($locked) { $mutex.ReleaseMutex() }
    $mutex.Dispose()
}
