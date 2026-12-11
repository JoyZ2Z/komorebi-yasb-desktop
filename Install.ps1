#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $Root = (Join-Path $env:LOCALAPPDATA KomoDesk),
    [string] $YasbMsi,
    [string] $PythonExe,
    [string] $LxMusicExe,
    [switch] $PrepareOnly,
    [switch] $BuildOnly,
    [switch] $NoStart
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'This bundle targets Windows 11 x64.'
}
if ($PrepareOnly -and $BuildOnly) { throw 'Choose either -PrepareOnly or -BuildOnly.' }
$Root = [IO.Path]::GetFullPath($Root)
$parent = Split-Path $Root
if (-not $parent -or (Test-Path -LiteralPath $Root)) {
    throw "Choose a new installation directory. An existing path was not overwritten: $Root"
}
if ($Root.Length -gt 140) { throw 'Use a short installation directory, preferably the default.' }

. "$PSScriptRoot/scripts/Native.ps1"
. "$PSScriptRoot/scripts/Dependencies.ps1"
. "$PSScriptRoot/scripts/Profiles.ps1"
. "$PSScriptRoot/scripts/Touchpad.ps1"
$taskNames = @('Komorebi DWM','YASB Reborn')
$shouldRegister = !$PrepareOnly -and !$BuildOnly
if ($shouldRegister) {
    foreach ($name in $taskNames) {
        if (Get-ScheduledTask -TaskPath '\' -TaskName $name -ErrorAction SilentlyContinue) {
            throw "Task '$name' already exists. Remove or migrate the previous installation first."
        }
    }
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    if (Get-Process -Name komorebi,yasb,whkd,KomorebiTouchpadPan -ErrorAction SilentlyContinue | Where-Object SessionId -eq $session) {
        throw 'Close existing Komorebi, YASB, whkd and gesture bridge instances first.'
    }
}

$stage = Join-Path $parent ('kd-' + [guid]::NewGuid().ToString('N').Substring(0,8))
$cache = Join-Path $parent 'KomoDesk-build-cache'
$null = New-Item -ItemType Directory -Path "$stage/runtime/bin","$stage/profiles","$stage/scripts","$stage/yasb/app","$stage/fonts" -Force
Copy-Item -LiteralPath "$PSScriptRoot/runtime/WorkspacePanTrial.ps1","$PSScriptRoot/runtime/TouchpadPan.cs","$PSScriptRoot/runtime/Start-Yasb.ps1","$PSScriptRoot/runtime/FocusScrollingColumn.ps1" -Destination "$stage/runtime"
Copy-Item -LiteralPath "$PSScriptRoot/scripts/Native.ps1" -Destination "$stage/scripts"
Copy-Item -LiteralPath "$PSScriptRoot/templates/windows-touchpad.json" -Destination "$stage/profiles"
try {
    Write-DesktopProfiles $PSScriptRoot $stage $Root $LxMusicExe
    if (!$PrepareOnly) {
        $null = New-Item -ItemType Directory -Path $cache -Force
        Write-Host 'Building the frozen Komorebi source...'
        Build-Komorebi $PSScriptRoot $cache "$stage/runtime/bin"
        Install-Hotkeys $cache "$stage/runtime/bin"
        $compiler = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
        $bridgeSource = Join-Path $stage 'runtime/TouchpadPan.cs'
        $bridgeExe = Join-Path $stage 'runtime/bin/KomorebiTouchpadPan.exe'
        & $compiler /nologo /target:winexe /optimize+ /r:System.Windows.Forms.dll "/out:$bridgeExe" $bridgeSource
        if ($LASTEXITCODE -ne 0) { throw 'The touchpad bridge build failed.' }
        $null = Invoke-HiddenProgram $bridgeExe @('--self-test')
        Write-Host 'Staging YASB 3.0.0 Dev 6c57d5f0...'
        Install-YasbRuntime $cache "$stage/yasb/app" $YasbMsi $PythonExe
        Get-DesktopFonts $cache "$stage/fonts"
    }
    Move-Item -LiteralPath $stage -Destination $Root
} catch {
    Write-Warning "Setup stopped. The staging directory for inspection is $stage."
    throw
}

if (!$shouldRegister) {
    Write-Host "Staged at $Root"
    return
}

Install-DesktopFonts "$Root/fonts"
$touchpadSettings = Get-Content -LiteralPath "$Root/profiles/windows-touchpad.json" -Raw | ConvertFrom-Json -AsHashtable
$previousTouchpad = Get-PortableTouchpadSettings $touchpadSettings.Keys
[ordered]@{ Previous=$previousTouchpad; Applied=$touchpadSettings } |
    ConvertTo-Json | Set-Content -LiteralPath "$Root/previous-touchpad.json"

$user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $user
$options = @{
    MultipleInstances = 'IgnoreNew'
    StartWhenAvailable = $true
    AllowStartIfOnBatteries = $true
    DontStopIfGoingOnBatteries = $true
    ExecutionTimeLimit = [TimeSpan]::Zero
    RestartCount = 3
    RestartInterval = [TimeSpan]::FromMinutes(1)
}
$settings = New-ScheduledTaskSettingsSet @options
$pwshPath = Join-Path $PSHOME pwsh.exe
$prefix = '-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File'
$komoArgs = '{0} "{1}" -Mode Start -AtLogon' -f $prefix, (Join-Path $Root 'runtime/WorkspacePanTrial.ps1')
$yasbArgs = '{0} "{1}"' -f $prefix, (Join-Path $Root 'runtime/Start-Yasb.ps1')
$komoAction = New-ScheduledTaskAction -Execute $pwshPath -Argument $komoArgs -WorkingDirectory "$Root/runtime"
$yasbAction = New-ScheduledTaskAction -Execute $pwshPath -Argument $yasbArgs -WorkingDirectory "$Root/runtime"
$registered = [Collections.Generic.List[string]]::new()
$applyingTouchpad = $false
try {
    $null = Register-ScheduledTask -TaskName $taskNames[0] -Action $komoAction -Trigger $trigger -Principal $principal -Settings $settings
    $registered.Add($taskNames[0])
    $null = Register-ScheduledTask -TaskName $taskNames[1] -Action $yasbAction -Trigger $trigger -Principal $principal -Settings $settings
    $registered.Add($taskNames[1])
    $applyingTouchpad = $true
    Set-PortableTouchpadSettings $touchpadSettings
} catch {
    try {
        if ($applyingTouchpad) { Set-PortableTouchpadSettings $previousTouchpad }
    } finally {
        foreach ($name in $registered) { Unregister-ScheduledTask -TaskName $name -Confirm:$false }
    }
    throw
}
Write-Host "Installed at $Root"
if (!$NoStart) {
    Start-ScheduledTask -TaskName $taskNames[0]
    Start-ScheduledTask -TaskName $taskNames[1]
}
