function Get-VerifiedDownload {
    param([string] $Url, [string] $Destination, [string] $Sha256)
    $ProgressPreference = 'SilentlyContinue'
    if ($Sha256 -and (Test-Path -LiteralPath $Destination) -and (Get-FileHash -LiteralPath $Destination).Hash -eq $Sha256) { return }
    $temp = "$Destination.partial"
    Invoke-WebRequest -Uri $Url -OutFile $temp -TimeoutSec 300 -ErrorAction Stop
    if ($Sha256 -and (Get-FileHash -LiteralPath $temp).Hash -ne $Sha256) {
        throw "SHA-256 mismatch for $Url"
    }
    Move-Item -LiteralPath $temp -Destination $Destination -Force
}

function Install-WinGetPackage {
    param([string] $Id, [string[]] $Extra = @())
    $winget = Get-Command winget.exe -ErrorAction Stop
    & $winget.Source install --exact --id $Id --accept-source-agreements --accept-package-agreements @Extra
    if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne -1978335189) {
        throw "WinGet failed to install $Id (exit $LASTEXITCODE)."
    }
}

function Use-Msvc {
    $vswhere = Join-Path $env:ProgramFiles 'Microsoft Visual Studio/Installer/vswhere.exe'
    $program32 = [Environment]::GetFolderPath('ProgramFilesX86')
    if ($program32) { $vswhere = Join-Path $program32 'Microsoft Visual Studio/Installer/vswhere.exe' }
    $install = $null
    if (Test-Path -LiteralPath $vswhere) {
        $install = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    }
    if (!$install) {
        Write-Host 'Installing the MSVC C++ build tools and Windows SDK...'
        Install-WinGetPackage Microsoft.VisualStudio.2022.BuildTools @('--override','--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
        if (Test-Path -LiteralPath $vswhere) {
            $install = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        }
    }
    if (!$install) { throw 'MSVC x64 was not found after installer completion.' }
    $vc = Get-ChildItem -LiteralPath (Join-Path $install 'VC/Tools/MSVC') -Directory |
        Where-Object { $_.Name -match '^\d+(\.\d+){1,3}$' -and (Test-Path -LiteralPath "$($_.FullName)/bin/Hostx64/x64/link.exe") } |
        Sort-Object { [version]$_.Name } -Descending |
        Select-Object -First 1
    $sdk = (Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
    $sdkLib = Get-ChildItem -LiteralPath "$sdk/Lib" -Directory |
        Where-Object { (Test-Path "$($_.FullName)/ucrt/x64/ucrt.lib") -and (Test-Path "$($_.FullName)/um/x64/kernel32.lib") } |
        Sort-Object { [version]$_.Name } -Descending |
        Select-Object -First 1
    if (!$vc -or !$sdkLib) { throw 'Add the MSVC x64 tools and a Windows SDK using Visual Studio Installer.' }
    $tool = $vc.FullName
    $sdkVersion = $sdkLib.Name
    $env:Path = "$tool/bin/Hostx64/x64;$sdk/bin/$sdkVersion/x64;$env:Path"
    $env:LIB = "$tool/lib/x64;$sdk/Lib/$sdkVersion/ucrt/x64;$sdk/Lib/$sdkVersion/um/x64"
    $env:INCLUDE = "$tool/include;$sdk/Include/$sdkVersion/ucrt;$sdk/Include/$sdkVersion/um;$sdk/Include/$sdkVersion/shared"
}

function Build-Komorebi {
    param([string] $Repo, [string] $Cache, [string] $Destination)
    Use-Msvc
    $rustup = (Get-Command rustup.exe -ErrorAction SilentlyContinue).Source
    if (!$rustup) {
        $rustup = Join-Path $env:USERPROFILE '.cargo/bin/rustup.exe'
        if (!(Test-Path -LiteralPath $rustup)) { Install-WinGetPackage Rustlang.Rustup }
    }
    if (!(Test-Path -LiteralPath $rustup)) { throw 'Rustup was not found. Open a new shell and rerun setup.' }
    $toolchain = '1.96.0-x86_64-pc-windows-msvc'
    $null = & $rustup run $toolchain rustc --version 2>$null
    if ($LASTEXITCODE -ne 0) {
        & $rustup toolchain install $toolchain --profile minimal
        if ($LASTEXITCODE -ne 0) { throw 'Rust toolchain setup failed.' }
    }
    $cargo = Join-Path (Split-Path $rustup) cargo.exe
    $target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $Cache cargo }
    & $cargo "+$toolchain" build --locked --release --manifest-path "$Repo/vendor/komorebi/Cargo.toml" --target-dir $target -p komorebi -p komorebic -p komorebic-no-console --bins
    if ($LASTEXITCODE -ne 0) { throw 'The Komorebi build failed.' }
    foreach ($name in @('komorebi','komorebic','komorebic-no-console','komorebi-empty-workspace','komorebi-remember-float','komorebi-window-action')) {
        Copy-Item -LiteralPath "$target/release/$name.exe" -Destination $Destination
    }
}

function Install-Hotkeys {
    param([string] $Cache, [string] $Destination)
    $zip = Join-Path $Cache whkd.zip
    Get-VerifiedDownload 'https://github.com/LGUG2Z/whkd/releases/download/v0.2.10/whkd-0.2.10-x86_64-pc-windows-msvc.zip' $zip '1c57d2132a27e288955ed5101125cdb3c9ceb902d72b872ddbb2d7f8ad77a58d'
    Expand-Archive -LiteralPath $zip -DestinationPath "$Cache/whkd" -Force
    $exe = Get-ChildItem -LiteralPath "$Cache/whkd" -Filter 'whkd.exe' -Recurse -File | Select-Object -First 1
    if (!$exe) { throw 'No whkd.exe in the official archive.' }
    Copy-Item -LiteralPath $exe.FullName -Destination $Destination
}

function Get-YasbPython {
    param([string] $Cache, [string] $PythonExe)
    if (!$PythonExe) {
        Get-VerifiedDownload 'https://api.nuget.org/v3-flatcontainer/python/3.15.0/python.3.15.0.nupkg' "$Cache/python.zip" '2F59399A704F1B7078606ECA622992021FA4521058E25FDD09E55F8533F2A12E'
        Expand-Archive -LiteralPath "$Cache/python.zip" -DestinationPath "$Cache/python" -Force
        $PythonExe = Join-Path $Cache 'python/tools/python.exe'
    }
    & $PythonExe -c 'import struct, sys; assert sys.version_info[:2] == (3, 15) and struct.calcsize("P") == 8'
    if ($LASTEXITCODE -ne 0) { throw 'YASB needs Python 3.15 x64.' }
    (Resolve-Path -LiteralPath $PythonExe).Path
}

function Install-YasbRuntime {
    param([string] $Cache, [string] $Destination, [string] $Msi, [string] $PythonExe)
    $patchDirectory = Join-Path $PSScriptRoot '../patches/yasb'
    $PythonExe = Get-YasbPython $Cache $PythonExe
    $sourceArgs = @("$Cache/yasb-src.zip")
    try {
        $sha = '6c57d5f04035bdf2ca7da714ce5ff43fac276882'
        Get-VerifiedDownload "https://codeload.github.com/amnweb/yasb/zip/$sha" "$Cache/yasb-src.zip" 'BC8CDAEBFE00C8C8D66593124BF3E3B61BB21B7C6A7D1B78B8E367CD9CA6B8DF'
    } catch {
        if (!$Msi) { throw }
        Write-Warning 'Verified sources unavailable. Using the MSI with discrete workspace animations and without deferred widget imports.'
        $sourceArgs = @()
    }
    if ($Msi) {
        $msiPath = (Resolve-Path -LiteralPath $Msi).Path
        if ((Get-FileHash -LiteralPath $msiPath).Hash -ne 'A867DBEA66508974F16EDC10636FEA8C2F7E6DD96C54BD2A87AD6341896B1119') {
            throw 'The MSI does not match the verified YASB 6c57d5f0 installer.'
        }
        $adminTarget = Join-Path $Cache ('ym-' + [guid]::NewGuid().ToString('n').Substring(0,6))
        $null = New-Item -ItemType Directory -Path $adminTarget
        $null = Invoke-HiddenProgram "$env:WINDIR/System32/msiexec.exe" @('/a',$msiPath,'/qn',"TARGETDIR=$adminTarget") -TimeoutMs 180000
        $yasb = Get-ChildItem -LiteralPath $adminTarget -Filter yasb.exe -Recurse -File | Select-Object -First 1
        if (!$yasb) { throw 'The MSI did not contain yasb.exe.' }
        Get-ChildItem -LiteralPath $yasb.DirectoryName -Force -Exclude '*.msi' | Copy-Item -Destination $Destination -Recurse
    } else {
        Expand-Archive -LiteralPath "$Cache/yasb-src.zip" -DestinationPath "$Cache/yasb-src" -Force
        $source = Join-Path $Cache "yasb-src/yasb-$sha"
        $modules = @(
            @{ Source='event_listener.py'; Target='komorebi/event_listener.py'; Hash='236DC812D44DA1B9B6E48A630820AB23BAB1DD1038D4597486DE7F9A0D89ED24' },
            @{ Source='workspaces.py'; Target='komorebi/workspaces.py'; Hash='A2064C2E006B91B99A14DBF7285071E1B2C26251981090EEF8952D7948718A1D' },
            @{ Source='systray_model.py'; Target='systray/model.py'; Hash='3B8B78B9F1CC0D74B0638CF02372F6DF6F59254A8D664B0D88D66AE2E6E70780' }
        )
        foreach ($module in $modules) {
            $destinationModule = Join-Path $source "src/core/services/$($module.Target)"
            if ((Get-FileHash -LiteralPath $destinationModule).Hash -ne $module.Hash) {
                throw "Unexpected upstream YASB module $($module.Target)."
            }
            Copy-Item -LiteralPath "$patchDirectory/$($module.Source)" -Destination $destinationModule -Force
        }
        & $PythonExe -m venv "$Cache/yasb-venv"
        if ($LASTEXITCODE -ne 0) { throw 'Could not create the YASB build environment.' }
        $venvPython = Join-Path $Cache 'yasb-venv/Scripts/python.exe'
        & $venvPython -m pip install --disable-pip-version-check --progress-bar off --constraint "$PSScriptRoot/yasb-build-constraints.txt" "$source[packaging]"
        if ($LASTEXITCODE -ne 0) { throw 'Could not install the pinned YASB build dependencies.' }
        $settings = Join-Path $source 'src/settings.py'
        $settingsText = [IO.File]::ReadAllText($settings).Replace('RELEASE_CHANNEL = "stable"', 'RELEASE_CHANNEL = "dev-6c57d5f0"')
        [IO.File]::WriteAllText($settings, $settingsText)
        $outputDir = Join-Path $Cache ('yb-' + [guid]::NewGuid().ToString('n').Substring(0,6))
        Push-Location "$source/src"
        try {
            & $venvPython build.py build_exe --build-exe $outputDir
            if ($LASTEXITCODE -ne 0) { throw 'The YASB build failed.' }
        } finally { Pop-Location }
        Get-ChildItem -LiteralPath $outputDir -Force | Copy-Item -Destination $Destination -Recurse
    }
    if (!(Test-Path -LiteralPath "$Destination/yasb.exe")) { throw 'No YASB executable was staged.' }
    & $PythonExe "$PSScriptRoot/update-yasb-library.py" "$Destination/lib/library.zip" $patchDirectory @sourceArgs
    if ($LASTEXITCODE -ne 0) { throw 'Could not apply the desktop patches to the frozen YASB app.' }
}

function Get-DesktopFonts {
    param([string] $Cache, [string] $Destination)
    Get-VerifiedDownload 'https://github.com/ryanoasis/nerd-fonts/releases/download/v3.5.1/CascadiaCode.zip' "$Cache/CascadiaCode.zip" '1298BF92698AFA06185CF1D05E6AE05F2D8A1E8C3CB45DDF4C3035168AB342A1'
    Expand-Archive -LiteralPath "$Cache/CascadiaCode.zip" -DestinationPath "$Cache/CascadiaCode" -Force
    foreach ($name in @('Regular','Bold')) {
        $font = Get-ChildItem -LiteralPath "$Cache/CascadiaCode" -Filter "CaskaydiaCoveNerdFontPropo-$name.ttf" -Recurse -File | Select-Object -First 1
        if (!$font) { throw "The official font archive does not contain $name." }
        Copy-Item -LiteralPath $font.FullName -Destination $Destination
    }
}

function Install-DesktopFonts {
    param([string] $Source)
    $fonts = Join-Path $env:LOCALAPPDATA 'Microsoft/Windows/Fonts'
    $key = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Fonts'
    $null = New-Item -ItemType Directory -Path $fonts -Force
    if (!(Test-Path -LiteralPath $key)) { $null = New-Item -Path $key }
    Add-Type -Namespace PortableDesktop -Name FontResources -MemberDefinition @'
        [System.Runtime.InteropServices.DllImport("gdi32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
        public static extern int AddFontResource(string path);
        [System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
        public static extern bool SendNotifyMessage(System.IntPtr handle, uint message, System.IntPtr wParam, System.IntPtr lParam);
'@
    $added = $false
    foreach ($name in @('Regular','Bold')) {
        $file = "CaskaydiaCoveNerdFontPropo-$name.ttf"
        $target = Join-Path $fonts $file
        $value = "CaskaydiaCove Nerd Font Propo $name (TrueType)"
        if (!(Test-Path -LiteralPath $target)) {
            Copy-Item -LiteralPath "$Source/$file" -Destination $target
            if ([PortableDesktop.FontResources]::AddFontResource($target) -gt 0) { $added = $true }
        }
        $null = New-ItemProperty -LiteralPath $key -Name $value -Value $target -PropertyType String -Force
    }
    if ($added) {
        $null = [PortableDesktop.FontResources]::SendNotifyMessage([IntPtr]0xffff, 0x001d, [IntPtr]::Zero, [IntPtr]::Zero)
    }
}
