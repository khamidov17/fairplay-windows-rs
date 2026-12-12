<#
.SYNOPSIS
  End-to-end test of install, update, rollback and uninstall on a real Windows machine (CI runner), per user.
.DESCRIPTION
  1. Installs the REAL package (out/packaging) with its Setup, checks the files, shortcut and uninstall entry, uninstalls it.
  2. Builds four "probe" packages (0.9.1 .. 0.9.4) with build.ps1. The probe (fp-update-probe) is a stand-in for
     FairPlay.Shell.exe that drives fp-update exactly as the shell must: check against a loopback server speaking
     /api/app/update, download, verify, stage, apply (helper swap + restart), first-start health, rollback.
  3. Scenarios: update 0.9.1 -> 0.9.2 ok; 0.9.2 -> 0.9.3 (fails its first start) rolls back and is then rejected;
     a wrong advertised hash and a tampered package are refused; an exam lock marker blocks the update; uninstall.
  Everything is under %LocalAppData%\FairPlay.Exam and %LocalAppData%\FairPlay of the runner's user. Results:
  out/validation/update-path.json and .md. Exit code 1 when any check failed.
#>
[CmdletBinding()]
param(
    [string]$RealPackage = "out/packaging",
    [string]$BuildProfile = "dist",
    [switch]$SkipBuild,
    [switch]$SkipBinaryBuild
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_OS -ne "Windows") {
    throw "This updater test is restricted to disposable GitHub Windows runners."
}
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
$validation = Join-Path $repo "out/validation"
New-Item -ItemType Directory -Force -Path $validation | Out-Null
$root = Join-Path $env:LOCALAPPDATA "FairPlay.Exam"
$data = Join-Path $env:LOCALAPPDATA "FairPlay"
$results = [System.Collections.Generic.List[object]]::new()
$script:server = $null

