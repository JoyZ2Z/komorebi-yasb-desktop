[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('left','right')]
    [string] $Direction
)

$cli = Join-Path $PSScriptRoot 'bin/komorebic.exe'
& $cli focus $Direction
if ($LASTEXITCODE -ne 0) { return }

$stateOutput = & $cli state
if ($LASTEXITCODE -ne 0) { return }
$state = ($stateOutput -join [Environment]::NewLine) | ConvertFrom-Json -ErrorAction Stop

$monitorIndex = $state.monitors.focused
$monitor = $state.monitors.elements[$monitorIndex]
$workspaceIndex = $monitor.workspaces.focused
$workspace = $monitor.workspaces.elements[$workspaceIndex]
if ($workspace.layout.Default -ne 'Scrolling' -or $workspace.layer -ne 'Tiling' -or
    !$workspace.tile -or $workspace.monocle_container -or $workspace.maximized_window) { return }

$focused = $workspace.containers.focused
if ($focused -lt 0 -or $focused -ge $workspace.latest_layout.Count) { return }
$target = $workspace.latest_layout[$focused]
$workArea = $monitor.work_area_size
$rightEdge = $workArea.left + $workArea.right
if ($target.left -lt $workArea.left -or $target.left + $target.right -gt $rightEdge) {
    # The normal focus path depends on a Windows foreground event for its relayout.
    # Reapply the same layout to the exact workspace when that event leaves the tile off-screen.
    & $cli workspace-layout $monitorIndex $workspaceIndex scrolling
}
