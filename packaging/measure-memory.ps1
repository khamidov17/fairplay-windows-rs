<#
.SYNOPSIS
  Start an exe headless, wait, and read its working set (plus the msedgewebview2 processes it owns).
.EXAMPLE
  pwsh packaging/measure-memory.ps1 -Exe out/x/FairPlay.Shell.exe -Arguments "--measure-idle" -Name rust-shell
  Writes out/validation/memory-<Name>.json. When the exe prints ReadyMarker the wait starts then; without the marker
  the wait starts after ReadyTimeoutSeconds and ready_observed is false.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [string]$Arguments = "",
    [Parameter(Mandatory = $true)][string]$Name,
    [string]$ReadyMarker = "FAIRPLAY_IDLE_READY",
    [int]$ReadyTimeoutSeconds = 30,
    [int]$WarmupSeconds = 5,
    [int]$Samples = 10,
    # Kill the process at the end (a --measure-idle run exits by itself).
    [switch]$Kill
)
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$out = Join-Path $repo "out/validation"
New-Item -ItemType Directory -Force -Path $out | Out-Null
$exePath = (Resolve-Path -LiteralPath $Exe).Path
$stdout = Join-Path $out "memory-$Name.stdout.log"
$stderr = Join-Path $out "memory-$Name.stderr.log"
Remove-Item -LiteralPath $stdout, $stderr -ErrorAction SilentlyContinue

function Read-Log([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { return "" }
    $s = [System.IO.FileStream]::new($path, 'Open', 'Read', 'ReadWrite,Delete')
    try { $r = [System.IO.StreamReader]::new($s); try { return $r.ReadToEnd() } finally { $r.Dispose() } } finally { $s.Dispose() }
}
function Children([int]$parentPid) {
    # the whole tree below the host (WebView2 browser, renderer, GPU and utility processes)
    $all = Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name -ErrorAction SilentlyContinue
    $ids = [System.Collections.Generic.HashSet[int]]::new()
    $queue = [System.Collections.Generic.Queue[int]]::new()
    $queue.Enqueue($parentPid)
    while ($queue.Count -gt 0) {
        $p = $queue.Dequeue()
        foreach ($c in $all | Where-Object { $_.ParentProcessId -eq $p }) {
            if ($ids.Add([int]$c.ProcessId)) { $queue.Enqueue([int]$c.ProcessId) }
        }
    }
    return $ids
}
function Sample([System.Diagnostics.Process]$host_) {
    $host_.Refresh()
    $kids = 0L; $kidsPrivate = 0L; $count = 0
    foreach ($id in (Children $host_.Id)) {
        $p = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($p) { $kids += $p.WorkingSet64; $kidsPrivate += $p.PrivateMemorySize64; $count++ }
    }
    [ordered]@{ host_working_set = $host_.WorkingSet64; host_private = $host_.PrivateMemorySize64; handles = $host_.HandleCount
                threads = $host_.Threads.Count; children_count = $count; children_working_set = $kids; children_private = $kidsPrivate }
}
function Median($values) { $s = @($values | Sort-Object); if ($s.Count -eq 0) { return 0 }; $s[[int][math]::Floor($s.Count / 2)] }

$startArgs = @{ FilePath = $exePath; PassThru = $true; RedirectStandardOutput = $stdout; RedirectStandardError = $stderr; WorkingDirectory = (Split-Path -Parent $exePath) }
if ($Arguments) { $startArgs.ArgumentList = $Arguments }
$report = [ordered]@{ name = $Name; exe = (Split-Path -Leaf $exePath); exe_bytes = (Get-Item -LiteralPath $exePath).Length; arguments = $Arguments
                      ready_observed = $false; exited_early = $false; samples = @() }
$process = Start-Process @startArgs
try {
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    while (-not $process.HasExited -and $clock.Elapsed.TotalSeconds -lt $ReadyTimeoutSeconds) {
        if ($ReadyMarker -and (Read-Log $stdout).Contains($ReadyMarker)) { $report.ready_observed = $true; break }
        Start-Sleep -Milliseconds 250
    }
    $report.seconds_to_ready = [math]::Round($clock.Elapsed.TotalSeconds, 2)
    Start-Sleep -Seconds $WarmupSeconds
    $list = [System.Collections.Generic.List[object]]::new()
    for ($i = 0; $i -lt $Samples; $i++) {
        if ($process.HasExited) { $report.exited_early = $true; break }
        $list.Add((Sample $process))
        Start-Sleep -Milliseconds 500
    }
    $report.samples = $list
    $report.sample_count = $list.Count
    if ($list.Count -gt 0) {
        $report.host_working_set_median = Median ($list | ForEach-Object { $_.host_working_set })
        $report.host_private_median = Median ($list | ForEach-Object { $_.host_private })
        $report.children_working_set_median = Median ($list | ForEach-Object { $_.children_working_set })
        $report.children_count_median = Median ($list | ForEach-Object { $_.children_count })
        $report.total_working_set_median = Median ($list | ForEach-Object { $_.host_working_set + $_.children_working_set })
        # working sets of shared pages are counted once per process: the tree total over-counts shared DLL pages
        $report.note = "Working sets from Get-Process; the tree total counts shared pages once per process."
    }
} finally {
    if (-not $process.HasExited -and $Kill) { $process.Kill(); $process.WaitForExit(5000) | Out-Null }
    elseif (-not $process.HasExited) { $null = $process.CloseMainWindow(); if (-not $process.WaitForExit(10000)) { $process.Kill() } }
    $process.Dispose()
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $out "memory-$Name.json") -Encoding utf8
}
$line = "{0}: host working set median {1:N1} MiB, children ({2}) {3:N1} MiB, total {4:N1} MiB (ready marker seen: {5}, samples {6})" -f `
    $Name, ($report.host_working_set_median / 1MB), $report.children_count_median, ($report.children_working_set_median / 1MB), ($report.total_working_set_median / 1MB), $report.ready_observed, $report.sample_count
Write-Host $line
if ($env:GITHUB_STEP_SUMMARY) { $line | Add-Content $env:GITHUB_STEP_SUMMARY }
if ($report.sample_count -lt 3) { throw "Too few samples: the process exited early (see $stdout / $stderr)." }
