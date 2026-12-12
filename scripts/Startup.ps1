function Get-PortableStartupActions([string] $Root) {
    $runtime = Join-Path $Root runtime
    [ordered]@{
        'Komorebi DWM' = New-ScheduledTaskAction -Execute (Join-Path $runtime 'bin/KomorebiStartup.exe') -WorkingDirectory $runtime
        'YASB Reborn' = New-ScheduledTaskAction -Execute (Join-Path $PSHOME pwsh.exe) `
            -Argument ('-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File "{0}"' -f (Join-Path $runtime 'Start-Yasb.ps1')) `
            -WorkingDirectory $runtime
    }
}

function Get-OwnedPortableTask([string] $Root, [string] $Name) {
    $task = Get-ScheduledTask -TaskPath '\' -TaskName $Name -ErrorAction SilentlyContinue
    if (!$task) { return }
    if ($task.Actions.Count -ne 1) { throw "Task '$Name' belongs to a different installation." }
    $runtime = Join-Path $Root runtime
    $action = $task.Actions[0]
    $script = if ($Name -eq 'Komorebi DWM') { 'WorkspacePanTrial.ps1' } else { 'Start-Yasb.ps1' }
    $launcherMatches = $Name -eq 'Komorebi DWM' -and $action.Execute -eq (Join-Path $runtime 'bin/KomorebiStartup.exe')
    $scriptMatches = $action.Execute -and (Split-Path $action.Execute -Leaf) -eq 'pwsh.exe' -and
        $action.Arguments -like "*$([WildcardPattern]::Escape('"' + (Join-Path $runtime $script) + '"'))*"
    if (!($launcherMatches -or $scriptMatches)) {
        throw "Task '$Name' belongs to a different installation."
    }
    $task
}

function Register-PortableStartupTask([string] $Name, $Action) {
    $user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
    $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
    $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -StartWhenAvailable `
        -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) `
        -RestartCount 3 -RestartInterval ([TimeSpan]::FromMinutes(1))
    $settings.Priority = 4
    Register-ScheduledTask -TaskPath '\' -TaskName $Name -Action $Action -Trigger $trigger -Principal $principal -Settings $settings
}

function Assert-DesktopPayload {
    param([string] $Root, [switch] $ProfilesOnly, [switch] $Restoring)
    $required = @(
        'runtime/WorkspacePanTrial.ps1','runtime/Start-Yasb.ps1','runtime/FocusScrollingColumn.ps1',
        'scripts/Native.ps1','profiles/komorebi/komorebi.json','profiles/komorebi/whkdrc',
        'profiles/komorebi/save-komorebi-window-modes.ps1','profiles/komorebi/applications.json',
        'profiles/windows-touchpad.json','profiles/yasb/config.yaml','profiles/yasb/themes/cosmic.qml',
        'profiles/yasb/layouts/cosmic-top.qml','profiles/yasb/shared/CosmicButton.qml',
        'profiles/yasb/shared/CosmicMenu.qml','profiles/yasb/actions/Open-QuickSettings.ps1',
        'profiles/yasb/widgets/Taskbar/TaskbarPreview.qml'
    )
    if (!$ProfilesOnly) {
        $required += @('yasb/app/yasb.exe','yasb/app/lib/library.zip')
        foreach ($name in 'KomorebiStartup','komorebi','komorebic','komorebic-no-console','whkd','KomorebiTouchpadPan',
            'komorebi-empty-workspace','komorebi-remember-float','komorebi-window-action') {
            $required += "runtime/bin/$name.exe"
        }
    }
    if ($Restoring) { $required += 'previous-touchpad.json' }
    $config = Join-Path $Root 'profiles/yasb/config.yaml'
    if (Test-Path -LiteralPath $config) {
        foreach ($line in Get-Content -LiteralPath $config) {
            if ($line -match '^\s*-\s*([a-zA-Z0-9_]+)\s*$') {
                $required += "profiles/yasb/widgets/$($Matches[1])/$($Matches[1]).qml"
            }
        }
    }
    $missing = @($required | Where-Object {
        $file = Get-Item -LiteralPath (Join-Path $Root $_) -ErrorAction SilentlyContinue
        !$file -or $file.PSIsContainer -or !$file.Length
    })
    if ($missing.Count) { throw "Incomplete desktop payload. Missing or empty files: $($missing -join ', ')" }
    $null = Get-Content -LiteralPath "$Root/profiles/komorebi/komorebi.json" -Raw | ConvertFrom-Json -AsHashtable
    if (!$ProfilesOnly) {
        $zip = [IO.Compression.ZipFile]::OpenRead("$Root/yasb/app/lib/library.zip")
        try {
            foreach ($module in 'komorebi/event_listener','komorebi/workspaces','systray/model') {
                if (!$zip.GetEntry("core/services/$module.pyc")) { throw "Missing YASB module $module" }
            }
        } finally { $zip.Dispose() }
    }
}

function Wait-DesktopReady([string] $Root) {
    # Only used after install/restore. The running desktop has no health-check timer.
    . "$Root/scripts/Native.ps1"
    $log = "$Root/profiles/yasb/yasb.log"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $reason = 'waiting for supervised processes'
    while ($clock.Elapsed.TotalSeconds -lt 65) {
        $bar = Get-DesktopProcess yasb "$Root\yasb\app\yasb.exe"
        if ($bar -and (Test-Path -LiteralPath $log) -and
            (Get-Content -LiteralPath $log -Tail 400 -ErrorAction SilentlyContinue |
                Select-String -SimpleMatch "Workspace snapshot accepted for YASB pid=$($bar.Id) ")) {
            try {
                if (!(Get-DesktopProcess KomorebiStartup "$Root\runtime\bin\KomorebiStartup.exe")) { throw 'Missing supervisor' }
                $health = & "$Root/runtime/WorkspacePanTrial.ps1" -Mode Health
                if ($health.Workspaces -lt 1) { throw 'No active workspaces' }
                Write-Host "Ready. Komorebi, whkd, touchpad and YASB verified ($($health.Workspaces) workspaces)."
                return
            } catch { $reason = $_.Exception.Message }
        }
        Start-Sleep -Milliseconds 700
    }
    throw "Startup did not pass verification. $reason. Inspect $Root/logs and $log."
}
