<#
.SYNOPSIS
  Windows end-to-end exam on a disposable GitHub Windows runner (.github/workflows/e2e.yml).

  Creates a standard (non-administrator) user, starts the stand-in exam server, and runs packaging/e2e/student.ps1 as
  that user: it installs the packaged app with its own installer, drives full exams through the installed app and
  measures the real machine. This script collects the evidence and fails when any check failed.
#>
[CmdletBinding()]
param(
    [string]$Package = "out/e2e-package",
    [string]$Version = "0.9.0",
    [int]$Port = 18765,
    [int]$TimeoutMinutes = 40
)
$ErrorActionPreference = "Stop"
if ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_OS -ne "Windows") {
    throw "The end-to-end exam is restricted to disposable GitHub Windows runners."
}
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$setupSource = Join-Path (Join-Path $repo $Package) "FairPlay-Windows-Setup.exe"
if (-not (Test-Path -LiteralPath $setupSource)) { throw "Missing packaged installer $setupSource" }
$evidence = Join-Path $repo "out/e2e"
New-Item -ItemType Directory -Force -Path $evidence | Out-Null

$userName = "fpstudent"
$plain = "Fp!" + [guid]::NewGuid().ToString("N") + "aA1"
$secure = ConvertTo-SecureString $plain -AsPlainText -Force
if (Get-LocalUser -Name $userName -ErrorAction SilentlyContinue) { Remove-LocalUser -Name $userName }
New-LocalUser -Name $userName -Password $secure -PasswordNeverExpires -AccountNeverExpires | Out-Null
Add-LocalGroupMember -Group "Users" -Member $userName
if (Get-LocalGroupMember -Group "Administrators" | Where-Object { $_.Name -like "*\$userName" }) { throw "$userName must not be an administrator" }

$shared = "C:\fp-e2e"
if (Test-Path -LiteralPath $shared) { Remove-Item -LiteralPath $shared -Recurse -Force }
New-Item -ItemType Directory -Force -Path $shared, "$shared\pkg", "$shared\scripts" | Out-Null
icacls $shared /grant "${userName}:(OI)(CI)M" | Out-Null
Copy-Item -LiteralPath $setupSource -Destination "$shared\pkg\FairPlay-Windows-Setup.exe"
Copy-Item -Path (Join-Path $PSScriptRoot "*") -Destination "$shared\scripts" -Include "student.ps1", "Probe.cs"
icacls $shared /grant "${userName}:(OI)(CI)M" /T /Q | Out-Null

# the stand-in server (tools/e2e-win-server.py); a throwaway key that only this run knows
$key = [guid]::NewGuid().ToString("N") + [guid]::NewGuid().ToString("N")
$serverLog = Join-Path $evidence "server-requests.jsonl"
$serverOut = Join-Path $evidence "server-stdout.log"
$serverErr = Join-Path $evidence "server-stderr.log"
$server = Start-Process -FilePath "python" -ArgumentList @("-B", (Join-Path $repo "tools/e2e-win-server.py"), "--port", $Port, "--key", $key, "--log", $serverLog) `
    -PassThru -RedirectStandardOutput $serverOut -RedirectStandardError $serverErr -WindowStyle Hidden
$ready = $false
for ($i = 0; $i -lt 50 -and -not $ready; $i++) {
    Start-Sleep -Milliseconds 200
    try { $ready = (Invoke-RestMethod -Uri "http://127.0.0.1:$Port/api/health" -TimeoutSec 2).ok } catch { }
}
if (-not $ready) { throw "The stand-in exam server did not start." }
Write-Host "stand-in exam server is up on 127.0.0.1:$Port"

$pwsh = (Get-Command pwsh).Source
$cmd = Join-Path $shared "run.cmd"
@(
    "@echo off",
    "rem Start-Process hands the parent's environment block to the new logon; point the profile variables at the student.",
    "set USERNAME=$userName",
    "set USERPROFILE=%SystemDrive%\Users\$userName",
    "set HOMEPATH=\Users\$userName",
    "set APPDATA=%USERPROFILE%\AppData\Roaming",
    "set LOCALAPPDATA=%USERPROFILE%\AppData\Local",
    "set TEMP=%LOCALAPPDATA%\Temp",
    "set TMP=%LOCALAPPDATA%\Temp",
    "if not exist `"%TEMP%`" mkdir `"%TEMP%`"",
    "`"$pwsh`" -NoProfile -ExecutionPolicy Bypass -File `"$shared\scripts\student.ps1`" -Port $Port -Key $key -Root `"$shared`" -Setup `"$shared\pkg\FairPlay-Windows-Setup.exe`" -Version $Version > `"$shared\student-stdout.log`" 2>&1"
) | Set-Content -Encoding ascii $cmd
icacls $shared /grant "${userName}:(OI)(CI)M" /T /Q | Out-Null

