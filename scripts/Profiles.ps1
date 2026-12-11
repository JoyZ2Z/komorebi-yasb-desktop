function Find-ExistingFile {
    param([string[]] $Candidates)
    $Candidates | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) } | Select-Object -First 1
}

function New-PinnedApps {
    param([string] $Directory)
    Add-Type -AssemblyName System.Drawing
    $shell = New-Object -ComObject WScript.Shell
    $startApps = @(Get-StartApps -ErrorAction SilentlyContinue)
    $program32 = [Environment]::GetFolderPath('ProgramFilesX86')
    $catalog = @(
        @{ Key='onecommander'; Name='One Commander'; Label='OC'; Pattern='(?i)one\s*commander'; Paths=@(
            "$env:LOCALAPPDATA/Programs/OneCommander/OneCommander.exe", "$env:ProgramFiles/OneCommander/OneCommander.exe") }
        @{ Key='vscode'; Name='Visual Studio Code'; Label='VS'; Pattern='(?i)^Visual Studio Code$'; Paths=@(
            "$env:LOCALAPPDATA/Programs/Microsoft VS Code/Code.exe", "$env:ProgramFiles/Microsoft VS Code/Code.exe") }
        @{ Key='terminal'; Name='PowerShell 7'; Label='PS'; Pattern='(?!)'; Paths=@("$PSHOME/pwsh.exe") }
        @{ Key='edge'; Name='Microsoft Edge'; Label='E'; Pattern='(?i)^Microsoft Edge$'; Paths=@(
            "$program32/Microsoft/Edge/Application/msedge.exe", "$env:ProgramFiles/Microsoft/Edge/Application/msedge.exe"); Arguments='--profile-directory=Default' }
        @{ Key='codex'; Name='Codex'; Label='Cx'; Pattern='(?i)^Codex$'; Paths=@("$env:LOCALAPPDATA/Programs/Codex/Codex.exe") }
    )
    foreach ($entry in $catalog) {
        $app = $startApps | Where-Object Name -match $entry.Pattern | Select-Object -First 1
        $exe = Find-ExistingFile $entry.Paths
        if (!$exe -and !$app) { continue }
        $link = $shell.CreateShortcut((Join-Path $Directory "$($entry.Key).lnk"))
        if ($exe) {
            $link.TargetPath = $exe
            $link.WorkingDirectory = Split-Path $exe
            if ($entry.Arguments) { $link.Arguments = $entry.Arguments }
        } else {
            $link.TargetPath = Join-Path $env:WINDIR explorer.exe
            $link.Arguments = "shell:AppsFolder\$($app.AppID)"
        }
        $link.Save()

        $iconName = ''
        if ($exe) {
            try {
                $icon = [Drawing.Icon]::ExtractAssociatedIcon($exe)
                if ($icon) {
                    $bitmap = $icon.ToBitmap()
                    try {
                        $iconName = "$($entry.Key).png"
                        $bitmap.Save((Join-Path $Directory $iconName), [Drawing.Imaging.ImageFormat]::Png)
                    } finally { $bitmap.Dispose(); $icon.Dispose() }
                }
            } catch { $iconName = '' }
        } elseif ($app.AppID -like '*!*') {
            try {
                $family,$appId = $app.AppID.Split('!')
                $package = Get-AppxPackage | Where-Object PackageFamilyName -eq $family | Select-Object -First 1
                if ($package) {
                    $manifest = Get-AppxPackageManifest -Package $package
                    $visual = $manifest.Package.Applications.Application | Where-Object Id -eq $appId | Select-Object -First 1
                    if ($visual.VisualElements.Square44x44Logo) {
                        $logoPath = Join-Path $package.InstallLocation $visual.VisualElements.Square44x44Logo
                        $logoDir = Split-Path $logoPath
                        $stem = [IO.Path]::GetFileNameWithoutExtension($logoPath)
                        $logo = Find-ExistingFile @($logoPath, "$logoDir/$stem.targetsize-32.png", "$logoDir/$stem.targetsize-24.png", "$logoDir/$stem.scale-100.png")
                        if ($logo) {
                            $iconName = "$($entry.Key).png"
                            Copy-Item -LiteralPath $logo -Destination (Join-Path $Directory $iconName)
                        }
                    }
                }
            } catch { $iconName = '' }
        }
        [ordered]@{ name=$entry.Name; label=$entry.Label; icon=$iconName; shortcut="$($entry.Key).lnk" }
    }
}

function Write-DesktopProfiles {
    param([string] $Repo, [string] $Stage, [string] $Root, [string] $LxMusicExe)
    $profiles = Join-Path $Stage profiles
    Copy-Item -LiteralPath "$Repo/templates/komorebi","$Repo/templates/yasb" -Destination $profiles -Recurse
    $pins = @(New-PinnedApps (Join-Path $profiles 'yasb/widgets/PinnedApps'))
    $pinJson = ConvertTo-Json -InputObject $pins -Compress
    $lx = Find-ExistingFile @($LxMusicExe, "$env:LOCALAPPDATA/Programs/lx-music-desktop/lx-music-desktop.exe", "$env:ProgramFiles/lx-music-desktop/lx-music-desktop.exe")
    if ($LxMusicExe -and !$lx) { throw 'The LX Music executable supplied with -LxMusicExe was not found.' }
    $lxUri = if ($lx) { [uri]::new((Resolve-Path -LiteralPath $lx).Path).AbsoluteUri } else { '' }
    $tokens = @{
        '@@BIN@@' = Join-Path $Root 'runtime/bin'
        '@@RUNTIME@@' = Join-Path $Root runtime
        '@@KOMO_PROFILE@@' = Join-Path $Root 'profiles/komorebi'
        '@@PWSH@@' = Join-Path $PSHOME pwsh.exe
        '@@WINDOWS@@' = $env:WINDIR
        '@@LX_MUSIC_URI@@' = $lxUri
        '@@PINNED_APPS@@' = $pinJson
    }
    foreach ($file in Get-ChildItem -LiteralPath $profiles -Recurse -File |
        Where-Object { $_.Name -eq 'whkdrc' -or $_.Extension -in '.qml','.ps1','.yaml','.json' }) {
        $text = [IO.File]::ReadAllText($file.FullName)
        foreach ($token in $tokens.Keys) {
            $value = $tokens[$token]
            if ($token -notin '@@LX_MUSIC_URI@@','@@PINNED_APPS@@') {
                $value = $value.Replace('\','/')
                if ($file.Name -eq 'whkdrc') { $value = $value.Replace("'","''") }
            }
            $text = $text.Replace($token, $value)
        }
        if ($text -match '@@[A-Z_]+@@') { throw "An unresolved template variable remains in $($file.Name)." }
        [IO.File]::WriteAllText($file.FullName, $text)
        if ($file.Extension -eq '.json') { $null = $text | ConvertFrom-Json }
    }
}
