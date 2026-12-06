[CmdletBinding()]
param([string]$Package = "out/packaging")

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_OS -ne "Windows") {
    throw "This install test is restricted to disposable GitHub Windows runners."
}
$repo = Split-Path -Parent $PSScriptRoot
$packageRoot = Join-Path $repo $Package
$setup = Join-Path $packageRoot "FairPlay-Windows-Setup.exe"
$local = [Environment]::GetFolderPath("LocalApplicationData")
$root = Join-Path $local "FairPlay.Exam"
$data = Join-Path $local "FairPlay"
$key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam"
$protocol = "HKCU:\Software\Classes\fairplay"
$shortcut = Join-Path ([Environment]::GetFolderPath("Programs")) "FairPlay.lnk"
foreach ($path in @($root, $key, $protocol, $shortcut, "HKCU:\Software\FairPlay\NativeLock", "HKCU:\Software\FairPlay-Dev\NativeLock")) {
    if (Test-Path -LiteralPath $path) { throw "Refusing to overwrite an existing installation: $path" }
}
foreach ($name in @("locked.marker", "prelock.marker", "exam-active.marker", "native-lock.dat", "native-lock.dev.dat")) {
    if (Test-Path -LiteralPath (Join-Path $data $name)) { throw "Refusing to test with existing exam state: $name" }
}
$evidence = Join-Path $repo "out/validation/install-ci.json"
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $evidence), $data | Out-Null
$sentinel = Join-Path $data ("install-ci-" + [guid]::NewGuid().ToString("N"))
$payload = [guid]::NewGuid().ToString("N")
Set-Content -LiteralPath $sentinel -Value $payload -Encoding ascii
$checks = [System.Collections.Generic.List[object]]::new()

function Check([string]$name, [bool]$passed) {
    $checks.Add([ordered]@{ check = $name; passed = $passed })
    if (-not $passed) { throw "Install validation failed: $name" }
}

function Show-SetupDiagnostic([string]$path) {
    try {
        $lines = @(Get-Content -LiteralPath $path -Tail 40 -ErrorAction Stop)
        Write-Host "Native setup log tail (at most 40 lines, 1000 characters per line):"
        foreach ($line in $lines | Select-Object -Last 40) {
            $text = [string]$line
            if ($text.Length -gt 1000) { $text = $text.Substring(0, 1000) }
            Write-Host $text
        }
    } catch {
        Write-Host "Native setup log unavailable; original test failure is retained."
    }
}

function Run-Setup([string[]]$flags) {
    $process = Start-Process -FilePath $setup -ArgumentList $flags -PassThru
    try {
        if (-not $process.WaitForExit(720000)) {
            $process.Kill($true)
            throw "Installer exceeded the twelve-minute test deadline."
        }
        if ($process.ExitCode -ne 0) { throw "Installer returned $($process.ExitCode)." }
    } finally {
        $process.Dispose()
    }
}

try {
    Run-Setup @("--quiet", "--no-launch", "--no-desktop-shortcut")
    foreach ($name in @("FairPlay.Shell.exe", "FairPlay.Watchdog.exe")) {
        $installed = Join-Path $root "current/$name"
        $packaged = Join-Path $packageRoot "app/$name"
        Check "Installed $name exactly matches the package" ((Test-Path -LiteralPath $installed) -and
            (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash -eq (Get-FileHash -LiteralPath $packaged -Algorithm SHA256).Hash)
    }
    Check "Uninstaller installed" (Test-Path -LiteralPath (Join-Path $root "Uninstall.exe"))
    Check "Apps registration installed" (Test-Path -LiteralPath $key)
    Check "FairPlay URL protocol installed" (Test-Path -LiteralPath "$protocol/shell/open/command")
    Check "Start menu shortcut installed" (Test-Path -LiteralPath $shortcut)
    Run-Setup @("--uninstall", "--quiet")
    Check "Application folder removed" (-not (Test-Path -LiteralPath $root))
    Check "Apps registration removed" (-not (Test-Path -LiteralPath $key))
    Check "URL protocol removed" (-not (Test-Path -LiteralPath "$protocol/shell/open/command"))
    Check "Start menu shortcut removed" (-not (Test-Path -LiteralPath $shortcut))
    Check "Exam data preserved" ((Get-Content -LiteralPath $sentinel -Raw).Trim() -eq $payload)
} catch {
    $failure = $_
    Show-SetupDiagnostic (Join-Path $data "logs/setup.log")
    try {
        Copy-Item -LiteralPath (Join-Path $data "logs/setup.log") -Destination (Join-Path (Split-Path -Parent $evidence) "install-ci-setup.log") -ErrorAction Stop
    } catch {}
    throw $failure
} finally {
    [ordered]@{
        scope = "Packaged installer and uninstaller on a disposable Windows runner; application launch, exam flows and updater feed are not tested"
        configured_for_exams = $false
        checks = $checks.ToArray()
    } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $evidence -Encoding utf8
    if (Test-Path -LiteralPath $sentinel) { Remove-Item -LiteralPath $sentinel -Force }
}