function Check([string]$name, [bool]$ok, [string]$detail = "") {
    $results.Add([ordered]@{ check = $name; ok = $ok; detail = $detail })
    Write-Host ("{0}  {1}  {2}" -f $(if ($ok) { "PASS" } else { "FAIL" }), $name, $detail)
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
function Wait-Until([scriptblock]$condition, [int]$seconds = 120) {
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt $seconds) {
        if (& $condition) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return [bool](& $condition)
}
function Stop-App {
    $prefix = $root.TrimEnd('\') + '\'
    Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) } |
        ForEach-Object { try { $_.Kill() } catch {} }
    Start-Sleep -Milliseconds 500
}
function Invoke-Setup([string]$exe, [string[]]$arguments) {
    $p = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru
    try {
        if (-not $p.WaitForExit(720000)) { $p.Kill($true); throw "Setup did not finish in 12 minutes." }
        if ($p.ExitCode -ne 0) { throw "Setup returned exit code $($p.ExitCode)." }
        return $p.ExitCode
    } finally {
        $p.Dispose()
    }
}
function Reset-Machine {
    Stop-App
    if (Test-Path -LiteralPath (Join-Path $root "Uninstall.exe")) {
        $p = Start-Process -FilePath (Join-Path $root "Uninstall.exe") -ArgumentList "--uninstall", "--quiet" -PassThru
        if (-not $p.WaitForExit(60000)) { $p.Kill(); throw "Uninstaller exceeded its deadline." }
        if ($p.ExitCode -ne 0) { throw "Uninstaller returned $($p.ExitCode)." }
        if (-not (Wait-Until { -not (Test-Path -LiteralPath $root) } 30)) { throw "Uninstaller left the application folder behind." }
    }
    if (Test-Path -LiteralPath $root) { throw "Test installation remains without a usable uninstaller." }
}
function Start-FeedServer([string]$dir, [int]$port, [string[]]$extra = @()) {
    Stop-FeedServer
    $log = Join-Path $validation "server-$port.log"
    Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    $script:serverLog = $log
    $script:server = Start-Process -FilePath python -ArgumentList (@("-B", (Join-Path $PSScriptRoot "test/update-server.py"), "--dir", $dir, "--port", $port, "--log", $log) + $extra) -PassThru -WindowStyle Hidden
    $ok = Wait-Until { try { (Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/app/update?platform=windows&version=0.0.1" -UseBasicParsing -TimeoutSec 2).StatusCode -eq 200 } catch { $false } } 30
    if (-not $ok) { throw "The test server did not start." }
    $env:FAIRPLAY_SERVER = "http://127.0.0.1:$port"
}
function Stop-FeedServer { if ($script:server -and -not $script:server.HasExited) { $script:server.Kill() }; $script:server = $null }
function Run-Probe([string[]]$arguments) {
    $p = Start-Process -FilePath (Join-Path $root "current/FairPlay.Shell.exe") -ArgumentList $arguments -PassThru -WorkingDirectory (Join-Path $root "current")
    if (-not $p.WaitForExit(120000)) { $p.Kill(); return -1 }
    return $p.ExitCode
}
function Installed-Version { $f = Join-Path $root "current/probe.json"; if (Test-Path -LiteralPath $f) { (Get-Content -LiteralPath $f -Raw | ConvertFrom-Json).version } else { "" } }
function Journal { $f = Join-Path $root "update-journal.json"; if (Test-Path -LiteralPath $f) { Get-Content -LiteralPath $f -Raw | ConvertFrom-Json } else { $null } }
function Probe-Log { $f = Join-Path $data "probe.log"; if (Test-Path -LiteralPath $f) { Get-Content -LiteralPath $f -Raw } else { "" } }
function Tree-Hash([string]$dir) {
    if (-not (Test-Path -LiteralPath $dir)) { return "missing" }
    $lines = Get-ChildItem -LiteralPath $dir -File -Recurse | Sort-Object FullName | ForEach-Object {
        "{0} {1}" -f [System.IO.Path]::GetRelativePath($dir, $_.FullName), (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash }
    $bytes = [System.Text.Encoding]::UTF8.GetBytes(($lines -join "`n"))
    [System.Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($bytes))
}
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam"
$startMenu = Join-Path ([Environment]::GetFolderPath("Programs")) "FairPlay.lnk"
$desktopShortcut = Join-Path ([Environment]::GetFolderPath("Desktop")) "FairPlay.lnk"
foreach ($path in @($root, $uninstallKey, $startMenu, $desktopShortcut, "HKCU:\Software\Classes\fairplay", "HKCU:\Software\FairPlay\NativeLock", "HKCU:\Software\FairPlay-Dev\NativeLock")) {
    if (Test-Path -LiteralPath $path) { throw "Refusing to overwrite an existing installation: $path" }
}
foreach ($name in @("locked.marker", "prelock.marker", "exam-active.marker", "native-lock.dat", "native-lock.dev.dat", "update-state.json", "update-answer.json", "probe.log", "sentinel")) {
    if (Test-Path -LiteralPath (Join-Path $data $name)) { throw "Refusing to overwrite existing data: $name" }
}

try {
    Reset-Machine
    # Data that must survive every install, update, rollback and uninstall (what the C# app keeps there).
    $sentinelDir = Join-Path $data "sentinel"
    New-Item -ItemType Directory -Force -Path $sentinelDir | Out-Null
    Set-Content -LiteralPath (Join-Path $sentinelDir "exam-record.json") -Value '{"keep":"me"}'
    Remove-Item -LiteralPath (Join-Path $data "locked.marker"), (Join-Path $data "update-state.json"), (Join-Path $data "update-answer.json"), (Join-Path $data "probe.log") -ErrorAction SilentlyContinue
    $dataBefore = Tree-Hash $sentinelDir

    # 1. The real package.
    $realSetup = Join-Path $repo "$RealPackage/FairPlay-Windows-Setup.exe"
    if (Test-Path -LiteralPath $realSetup) {
        $code = Invoke-Setup $realSetup @("--quiet", "--no-launch")
        Check "real package: setup exit code 0" ($code -eq 0) "exit $code"
        Check "real package: FairPlay.Shell.exe installed" (Test-Path -LiteralPath (Join-Path $root "current/FairPlay.Shell.exe"))
        Check "real package: FairPlay.Watchdog.exe installed" (Test-Path -LiteralPath (Join-Path $root "current/FairPlay.Watchdog.exe"))
        Check "real package: Uninstall.exe in the root" (Test-Path -LiteralPath (Join-Path $root "Uninstall.exe"))
        Check "real package: no Velopack Update.exe (native layout)" (-not (Test-Path -LiteralPath (Join-Path $root "Update.exe")))
        Check "real package: Settings > Apps entry" (Test-Path -LiteralPath $uninstallKey)
        Check "real package: Start menu shortcut" (Test-Path -LiteralPath $startMenu)
        Check "real package: protocol handler fairplay://" (Test-Path -LiteralPath "HKCU:\Software\Classes\fairplay\shell\open\command")
        Reset-Machine
        Check "real package: uninstall removes the program folder" (-not (Test-Path -LiteralPath $root))
        Check "real package: uninstall removes the Apps entry" (-not (Test-Path -LiteralPath $uninstallKey))
        Check "real package: uninstall keeps the data folder" ((Tree-Hash $sentinelDir) -eq $dataBefore)
    } else {
        Check "real package: present" $false "no $realSetup"
    }

    # 2. The probe packages.
    $probeRoot = Join-Path $repo "out/probe"
    $bootstrapper = Join-Path $repo "$RealPackage/cache/MicrosoftEdgeWebview2Setup.exe"
    if (-not $SkipBuild) {
        if (Test-Path -LiteralPath $probeRoot) { Remove-Item -LiteralPath $probeRoot -Recurse -Force }
        foreach ($spec in @(@("0.9.1", "ok"), @("0.9.2", "ok"), @("0.9.3", "fail-first-start"), @("0.9.4", "ok"))) {
            $version = $spec[0]
            $extra = Join-Path $probeRoot "extra-$version"
            New-Item -ItemType Directory -Force -Path $extra | Out-Null
            Set-Content -LiteralPath (Join-Path $extra "probe.json") -Value (@{ version = $version; behavior = $spec[1] } | ConvertTo-Json -Compress) -Encoding ascii
            $buildArgs = @{ Version = $version; ShellPackage = "fp-update"; ShellBin = "fp-update-probe"
                            WatchdogPackage = "fp-watchdog"; WatchdogBin = "fairplay-watchdog-development"
                            ExtraFiles = @((Join-Path $extra "probe.json")); Out = "out/probe/$version"; BuildProfile = $BuildProfile
                            SkipBuild = $SkipBinaryBuild; SkipVelopack = $true }
            if (Test-Path -LiteralPath $bootstrapper) { $buildArgs.BootstrapperPath = $bootstrapper }
            & (Join-Path $PSScriptRoot "build.ps1") @buildArgs | Out-Null
            if (-not $?) { throw "build.ps1 failed for probe $version" }
            python -B (Join-Path $PSScriptRoot "test/make-probe-feed.py") --app (Join-Path $probeRoot "$version/app") --out (Join-Path $probeRoot "$version/velopack") --version $version
            if ($LASTEXITCODE -ne 0) { throw "Fixture feed creation failed for $version" }
            if (-not (Test-Path -LiteralPath $bootstrapper)) { $bootstrapper = Join-Path $repo "out/probe/$version/cache/MicrosoftEdgeWebview2Setup.exe" }
        }
    }
    function Feed([string]$v) { Join-Path $probeRoot "$v/velopack" }

    # 3. Update 0.9.1 -> 0.9.2.
    $code = Invoke-Setup (Join-Path $probeRoot "0.9.1/FairPlay-Windows-Setup.exe") @("--quiet", "--no-launch")
    Check "probe 0.9.1 installs" ($code -eq 0 -and (Installed-Version) -eq "0.9.1") "exit $code, version '$(Installed-Version)'"
    Start-FeedServer (Feed "0.9.2") 18092
    $code = Run-Probe @("--update-once")
    Check "update: the old app handed over (exit 0)" ($code -eq 0) "exit $code"
    $applied = Wait-Until { (Installed-Version) -eq "0.9.2" -and (Journal) -and (Journal).state -eq "confirmed" -and -not (Test-Path -LiteralPath (Join-Path $root "previous")) -and -not (Test-Path -LiteralPath (Join-Path $root "staging")) } 90
    Check "update: 0.9.2 is current and confirmed healthy" $applied "version '$(Installed-Version)', journal '$((Journal) | ConvertTo-Json -Compress)'"
    $log = Probe-Log
    Check "update: probe log shows check, stage, apply, first start, health" ($log -match "found 0\.9\.2" -and $log -match "staged 0\.9\.2" -and $log -match "helper started" -and $log -match "first start of 0\.9\.2" -and $log -match "health confirmed") ($log -replace "`r?`n", " | ")
    $requests = Get-Content -LiteralPath $script:serverLog -Raw
    Check "update: the server saw /api/app/update, releases.win.json and the nupkg" ($requests -match "api/app/update\?platform=windows&version=0\.9\.1" -and $requests -match "releases\.win\.json" -and $requests -match "FairPlay\.Exam-0\.9\.2-full\.nupkg") ""
    Check "update: previous\ and staging\ cleaned up" (-not (Test-Path -LiteralPath (Join-Path $root "previous")) -and -not (Test-Path -LiteralPath (Join-Path $root "staging")))
    Check "update: data folder untouched" ((Tree-Hash $sentinelDir) -eq $dataBefore)
    Check "update: Settings > Apps entry still there" (Test-Path -LiteralPath $uninstallKey)

    # 4. Rollback: 0.9.3 fails its first start.
    Stop-App
    Start-FeedServer (Feed "0.9.3") 18093
    $code = Run-Probe @("--update-once")
    Check "rollback: the old app handed over (exit 0)" ($code -eq 0) "exit $code"
    $rolled = Wait-Until { (Journal) -and (Journal).state -eq "rolledback" } 120
    Check "rollback: journal says rolled back" $rolled "journal '$((Journal) | ConvertTo-Json -Compress)'"
    Check "rollback: 0.9.2 is current again" ((Installed-Version) -eq "0.9.2") "version '$(Installed-Version)'"
    # The journal turns to rolledback before the restored old app has started and written its log line; wait for the
    # line (run 48855432000 read the log in that gap).
    $null = Wait-Until { (Probe-Log) -match "--after-rollback" } 60
    $log = Probe-Log
    Check "rollback: the bad version failed before confirming" ($log -match "simulated failure before health confirmation") ""
    Check "rollback: the old app was started again" ($log -match "--after-rollback") ""
    $state = Join-Path $data "update-state.json"
    Check "rollback: 0.9.3 is remembered as rejected" ((Test-Path -LiteralPath $state) -and ((Get-Content -LiteralPath $state -Raw) -match "0\.9\.3")) ""
    Stop-App
    $code = Run-Probe @("--update-once")
    Check "rollback: the rejected version is not offered again (exit 10)" ($code -eq 10) "exit $code, log tail: $((Probe-Log).Trim().Split("`n")[-1])"
    Check "rollback: still on 0.9.2" ((Installed-Version) -eq "0.9.2")

    # 5. Wrong advertised hash.
    Start-FeedServer (Feed "0.9.4") 18094 @("--corrupt-sha")
    $code = Run-Probe @("--update-once")
    Check "bad hash: the update is refused" ($code -in 11, 12) "exit $code"
    Check "bad hash: nothing staged and still 0.9.2" (-not (Test-Path -LiteralPath (Join-Path $root "staging/0.9.4/app")) -and (Installed-Version) -eq "0.9.2")

    # 6. Tampered package (feed and answer carry the real hash, the served bytes differ).
    $tampered = Join-Path $probeRoot "tampered-0.9.4"
    Copy-Item -LiteralPath (Feed "0.9.4") -Destination $tampered -Recurse
    $nupkg = Join-Path $tampered "FairPlay.Exam-0.9.4-full.nupkg"
    $bytes = [System.IO.File]::ReadAllBytes($nupkg); $bytes[$bytes.Length - 40] = $bytes[$bytes.Length - 40] -bxor 0xFF; [System.IO.File]::WriteAllBytes($nupkg, $bytes)
    Start-FeedServer $tampered 18095
    $code = Run-Probe @("--update-once")
    Check "tampered package: refused after download" ($code -eq 12) "exit $code"
    Check "tampered package: nothing staged, still 0.9.2" (-not (Test-Path -LiteralPath (Join-Path $root "staging/0.9.4/app")) -and (Installed-Version) -eq "0.9.2")

    # 7. An exam lock blocks updating.
    Set-Content -LiteralPath (Join-Path $data "locked.marker") -Value "locked"
    Start-FeedServer (Feed "0.9.4") 18096
    $code = Run-Probe @("--update-once")
    Check "exam lock: no update while locked (exit 10)" ($code -eq 10) "exit $code, log tail: $((Probe-Log).Trim().Split("`n")[-1])"
    Check "exam lock: the server was not asked for the package" (-not ((Get-Content -LiteralPath $script:serverLog -Raw -ErrorAction SilentlyContinue) -match "nupkg"))
    Remove-Item -LiteralPath (Join-Path $data "locked.marker")

    # 8. After the lock is gone the same update works (0.9.2 -> 0.9.4).
    $code = Run-Probe @("--update-once")
    $applied = Wait-Until { (Installed-Version) -eq "0.9.4" -and (Journal) -and (Journal).state -eq "confirmed" -and -not (Test-Path -LiteralPath (Join-Path $root "previous")) -and -not (Test-Path -LiteralPath (Join-Path $root "staging")) } 90
    Check "update 2: 0.9.4 applied after the lock ended" $applied "exit $code, version '$(Installed-Version)'"
    Stop-FeedServer
    Stop-App

    # 9. Uninstall.
    Reset-Machine
    Check "uninstall: program folder gone" (-not (Test-Path -LiteralPath $root))
    Check "uninstall: Apps entry gone" (-not (Test-Path -LiteralPath $uninstallKey))
    Check "uninstall: Start menu shortcut gone" (-not (Test-Path -LiteralPath $startMenu))
    Check "uninstall: data folder kept" ((Tree-Hash $sentinelDir) -eq $dataBefore)
} catch {
    Check "test script ran to the end" $false $_.Exception.Message
    Show-SetupDiagnostic (Join-Path $data "logs/setup.log")
} finally {
    Stop-FeedServer
    Stop-App
    Get-ChildItem -LiteralPath $data -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -in "probe.log", "update-state.json", "update-answer.json" } | Copy-Item -Destination $validation -ErrorAction SilentlyContinue
    $setupLog = Join-Path $data "logs/setup.log"
    if (Test-Path -LiteralPath $setupLog) { Copy-Item -LiteralPath $setupLog -Destination (Join-Path $validation "update-path-setup.log") -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath (Join-Path $data "sentinel") -Recurse -Force -ErrorAction SilentlyContinue
}
$failed = @($results | Where-Object { -not $_.ok })
$results | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $validation "update-path.json") -Encoding utf8
$md = @("| Result | Check | Detail |", "|---|---|---|") + ($results | ForEach-Object { "| $(if ($_.ok) { 'pass' } else { 'FAIL' }) | $($_.check) | $(($_.detail -replace '\|', '/') -replace '\r?\n', ' ') |" })
$md | Set-Content -LiteralPath (Join-Path $validation "update-path.md") -Encoding utf8
if ($env:GITHUB_STEP_SUMMARY) { "### Install / update / rollback / uninstall`n" | Add-Content $env:GITHUB_STEP_SUMMARY; $md | Add-Content $env:GITHUB_STEP_SUMMARY }
Write-Host "$($results.Count - $failed.Count) of $($results.Count) checks passed."
if ($failed.Count -gt 0) { exit 1 }
