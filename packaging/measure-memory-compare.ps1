<#
.SYNOPSIS
  Measure the memory of an INSTALLED FairPlay app (C# 0.9.4 or the Rust build) at its first screen, host processes and the
  WebView2 process tree separately, on a disposable GitHub Windows runner.
.DESCRIPTION
  -Mode csharp  : download the pinned C# 0.9.4 Setup.exe (SHA-256 verified), install it silently, launch, sample, uninstall.
  -Mode rust    : install the given Rust Setup.exe (a fixture build that carries a test configuration), launch, sample, uninstall.
  -Mode report  : merge out/validation/memory-compare-*.json into one table (step summary + memory-compare.md).

  Attribution (the same rule for both apps):
    host      every process whose image lives in the install folder (%LOCALAPPDATA%\FairPlay.Exam): the host, its
              supervisor/watchdog and any helper. Listed one by one, then summed.
    webview2  every msedgewebview2.exe that is a descendant of a host process OR whose command line carries a
              user-data-dir under %LOCALAPPDATA%\FairPlay (the runtime may re-parent its browser process to explorer.exe).
  Per process: WorkingSet64, PrivateMemorySize64 (commit) and the Task Manager "private working set"
  (Win32_PerfFormattedData_PerfProc_Process.WorkingSetPrivate). Medians over -Samples samples taken after the first screen
  is up and -WarmupSeconds have passed. States other than the first screen need a signed-in session and a server and are not
  measured here.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][ValidateSet("csharp", "rust", "report")][string]$Mode,
    [string]$Setup = "",
    [string]$ExpectedSha256 = "",
    [string]$Version = "",
    [int]$WarmupSeconds = 20,
    [int]$Samples = 10,
    [int]$ReadyTimeoutSeconds = 120
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$repo = Split-Path -Parent $PSScriptRoot
$validation = Join-Path $repo "out/validation"
New-Item -ItemType Directory -Force -Path $validation | Out-Null
$local = [Environment]::GetFolderPath("LocalApplicationData")
$root = Join-Path $local "FairPlay.Exam"
$data = Join-Path $local "FairPlay"

function MiB([double]$bytes) { [math]::Round($bytes / 1MB, 1) }
function Median($values) { $s = @($values | Sort-Object); if ($s.Count -eq 0) { return 0 }; $s[[int][math]::Floor($s.Count / 2)] }

