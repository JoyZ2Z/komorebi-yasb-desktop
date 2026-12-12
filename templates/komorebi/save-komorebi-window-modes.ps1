#Requires -Version 7.0
[CmdletBinding()]
param([Parameter(Mandatory)][string] $ConfigPath)

$ErrorActionPreference = 'Stop'
$ConfigPath = [IO.Path]::GetFullPath($ConfigPath)
$utf8 = [Text.UTF8Encoding]::new($false, $true)

function Replace-RuleText {
    param([string] $Source, [string] $Before, [string] $After)
    $index = $Source.IndexOf($Before, [StringComparison]::Ordinal)
    if ($index -lt 0 -or $Source.IndexOf($Before, $index + $Before.Length, [StringComparison]::Ordinal) -ge 0) {
        throw 'Expected a single matching rule in the configuration.'
    }
    $Source.Remove($index, $Before.Length).Insert($index, $After)
}

$inputReader = [IO.StreamReader]::new([Console]::OpenStandardInput(), $utf8)
try {
    $decisions = $inputReader.ReadToEnd() | ConvertFrom-Json -AsHashtable
} finally {
    $inputReader.Dispose()
}
if ($decisions -isnot [Collections.IDictionary] -or $decisions.Count -eq 0) {
    throw 'Expected a batch of window mode decisions.'
}

$hostExe = 'ApplicationFrameHost.exe'
$drawboardExe = 'Db.App.exe'
foreach ($entry in $decisions.GetEnumerator()) {
    if ($entry.Key -notmatch '^[^/\\]+\.exe$' -or $entry.Key -ieq $hostExe -or $entry.Value -isnot [bool]) {
        throw 'Invalid executable or mode in the saved window batch.'
    }
}

$mutex = [Threading.Mutex]::new($false, 'Local\KomorebiRememberWindowMode')
$locked = $false
try {
    try { $locked = $mutex.WaitOne(1200) } catch [Threading.AbandonedMutexException] { $locked = $true }
    if (-not $locked) { throw 'Window mode settings are busy.' }

    $source = [IO.File]::ReadAllText($ConfigPath, $utf8)
    $config = $source | ConvertFrom-Json -Depth 100
    $allowlist = @($config.floating_applications[0])
    if ($allowlist.Count -eq 0 -or -not ($allowlist.id -ccontains $hostExe) -or
        @($allowlist | Where-Object { $_.kind -cne 'Exe' -or $_.matching_strategy -cne 'DoesNotEqual' }).Count -ne 0) {
        throw 'Could not identify the existing inverse allowlist.'
    }

    $updated = $allowlist
    $drawboardMode = $null
    foreach ($entry in $decisions.GetEnumerator()) {
        $exe = $entry.Key
        $tiled = $entry.Value
        if ($exe -ieq $drawboardExe) {
            $exe = $drawboardExe
            $drawboardMode = $tiled
        }
        if ($tiled -and -not ($updated.id -ccontains $exe)) {
            $updated += [pscustomobject][ordered]@{kind='Exe'; id=$exe; matching_strategy='DoesNotEqual'}
        } elseif (-not $tiled) {
            $updated = @($updated | Where-Object { $_.id -ine $exe })
        }
    }

    $doc = [System.Text.Json.JsonDocument]::Parse($source)
    try {
        $rawRules = @($doc.RootElement.GetProperty('floating_applications').EnumerateArray())
        $nl = if ($source.Contains("`r`n")) { "`r`n" } else { "`n" }
        $rendered = $source
        if (($updated.id -join "`0") -cne ($allowlist.id -join "`0")) {
            $lines = $updated | ForEach-Object { '      ' + (ConvertTo-Json -InputObject $_ -Compress) }
            $newRule = '[' + $nl + ($lines -join (',' + $nl)) + $nl + '    ]'
            $rendered = Replace-RuleText $rendered $rawRules[0].GetRawText() $newRule
        }
        if ($null -ne $drawboardMode) {
            $frameRule = @($config.floating_applications[1])
            if ($frameRule.Count -notin 1,2 -or $frameRule[0].kind -cne 'Exe' -or
                $frameRule[0].id -cne $hostExe -or $frameRule[0].matching_strategy -cne 'Equals' -or
                ($frameRule.Count -eq 2 -and ($frameRule[1].kind -cne 'Title' -or
                    $frameRule[1].id -cne 'Drawboard PDF' -or $frameRule[1].matching_strategy -cne 'DoesNotContain'))) {
                throw 'Could not identify the existing Drawboard frame rule.'
            }
            if (($frameRule.Count -eq 2) -ne $drawboardMode) {
                $lines = @('      {"kind":"Exe","id":"ApplicationFrameHost.exe","matching_strategy":"Equals"}')
                if ($drawboardMode) { $lines += '      {"kind":"Title","id":"Drawboard PDF","matching_strategy":"DoesNotContain"}' }
                $newRule = '[' + $nl + ($lines -join (',' + $nl)) + $nl + '    ]'
                $rendered = Replace-RuleText $rendered $rawRules[1].GetRawText() $newRule
            }
        }
    } finally {
        $doc.Dispose()
    }

    if ($rendered -ceq $source) { return }
    $null = $rendered | ConvertFrom-Json -Depth 100
    $temp = $ConfigPath + '.mode-memory-' + [Guid]::NewGuid().ToString('N') + '.tmp'
    try {
        [IO.File]::WriteAllText($temp, $rendered, $utf8)
        if ([IO.File]::ReadAllText($ConfigPath, $utf8) -cne $source) { throw 'The configuration was edited concurrently.' }
        [IO.File]::Replace($temp, $ConfigPath, ($ConfigPath + '.mode-memory.previous'))
    } finally {
        if ([IO.File]::Exists($temp)) { [IO.File]::Delete($temp) }
    }
} finally {
    if ($locked) { $mutex.ReleaseMutex() }
    $mutex.Dispose()
}
