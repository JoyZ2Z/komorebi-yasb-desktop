#Requires -Version 7.2
param([Parameter(Mandatory)][string] $Root, [switch] $Built)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/../scripts/Startup.ps1"
Assert-DesktopPayload -Root $Root -ProfilesOnly:(!$Built)
$check = Join-Path ([IO.Path]::GetTempPath()) ('desktop-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $check | Out-Null
try {
    $config = Join-Path $check 'komorebi.json'
    Copy-Item -LiteralPath "$Root/profiles/komorebi/komorebi.json" -Destination $config
    $helper = Join-Path $Root 'profiles/komorebi/save-komorebi-window-modes.ps1'
    $probe = 'ModeTest' + [guid]::NewGuid().ToString('N') + '.exe'
    foreach ($tiled in $true,$false) {
        @{ $probe = $tiled } | ConvertTo-Json -Compress |
            & "$PSHOME/pwsh.exe" -NonInteractive -NoLogo -NoProfile -WindowStyle Hidden -File $helper -ConfigPath $config
        if ($LASTEXITCODE) { throw 'Mode helper failed' }
        $content = Get-Content -Raw -LiteralPath $config
        $null = $content | ConvertFrom-Json -AsHashtable
        if ($content.Contains($probe) -ne $tiled) { throw 'Mode mismatch' }
    }
    $blocked = $false
    try { Assert-DesktopPayload -Root $check }
    catch {
        $blocked = $_.Exception.Message.Contains('save-komorebi-window-modes.ps1') -and
            $_.Exception.Message.Contains('komorebic-no-console.exe') -and
            $_.Exception.Message.Contains('profiles/yasb/config.yaml')
    }
    if (!$blocked) { throw 'Preflight failed to report missing dependencies' }
    Write-Host 'Payload, temporary rule roundtrip and incomplete installation guard passed.'
} finally {
    foreach ($name in 'komorebi.json', 'komorebi.json.mode-memory.previous') {
        $file = Join-Path $check $name
        if (Test-Path -LiteralPath $file -PathType Leaf) { Remove-Item -LiteralPath $file }
    }
    [IO.Directory]::Delete($check)
}
