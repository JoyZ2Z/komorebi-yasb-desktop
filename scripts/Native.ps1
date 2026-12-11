function Start-HiddenProgram {
    param(
        [Parameter(Mandatory)][string] $File,
        [string[]] $Arguments = @(),
        [string] $Directory = (Split-Path $File),
        [switch] $Capture
    )
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WorkingDirectory = $Directory
    $info.RedirectStandardOutput = $Capture
    $info.RedirectStandardError = $Capture
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    [Diagnostics.Process]::Start($info)
}

function Invoke-HiddenProgram {
    param(
        [Parameter(Mandatory)][string] $File,
        [string[]] $Arguments = @(),
        [int] $TimeoutMs = 5000,
        [int[]] $SuccessCodes = @(0)
    )
    $process = Start-HiddenProgram $File $Arguments -Capture
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit($TimeoutMs)) {
            $process.Kill()
            throw "$(Split-Path $File -Leaf) timed out."
        }
        if ($process.ExitCode -notin $SuccessCodes) {
            throw "$(Split-Path $File -Leaf) exited with $($process.ExitCode). $($stderr.Result.Trim()) $($stdout.Result.Trim())"
        }
        $stdout.Result
    } finally {
        $process.Dispose()
    }
}

function Get-DesktopProcess {
    param([Parameter(Mandatory)][string] $Name, [Parameter(Mandatory)][string] $ExpectedPath)
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $running = @(Get-Process -Name $Name -ErrorAction SilentlyContinue | Where-Object SessionId -eq $session)
    if ($running.Count -gt 1 -or ($running.Count -eq 1 -and $running[0].Path -ne $ExpectedPath)) {
        throw "Another $Name instance is active in this desktop session. Close it before starting this installation."
    }
    if ($running.Count -eq 1) { $running[0] }
}
