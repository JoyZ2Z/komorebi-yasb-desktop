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
    Register-ScheduledTask -TaskPath '\' -TaskName $Name -Action $Action -Trigger $trigger -Principal $principal -Settings $settings
}