$cred = New-Object System.Management.Automation.PSCredential(".\$userName", $secure)
$student = Start-Process -FilePath "cmd.exe" -ArgumentList "/c", "`"$cmd`"" -Credential $cred -LoadUserProfile -WorkingDirectory $shared -PassThru -WindowStyle Hidden
$logFile = Join-Path $shared "student.log"
$printed = 0
$deadline = (Get-Date).AddMinutes($TimeoutMinutes)
$killRequest = Join-Path $shared "kill-request.txt"
$lastPrint = Get-Date
while (-not $student.HasExited -and (Get-Date) -lt $deadline) {
    Start-Sleep -Seconds 1
    # The app protects its own process (docs/hardening-1211.md): a standard user cannot terminate it, which is the point. The
    # test still has to simulate a crash and clean up, so the student asks this administrator process to end named FairPlay
    # processes (the way a crash, the system or an administrator would), one process id per line.
    if (Test-Path -LiteralPath $killRequest) {
        foreach ($line in @(Get-Content -LiteralPath $killRequest -ErrorAction SilentlyContinue)) {
            $target = 0
            if ([int]::TryParse("$line".Trim(), [ref]$target)) {
                $victim = Get-Process -Id $target -ErrorAction SilentlyContinue
                if ($victim -and $victim.ProcessName -imatch '^fairplay') { Stop-Process -Id $target -Force -ErrorAction SilentlyContinue }
            }
        }
        Remove-Item -LiteralPath $killRequest -Force -ErrorAction SilentlyContinue
    }
    if (((Get-Date) - $lastPrint).TotalSeconds -lt 5) { continue }
    $lastPrint = Get-Date
    if (Test-Path -LiteralPath $logFile) {
        $lines = @(Get-Content -LiteralPath $logFile -ErrorAction SilentlyContinue)
        if ($lines.Count -gt $printed) { $lines[$printed..($lines.Count - 1)] | ForEach-Object { Write-Host $_ }; $printed = $lines.Count }
    }
}
$timedOut = -not $student.HasExited
if ($timedOut) {
    Write-Host "The student run exceeded $TimeoutMinutes minutes; stopping it."
    Get-CimInstance Win32_Process | Where-Object { $_.Name -imatch '^(fairplay|pwsh|powershell|notepad)' -and $_.ProcessId -ne $PID } | ForEach-Object {
        $owner = Invoke-CimMethod -InputObject $_ -MethodName GetOwner -ErrorAction SilentlyContinue
        if ($owner.User -eq $userName) { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    }
}
if (Test-Path -LiteralPath $logFile) {
    $lines = @(Get-Content -LiteralPath $logFile -ErrorAction SilentlyContinue)
    if ($lines.Count -gt $printed) { $lines[$printed..($lines.Count - 1)] | ForEach-Object { Write-Host $_ } }
}

# evidence
foreach ($name in @("student.log", "student-stdout.log", "e2e-result.json", "student.exit")) {
    if (Test-Path -LiteralPath (Join-Path $shared $name)) { Copy-Item -LiteralPath (Join-Path $shared $name) -Destination $evidence -Force }
}
if (Test-Path -LiteralPath "$shared\artifacts") {
    Copy-Item -LiteralPath "$shared\artifacts" -Destination (Join-Path $evidence "artifacts") -Recurse -Force
    $shots = @(Get-ChildItem -LiteralPath (Join-Path $evidence "artifacts") -Filter *.bmp -File)
    if ($shots.Count -gt 0) {
        Compress-Archive -LiteralPath $shots.FullName -DestinationPath (Join-Path $evidence "screenshots.zip") -Force
        $shots | Remove-Item -Force
    }
}
Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue

# the machine afterwards, seen from the administrator account
$left = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.ProcessName -imatch '^fairplay' })
Write-Host "FairPlay processes left on the machine: $($left.Count)"
$left | ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue }
Remove-LocalUser -Name $userName -ErrorAction SilentlyContinue

$result = Join-Path $evidence "e2e-result.json"
$failed = -1
if (Test-Path -LiteralPath $result) {
    $summary = Get-Content -LiteralPath $result -Raw | ConvertFrom-Json
    $failed = [int]$summary.failed
    Write-Host "end-to-end checks: passed=$($summary.passed) failed=$($summary.failed)"
    $summary.checks | Where-Object { -not $_.passed } | ForEach-Object { Write-Host "FAILED: $($_.check) :: $($_.detail)" }
}
if ($timedOut -or $failed -ne 0 -or $left.Count -ne 0) { exit 1 }
