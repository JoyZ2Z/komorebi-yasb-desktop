param(
    [Parameter(Mandatory)][ValidateSet('Read','Write')][string]$Mode,
    [string]$Payload
)

$ErrorActionPreference = 'Stop'
$path = Join-Path (Split-Path -Parent $PSScriptRoot) 'todo.json'
if ($Mode -eq 'Read') {
    if (Test-Path -LiteralPath $path -PathType Leaf) {
        [Console]::Out.Write([IO.File]::ReadAllText($path))
    } else {
        [Console]::Out.Write('[]')
    }
} else {
    $data = ConvertFrom-Json -InputObject $Payload -AsHashtable -NoEnumerate
    if ($data -isnot [array]) { throw 'Todo data must be a JSON array.' }
    $temp = "$path.tmp"
    [IO.File]::WriteAllText($temp, $Payload)
    [IO.File]::Move($temp, $path, $true)
}