function Get-Attributed {
    $all = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name, ExecutablePath, CommandLine -ErrorAction SilentlyContinue)
    $byId = @{}
    foreach ($p in $all) { $byId[[int]$p.ProcessId] = $p }
    $prefix = $root.TrimEnd('\') + '\'
    $hostIds = [Collections.Generic.HashSet[int]]::new()
    foreach ($p in $all) {
        if ($p.ExecutablePath -and $p.ExecutablePath.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) { [void]$hostIds.Add([int]$p.ProcessId) }
    }
    $profilePrefix = $data.TrimEnd('\') + '\'
    $web = [Collections.Generic.List[object]]::new()
    foreach ($p in $all) {
        if ($p.Name -ne "msedgewebview2.exe") { continue }
        $mine = $false
        $cursor = $p; $hops = 0
        while ($cursor -and $hops -lt 16) {
            $parent = [int]$cursor.ParentProcessId
            if ($hostIds.Contains($parent)) { $mine = $true; break }
            $cursor = $byId[$parent]; $hops++
        }
        if (-not $mine -and $p.CommandLine -and $p.CommandLine.IndexOf($profilePrefix, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $mine = $true }
        if ($mine) { $web.Add($p) }
    }
    $perf = @{}
    foreach ($row in @(Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Property IDProcess, WorkingSetPrivate -ErrorAction SilentlyContinue)) { $perf[[int]$row.IDProcess] = [double]$row.WorkingSetPrivate }
    function Row($p, [string]$role) {
        $proc = Get-Process -Id ([int]$p.ProcessId) -ErrorAction SilentlyContinue
        if (-not $proc) { return $null }
        $type = ""
        if ($p.CommandLine -match '--type=([a-z\-]+)') { $type = $Matches[1] } elseif ($role -eq "webview2") { $type = "browser" }
        [ordered]@{ role = $role; pid = [int]$p.ProcessId; name = $p.Name; type = $type; working_set = $proc.WorkingSet64; private_bytes = $proc.PrivateMemorySize64
                    private_working_set = $(if ($perf.ContainsKey([int]$p.ProcessId)) { $perf[[int]$p.ProcessId] } else { 0 })
                    command_line = $(if ($p.CommandLine -and $p.CommandLine.Length -gt 220) { $p.CommandLine.Substring(0, 220) } else { $p.CommandLine }) }
    }
    $rows = [Collections.Generic.List[object]]::new()
    foreach ($id in $hostIds) { $r = Row $byId[$id] "host"; if ($r) { $rows.Add($r) } }
    foreach ($p in $web) { $r = Row $p "webview2"; if ($r) { $rows.Add($r) } }
    return $rows
}
function Sum($rows, [string]$role, [string]$field) {
    $total = 0.0
    foreach ($r in $rows) { if ($r.role -eq $role) { $total += [double]$r[$field] } }
    return $total
}

function Invoke-Exe([string]$exe, [string[]]$arguments, [int]$seconds = 300) {
    $p = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru
    if (-not $p.WaitForExit($seconds * 1000)) { $p.Kill(); throw "$([IO.Path]::GetFileName($exe)) exceeded $seconds s." }
    return $p.ExitCode
}
function Stop-Fixture {
    $prefix = $root.TrimEnd('\') + '\'
    for ($i = 0; $i -lt 3; $i++) {
        Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) } |
            ForEach-Object { try { $_.Kill(); $_.WaitForExit(5000) | Out-Null } catch {} }
        Start-Sleep -Milliseconds 400
    }
}

if ($Mode -eq "report") {
    $lines = @("### Memory at the first screen: C# 0.9.4 vs Rust (median of samples, MiB)", "",
        "| App | host processes | host working set | host private WS | host commit | WebView2 processes | WebView2 working set | WebView2 private WS | first screen seen |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---|")
    foreach ($name in @("csharp", "rust")) {
        $file = Join-Path $validation "memory-compare-$name.json"
        if (-not (Test-Path -LiteralPath $file)) { $lines += "| $name | not measured | | | | | | | |"; continue }
        $j = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
        $lines += "| $($j.app) | $($j.host_count) | $($j.host_working_set_mib) | $($j.host_private_working_set_mib) | $($j.host_private_bytes_mib) | $($j.webview2_count) | $($j.webview2_working_set_mib) | $($j.webview2_private_working_set_mib) | $($j.first_screen_seen) |"
    }
    $lines += ""
    $lines += "Not measured here: a website open and the exam view (they need a signed-in exam session on a server)."
    $lines | ForEach-Object { Write-Host $_ }
    $lines | Set-Content -LiteralPath (Join-Path $validation "memory-compare.md") -Encoding utf8
    if ($env:GITHUB_STEP_SUMMARY) { $lines | Add-Content $env:GITHUB_STEP_SUMMARY }
    return
}

if ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_OS -ne "Windows") { throw "Restricted to disposable GitHub Windows runners." }
if (Test-Path -LiteralPath $root) { throw "Refusing to overwrite an existing installation: $root" }
# Earlier steps of the same disposable job leave app data behind; a first screen is measured from a clean profile.
if (Test-Path -LiteralPath $data) { Remove-Item -LiteralPath $data -Recurse -Force }
if (-not $Setup) { throw "-Setup is required." }
$setupPath = (Resolve-Path -LiteralPath $Setup).Path
if ($Mode -eq "csharp") {
    $actual = (Get-FileHash -LiteralPath $setupPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $ExpectedSha256.ToLowerInvariant()) { throw "C# setup SHA-256 mismatch: $actual" }
}
$app = if ($Mode -eq "csharp") { "C# 0.9.4" } else { "Rust $Version" }
$report = [ordered]@{ app = $app; mode = $Mode; setup_bytes = (Get-Item -LiteralPath $setupPath).Length; first_screen_seen = $false; samples = @() }
$installed = $false
try {
    $installed = $true
    $installArgs = if ($Mode -eq "csharp") { @("--silent") } else { @("--quiet", "--no-launch", "--no-desktop-shortcut") }
    $code = Invoke-Exe $setupPath $installArgs 600
    if ($code -ne 0) { throw "Setup returned $code." }
    Stop-Fixture
    $exe = Join-Path $root "current/FairPlay.Shell.exe"
    if (-not (Test-Path -LiteralPath $exe)) { throw "Installed FairPlay.Shell.exe is missing." }
    $report.install_dir_bytes = (Get-ChildItem -LiteralPath $root -Recurse -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
    $stdout = Join-Path $validation "memory-compare-$Mode.stdout.log"
    $stderr = Join-Path $validation "memory-compare-$Mode.stderr.log"
    $launcher = Start-Process -FilePath $exe -WorkingDirectory (Split-Path -Parent $exe) -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $stable = 0
    while ($clock.Elapsed.TotalSeconds -lt $ReadyTimeoutSeconds) {
        Start-Sleep -Seconds 2
        $rows = @(Get-Attributed)
        $renderer = @($rows | Where-Object { $_.role -eq "webview2" -and $_.type -eq "renderer" }).Count
        if ($renderer -ge 1) { $stable++ } else { $stable = 0 }
        if ($stable -ge 3) { $report.first_screen_seen = $true; break }
    }
    $report.seconds_to_first_screen = [math]::Round($clock.Elapsed.TotalSeconds, 1)
    Start-Sleep -Seconds $WarmupSeconds
    $taken = [Collections.Generic.List[object]]::new()
    for ($i = 0; $i -lt $Samples; $i++) {
        $rows = @(Get-Attributed)
        $taken.Add([ordered]@{ processes = $rows
            host_count = @($rows | Where-Object { $_.role -eq "host" }).Count; webview2_count = @($rows | Where-Object { $_.role -eq "webview2" }).Count
            host_working_set = (Sum $rows "host" "working_set"); host_private_bytes = (Sum $rows "host" "private_bytes"); host_private_working_set = (Sum $rows "host" "private_working_set")
            webview2_working_set = (Sum $rows "webview2" "working_set"); webview2_private_bytes = (Sum $rows "webview2" "private_bytes"); webview2_private_working_set = (Sum $rows "webview2" "private_working_set") })
        Start-Sleep -Seconds 1
    }
    $report.samples = $taken
    if ($taken.Count -gt 0) {
        $report.host_count = Median ($taken | ForEach-Object { $_.host_count })
        $report.webview2_count = Median ($taken | ForEach-Object { $_.webview2_count })
        $report.host_working_set_mib = MiB (Median ($taken | ForEach-Object { $_.host_working_set }))
        $report.host_private_working_set_mib = MiB (Median ($taken | ForEach-Object { $_.host_private_working_set }))
        $report.host_private_bytes_mib = MiB (Median ($taken | ForEach-Object { $_.host_private_bytes }))
        $report.webview2_working_set_mib = MiB (Median ($taken | ForEach-Object { $_.webview2_working_set }))
        $report.webview2_private_working_set_mib = MiB (Median ($taken | ForEach-Object { $_.webview2_private_working_set }))
        $report.webview2_private_bytes_mib = MiB (Median ($taken | ForEach-Object { $_.webview2_private_bytes }))
        $report.processes_last_sample = $taken[$taken.Count - 1].processes
    }
    $launcher.Dispose()
} finally {
    Stop-Fixture
    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $validation "memory-compare-$Mode.json") -Encoding utf8
    foreach ($copy in @("logs")) {
        if (Test-Path -LiteralPath (Join-Path $data $copy)) { Copy-Item -LiteralPath (Join-Path $data $copy) -Destination (Join-Path $validation "memory-compare-$Mode-logs") -Recurse -Force -ErrorAction SilentlyContinue }
    }
    if ($installed) {
        $uninstaller = if (Test-Path -LiteralPath (Join-Path $root "Update.exe")) { @((Join-Path $root "Update.exe"), @("--uninstall", "--silent")) } else { @($setupPath, @("--uninstall", "--quiet")) }
        try { $null = Invoke-Exe $uninstaller[0] $uninstaller[1] 300 } catch { Write-Warning "Uninstall: $($_.Exception.Message)" }
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while ((Test-Path -LiteralPath $root) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 500 }
        Remove-Item -LiteralPath $data -Recurse -Force -ErrorAction SilentlyContinue
    }
}
Write-Host ("{0}: host {1} proc {2} MiB ws / {3} MiB private ws; webview2 {4} proc {5} MiB ws / {6} MiB private ws; first screen seen: {7}" -f
    $app, $report.host_count, $report.host_working_set_mib, $report.host_private_working_set_mib, $report.webview2_count, $report.webview2_working_set_mib, $report.webview2_private_working_set_mib, $report.first_screen_seen)
if (-not $report.first_screen_seen) { Write-Warning "No WebView2 renderer was seen: the first screen did not come up; numbers describe a partial state." }
