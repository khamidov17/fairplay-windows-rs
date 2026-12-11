[CmdletBinding()]
param([string]$Version = "0.10.0")
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_OS -ne "Windows") {
    throw "Actual App health validation requires a fresh disposable GitHub Windows runner."
}
. (Join-Path $PSScriptRoot "app-health-functions.ps1")
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
$local = [Environment]::GetFolderPath("LocalApplicationData")
if ([IO.Path]::GetFullPath($env:LOCALAPPDATA).TrimEnd('\') -ine $local.TrimEnd('\')) {
    throw "App data and installer known-folder paths disagree."
}
$root = Join-Path $local "FairPlay.Exam"
$data = Join-Path $local "FairPlay"
Assert-AppHealthFixtureAuthority $root $data
$validation = Join-Path $repo "out/validation"
New-Item -ItemType Directory -Force -Path $validation | Out-Null
$package = Join-Path $repo "out/app-health-fixture"
$checks = [Collections.Generic.List[object]]::new()
$children = @{}
$processEvidence = [Collections.Generic.List[object]]::new()
$supervisor = $null
$inputDesktop = [IntPtr]::Zero
$ownsInstallation = $false
$setupCleanupConfirmed = $true
$processCleanupConfirmed = $true
$failure = $null
$seededAt = 0L
$lastJournal = $null
$health = ""
$oldJson = $env:FAIRPLAY_BUILD_JSON

function Check-AppHealth([string]$name, [bool]$passed) {
    $checks.Add([ordered]@{ check = $name; passed = $passed })
    if (-not $passed) { throw "Actual App health validation failed: $name" }
}
function Invoke-AppHealthSetup([string[]]$flags) {
    $process = Start-Process -FilePath (Join-Path $package "FairPlay-Windows-Setup.exe") -ArgumentList $flags -PassThru
    $script:setupCleanupConfirmed = $false
    try {
        $completed = Wait-AppHealthProcessExit $process 720000
        $script:setupCleanupConfirmed = $true
        if (-not $completed) { throw "Fixture setup exceeded twelve minutes." }
        if ($process.ExitCode -ne 0) { throw "Fixture setup returned $($process.ExitCode)." }
    } finally { $process.Dispose() }
}
function Observe-AppHealthChildren {
    try {
        foreach ($row in @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($supervisor.Id)")) {
            if ($children.ContainsKey([int]$row.ProcessId) -and
                (Test-AppHealthTrackedChildExited $row $children[[int]$row.ProcessId] $supervisor.Id $supervisor.StartTime)) {
                continue
            }
            if (-not $row.ExecutablePath -or -not $row.CommandLine -or $row.CreationDate -isnot [datetime]) {
                throw "A supervisor child observation is incomplete; preserving installation."
            }
            if ($children.ContainsKey([int]$row.ProcessId)) {
                if (-not (Test-AppHealthChildObservation $row $children[[int]$row.ProcessId] $supervisor.Id $supervisor.StartTime $script:installedExe)) {
                    throw "A tracked child PID now describes a different process; preserving installation."
                }
                continue
            }
            if ($row.ExecutablePath -and $row.ExecutablePath -ieq $script:installedExe -and
                $row.CommandLine -match '(?:^|\s)--exam-desktop(?:\s|=|$)') {
                $child = $null
                try {
                    $child = Get-Process -Id $row.ProcessId -ErrorAction Stop
                    $null = $child.Handle
                    if (Test-AppHealthChildObservation $row $child $supervisor.Id $supervisor.StartTime $script:installedExe) {
                        $processEvidence.Add([ordered]@{ pid = $child.Id; parent_pid = $supervisor.Id; path = $child.Path; started_utc = $child.StartTime.ToUniversalTime().ToString("o"); command_line = $row.CommandLine })
                        $children[[int]$row.ProcessId] = $child
                        $child = $null
                    } else { throw "Observed exam child could not be bound to its opened process identity." }
                } finally {
                    if ($child) { $child.Dispose() }
                }
            }
        }
    } catch {
        $script:processCleanupConfirmed = $false
        throw
    }
}


function Stop-AppHealthProcesses {
    try { Assert-AppHealthProcessAbsence $false } catch {
        $script:processCleanupConfirmed = $false
        $checks.Add([ordered]@{ check = "No recovery helper before fixture cleanup"; passed = $false; detail = $_.Exception.Message })
    }
    if ($supervisor) {
        try {
            if (-not $supervisor.HasExited) { $supervisor.Kill() }
            if (-not $supervisor.WaitForExit(10000)) {
                throw "Supervisor exit is unconfirmed; preserving installation."
            }
            Observe-AppHealthChildren
        } catch {
            $script:processCleanupConfirmed = $false
            $checks.Add([ordered]@{ check = "Supervisor stop and final child observation"; passed = $false; detail = $_.Exception.Message })
        }
    }
    foreach ($child in $children.Values) {
        try {
            if (-not $child.HasExited) {
                $null = $child.CloseMainWindow()
                $null = Wait-AppHealthProcessExit $child 5000
            }
        } catch {
            $script:processCleanupConfirmed = $false
            $checks.Add([ordered]@{ check = "Owned child cleanup"; passed = $false; detail = $_.Exception.Message })
        }
    }
    try { Assert-AppHealthProcessAbsence $true } catch {
        $script:processCleanupConfirmed = $false
        $checks.Add([ordered]@{ check = "No FairPlay processes after fixture cleanup"; passed = $false; detail = $_.Exception.Message })
    }
}

try {
    $env:FAIRPLAY_BUILD_JSON = [ordered]@{
        ServerUrl = "https://127.0.0.1:18443"
        AppKey = "offline-app-health-fixture-key-not-for-exams"
        Pins = @("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")
        NativeExitPublicKey = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
        NativeLockSigningPublicKey = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
        RequireSignedVerdicts = $true
        RequireSeparateDesktop = $true
    } | ConvertTo-Json -Compress
    & (Join-Path $PSScriptRoot "build.ps1") -Version $Version -Out "out/app-health-fixture" -BuildProfile release -SkipVelopack
    if (-not $?) { throw "Configured App fixture build failed." }
    Assert-AppHealthFixtureAuthority $root $data
    $ownsInstallation = $true
    Invoke-AppHealthSetup @("--quiet", "--no-launch", "--no-desktop-shortcut")
    $script:installedExe = Join-Path $root "current/FairPlay.Shell.exe"
    foreach ($name in @("FairPlay.Shell.exe", "FairPlay.Watchdog.exe")) {
        Check-AppHealth "Installed $name matches configured fixture" ((Get-FileHash -LiteralPath (Join-Path $root "current/$name")).Hash -eq
            (Get-FileHash -LiteralPath (Join-Path $package "app/$name")).Hash)
    }
    $versionFile = Join-Path $validation "app-health-version.log"
    $versionProcess = Start-Process -FilePath $script:installedExe -ArgumentList "--version" -PassThru -RedirectStandardOutput $versionFile
    $processCleanupConfirmed = $false
    try {
        $completed = Wait-AppHealthProcessExit $versionProcess 10000
        $processCleanupConfirmed = $true
        if (-not $completed) { throw "Installed App version query timed out." }
        $actualVersion = [IO.File]::ReadAllText($versionFile).Trim()
        Check-AppHealth "Installed App version matches fixture" ($versionProcess.ExitCode -eq 0 -and $actualVersion -ceq $Version)
    } finally { $versionProcess.Dispose() }
    $seededAt = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $null = New-AppHealthJournal $root $Version $seededAt
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FairPlayHealthDesktop {
    [DllImport("user32.dll", SetLastError=true)] public static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
    [DllImport("user32.dll", SetLastError=true)] public static extern bool SwitchDesktop(IntPtr desktop);
    [DllImport("user32.dll", SetLastError=true)] public static extern bool CloseDesktop(IntPtr desktop);
}
'@
    $inputDesktop = [FairPlayHealthDesktop]::OpenInputDesktop(0, $false, 0x101)
    Check-AppHealth "Original input desktop captured for cleanup" ($inputDesktop -ne [IntPtr]::Zero)
    $supervisor = Start-Process -FilePath $script:installedExe -WorkingDirectory (Split-Path -Parent $script:installedExe) -PassThru `
        -RedirectStandardOutput (Join-Path $validation "app-health-stdout.log") -RedirectStandardError (Join-Path $validation "app-health-stderr.log")
    $null = $supervisor.Handle
    $processEvidence.Add([ordered]@{ pid = $supervisor.Id; parent_pid = $PID; path = $supervisor.Path; started_utc = $supervisor.StartTime.ToUniversalTime().ToString("o"); command_line = "normal installed App launch" })
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $confirmed = $false
    while ($clock.Elapsed.TotalSeconds -lt 90) {
        Observe-AppHealthChildren
        try {
            $lastJournal = (Read-AppHealthEvidenceFile (Join-Path $root "update-journal.json")) | ConvertFrom-Json -AsHashtable
            $health = if (Test-Path -LiteralPath (Join-Path $root "health.ok")) { Read-AppHealthEvidenceFile (Join-Path $root "health.ok") } else { "" }
            $confirmed = Test-AppHealthEvidence $lastJournal $health $Version $seededAt
        } catch [IO.IOException] {}
        if ($confirmed -or $supervisor.HasExited) { break }
        Start-Sleep -Milliseconds 100
    }
    Check-AppHealth "Actual production desktop child observed" ($children.Count -ge 1)
    Check-AppHealth "Actual installed App confirms seeded first-start journal and exact health marker" $confirmed
    Check-AppHealth "Supervisor remains alive after actual App health" (-not $supervisor.HasExited)
} catch {
    $failure = $_.Exception.Message
    Write-Warning $failure
} finally {
    $env:FAIRPLAY_BUILD_JSON = $oldJson
    try {
        Stop-AppHealthProcesses
    } catch {
        $processCleanupConfirmed = $false
        $checks.Add([ordered]@{ check = "Owned process cleanup"; passed = $false; detail = $_.Exception.Message })
    } finally {
        if ($inputDesktop -ne [IntPtr]::Zero) {
            $restored = [FairPlayHealthDesktop]::SwitchDesktop($inputDesktop)
            $checks.Add([ordered]@{ check = "Original input desktop restored"; passed = $restored })
            $null = [FairPlayHealthDesktop]::CloseDesktop($inputDesktop)
        }
        foreach ($child in $children.Values) { $child.Dispose() }
        if ($supervisor) { $supervisor.Dispose() }
    }
    if ($ownsInstallation) {
        foreach ($name in @("update-journal.json", "health.ok")) {
            $source = Join-Path $root $name
            if (Test-Path -LiteralPath $source) { Copy-Item -LiteralPath $source -Destination (Join-Path $validation "app-health-$name") -ErrorAction Continue }
        }
        if (Test-Path -LiteralPath (Join-Path $data "logs")) {
            Copy-Item -LiteralPath (Join-Path $data "logs") -Destination (Join-Path $validation "app-health-logs") -Recurse -Force -ErrorAction Continue
        }
        try {
            Assert-AppHealthCleanupAuthority $setupCleanupConfirmed $processCleanupConfirmed
            Invoke-AppHealthSetup @("--uninstall", "--quiet")
            Check-AppHealth "Fixture installation removed" (-not (Test-Path -LiteralPath $root))
        } catch {
            $checks.Add([ordered]@{ check = "Fixture uninstall"; passed = $false; detail = $_.Exception.Message })
        }
    }
    [ordered]@{
        scope = "Actual configured release App with real WebView2 and production desktop supervisor; seeded post-swap startup health only, no download/swap/rollback or exam acceptance"
        fixture_only = $true
        server = "https://127.0.0.1:18443"
        version = $Version
        seeded_at = $seededAt
        processes = $processEvidence.ToArray()
        journal = $lastJournal
        health = $health
        failure = $failure
        checks = $checks.ToArray()
    } | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $validation "app-health.json") -Encoding utf8
}
if ($failure -or @($checks | Where-Object { -not $_.passed }).Count -gt 0) { exit 1 }
