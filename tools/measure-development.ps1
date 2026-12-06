[CmdletBinding()]
param([ValidateSet("release", "dist")][string]$BuildProfile = "release")

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
$metadataText = cargo metadata --locked --no-deps --format-version 1
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$metadata = $metadataText | ConvertFrom-Json
$binary = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/$BuildProfile/fairplay-shell-development.exe"
if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) { throw "Windows $BuildProfile development shell is missing." }
$directory = Join-Path $repo "out/validation"
New-Item -ItemType Directory -Force -Path $directory | Out-Null
$stdout = Join-Path $directory "idle-shell.stdout.log"
$stderr = Join-Path $directory "idle-shell.stderr.log"
function Read-MeasurementLog([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { return "" }
    $stream = [System.IO.FileStream]::new($path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete)
    try {
        if ($stream.Length -gt 1048576) { throw "Development measurement log exceeded its bound." }
        $reader = [System.IO.StreamReader]::new($stream)
        try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
}
$samples = [System.Collections.Generic.List[object]]::new()
$report = [ordered]@{
    scope = "Development shell with offline smoke document, after verified WebView2 readiness"
    build_profile = $BuildProfile
    production_application = $false
    csharp_comparison_measured = $false
    webview2_child_memory_included = $false
    watchdog_memory_included = $false
    warmup_after_ready_seconds = 3
    sample_interval_milliseconds = 500
    shell_bytes = (Get-Item -LiteralPath $binary).Length
    shell_sha256 = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
    ready_observed = $false
    cleanup_confirmed = $false
    completed = $false
    samples = $samples
}
$process = $null
$failure = $null
try {
    $process = Start-Process -FilePath $binary -ArgumentList "--measure-idle" -WorkingDirectory $repo -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $elapsed = [System.Diagnostics.Stopwatch]::StartNew()
    $readyAt = $null
    while (-not $process.HasExited) {
        if ($elapsed.Elapsed.TotalSeconds -gt 65) { throw "Development memory measurement timed out." }
        $log = Read-MeasurementLog $stdout
        if ($null -eq $readyAt -and $log.Contains("FAIRPLAY_IDLE_READY")) {
            $readyAt = $elapsed.Elapsed.TotalSeconds
            $report.ready_observed = $true
        }
        if ($null -ne $readyAt) {
            $sinceReady = $elapsed.Elapsed.TotalSeconds - $readyAt
            if ($sinceReady -ge 3 -and $sinceReady -le 13) {
                $process.Refresh()
                if (-not $process.HasExited) {
                    $samples.Add([ordered]@{
                        seconds_after_ready = [Math]::Round($sinceReady, 3)
                        private_bytes = $process.PrivateMemorySize64
                        working_set_bytes = $process.WorkingSet64
                        handles = $process.HandleCount
                        threads = $process.Threads.Count
                    })
                }
            }
        }
        Start-Sleep -Milliseconds 500
        $process.Refresh()
    }
    $process.WaitForExit()
    $report.exit_code = $process.ExitCode
    $finalLog = Read-MeasurementLog $stdout
    $report.cleanup_confirmed = $finalLog.Contains("Private profile cleanup passed.")
    if ($process.ExitCode -ne 0 -or -not $report.ready_observed -or -not $report.cleanup_confirmed -or $samples.Count -lt 10) {
        throw "Development memory measurement did not complete its readiness, sampling and cleanup gates."
    }
    $private = @($samples | ForEach-Object { $_.private_bytes } | Sort-Object)
    $working = @($samples | ForEach-Object { $_.working_set_bytes } | Sort-Object)
    $middle = [int][Math]::Floor($samples.Count / 2)
    $report.private_bytes_median = if ($samples.Count % 2 -eq 0) { ($private[$middle - 1] + $private[$middle]) / 2 } else { $private[$middle] }
    $report.private_bytes_max = $private[-1]
    $report.working_set_bytes_median = if ($samples.Count % 2 -eq 0) { ($working[$middle - 1] + $working[$middle]) / 2 } else { $working[$middle] }
    $report.working_set_bytes_max = $working[-1]
    $report.sample_count = $samples.Count
    $report.completed = $true
    if ($env:GITHUB_STEP_SUMMARY) {
        "Development offline shell only: median private bytes $($report.private_bytes_median); median working set bytes $($report.working_set_bytes_median). WebView2/helper totals and equivalent C# measurements are not included; this does not establish the production RAM target." | Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY
    }
} catch {
    $failure = $_
} finally {
    try {
        if ($null -ne $process) {
            try {
                if (-not $process.HasExited) {
                    $null = $process.CloseMainWindow()
                    if (-not $process.WaitForExit(10000)) {
                        $process.Kill()
                        $process.WaitForExit(5000) | Out-Null
                    }
                }
            } finally {
                $process.Dispose()
            }
        }
    } catch {
        if ($null -eq $failure) { $failure = $_ }
    } finally {
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $directory "development-memory.json") -Encoding utf8
    }
}
if ($null -ne $failure) { throw $failure }
