<#
.SYNOPSIS
  Migration from a real C# (Velopack) install to the Rust package, on a Windows machine (CI runner), per user.
.DESCRIPTION
  Downloads the current public C# FairPlay-Windows-Setup.exe, installs it per user, seeds the data a student has
  (%LocalAppData%\FairPlay files, HKCU\Software\FairPlay\NativeLock), measures the C# app's idle memory, then:
    path A: runs the Rust Setup over the C# install;
    path B: reinstalls the C# app and lets the C# install's own Velopack Update.exe apply the Rust .nupkg
            (what the old app does when it updates itself).
  After each path: the Rust exe is the main exe, Velopack leftovers are handled, and every data file and the registry
  lock state are unchanged. Results: out/validation/migration.json and .md. Exit code 1 when a check failed.
#>
[CmdletBinding()]
param(
    [string]$RustPackage = "out/packaging",
    [string]$CSharpUrl = "https://dku.speakupai.uz/app/windows/FairPlay-Windows-Setup.exe",
    [string]$FixtureSetup = "",
    [string]$FixtureSha256 = "edb38949a5b7e690032cbc157ba8641d389e9008e761fd66ee571f846fbf5163"
)
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
$validation = Join-Path $repo "out/validation"
New-Item -ItemType Directory -Force -Path $validation | Out-Null
$work = Join-Path $repo "out/migration"
$root = Join-Path $env:LOCALAPPDATA "FairPlay.Exam"
$data = Join-Path $env:LOCALAPPDATA "FairPlay"
$lockKey = "HKCU:\Software\FairPlay\NativeLock"
$results = [System.Collections.Generic.List[object]]::new()

function Check([string]$name, [bool]$ok, [string]$detail = "") {
    $results.Add([ordered]@{ check = $name; ok = $ok; detail = $detail })
    Write-Host ("{0}  {1}  {2}" -f $(if ($ok) { "PASS" } else { "FAIL" }), $name, $detail)
}
function Wait-Until([scriptblock]$condition, [int]$seconds = 120) {
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt $seconds) { if (& $condition) { return $true }; Start-Sleep -Milliseconds 500 }
    return [bool](& $condition)
}
function Stop-App {
    for ($i = 0; $i -lt 3; $i++) {
        Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and ($_.Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)) } |
            ForEach-Object { try { $_.Kill() } catch {} }
        Start-Sleep -Milliseconds 700
    }
}
function Inventory([string]$dir) {
    $map = @{}
    if (Test-Path -LiteralPath $dir) {
        Get-ChildItem -LiteralPath $dir -File -Recurse | ForEach-Object {
            $rel = [System.IO.Path]::GetRelativePath($dir, $_.FullName).Replace('\', '/')
            # the installers' own logs and the migration record are written by design
            if ($rel -notmatch '^logs/setup\.log$' -and $rel -ne "migrated-to-rust.json") {
                $map[$rel] = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
            }
        }
    }
    return $map
}
function Compare-Inventory($before, $after) {
    $lost = @($before.Keys | Where-Object { -not $after.ContainsKey($_) -or $after[$_] -ne $before[$_] })
    return $lost
}
function Uninstall-All {
    Stop-App
    foreach ($u in @((Join-Path $root "Uninstall.exe"), (Join-Path $root "Update.exe"))) {
        if (Test-Path -LiteralPath $u) {
            $args = if ($u -like "*Update.exe") { @("--uninstall", "--silent") } else { @("--uninstall", "--quiet") }
            $p = Start-Process -FilePath $u -ArgumentList $args -PassThru
            $p.WaitForExit(90000) | Out-Null
            break
        }
    }
    Wait-Until { -not (Test-Path -LiteralPath $root) } 30 | Out-Null
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue }
}
function Install-CSharp([string]$setup) {
    $p = Start-Process -FilePath $setup -ArgumentList "--silent" -PassThru
    $done = Wait-Until { (Test-Path -LiteralPath (Join-Path $root "Update.exe")) -and (Test-Path -LiteralPath (Join-Path $root "current/FairPlay.Shell.exe")) } 240
    Start-Sleep -Seconds 3
    Stop-App
    if (-not $p.HasExited) { $p.WaitForExit(20000) | Out-Null }
    return $done
}
function Seed-Data {
    New-Item -ItemType Directory -Force -Path (Join-Path $data "logs"), (Join-Path $data "pending") | Out-Null
    Set-Content -LiteralPath (Join-Path $data "logs/csharp-sentinel.log") -Value "log line kept"
    Set-Content -LiteralPath (Join-Path $data "native-lock.dat") -Value "native lock state kept"
    Set-Content -LiteralPath (Join-Path $data "policy-journal.json") -Value '{"entries":["keep"]}'
    Set-Content -LiteralPath (Join-Path $data "pending/homework-1.json") -Value '{"answers":[1,2,3]}'
    New-Item -Path $lockKey -Force | Out-Null
    Set-ItemProperty -Path $lockKey -Name "state" -Value "sentinel-lock-state"
}
function Lock-State { try { (Get-ItemProperty -Path $lockKey -Name "state" -ErrorAction Stop).state } catch { "" } }
function Hash([string]$p) { if (Test-Path -LiteralPath $p) { (Get-FileHash -LiteralPath $p -Algorithm SHA256).Hash } else { "" } }

try {
    Uninstall-All
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $work | Out-Null

    # Fetch the public C# installer (the user-named URL).
    $csharp = Join-Path $work "csharp/FairPlay-Windows-Setup.exe"
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $csharp) | Out-Null
    # The public host resolves to a private address, so a CI runner cannot reach it: try it briefly, then use the
    # byte-identical copy kept on the fixture branch (pinned by SHA-256).
    $fetched = $false
    try { Invoke-WebRequest -Uri $CSharpUrl -OutFile $csharp -UseBasicParsing -TimeoutSec 20; $fetched = $true }
    catch { Write-Host "download from $CSharpUrl failed: $($_.Exception.Message)" }
    $source = $CSharpUrl
    if (-not $fetched) {
        if (-not $FixtureSetup -or -not (Test-Path -LiteralPath $FixtureSetup)) { throw "The C# installer could not be downloaded and no fixture copy was given." }
        Copy-Item -LiteralPath $FixtureSetup -Destination $csharp
        $source = "fixture copy $FixtureSetup"
        if ((Hash $csharp) -ne $FixtureSha256.ToUpperInvariant()) { throw "The fixture copy does not match the pinned SHA-256." }
    }
    $csharpSize = (Get-Item -LiteralPath $csharp).Length
    $sig = Get-AuthenticodeSignature -LiteralPath $csharp
    Check "C# installer downloaded" ($csharpSize -gt 1MB) "$csharpSize bytes from $source, sha256 $(Hash $csharp), signature $($sig.Status)"

    $rustSetup = Join-Path $repo "$RustPackage/FairPlay-Windows-Setup.exe"
    $rustNupkg = Get-ChildItem -LiteralPath (Join-Path $repo "$RustPackage/velopack") -Filter "FairPlay.Exam-*-full.nupkg" | Select-Object -First 1
    $rustExeHash = Hash (Join-Path $repo "$RustPackage/app/FairPlay.Shell.exe")
    Check "Rust package present" ((Test-Path -LiteralPath $rustSetup) -and $null -ne $rustNupkg -and $rustExeHash) "$($rustNupkg.Name)"

    # ---- Path A: the Rust Setup over the C# install ----
    $ok = Install-CSharp $csharp
    Check "A: C# install made by Velopack (Update.exe + current\)" $ok
    $csharpExe = Join-Path $root "current/FairPlay.Shell.exe"
    $csharpVersion = (Get-Item -LiteralPath $csharpExe).VersionInfo.ProductVersion
    Check "A: C# version identified" ($csharpVersion) "ProductVersion $csharpVersion"
    Seed-Data
    $before = Inventory $data
    $lockBefore = Lock-State

    # idle memory of the C# app (best effort; it is the public app and talks to its own server like any student's copy)
    try {
        & (Join-Path $PSScriptRoot "measure-memory.ps1") -Exe $csharpExe -Name "csharp" -ReadyMarker "" -ReadyTimeoutSeconds 15 -WarmupSeconds 15 -Kill
    } catch { Write-Host "C# memory measurement failed: $($_.Exception.Message)" }
    Stop-App
    $before = Inventory $data   # the C# app may have written files while it ran; this is what the Rust setup must keep

    $code = (Start-Process -FilePath $rustSetup -ArgumentList "--silent", "--no-launch" -PassThru | ForEach-Object { $_.WaitForExit(300000) | Out-Null; $_.ExitCode })
    Check "A: Rust setup over the C# install exits 0" ($code -eq 0) "exit $code"
    Check "A: the main exe is now the Rust app" ((Hash $csharpExe) -eq $rustExeHash)
    Check "A: Velopack Update.exe and packages\ removed" (-not (Test-Path -LiteralPath (Join-Path $root "Update.exe")) -and -not (Test-Path -LiteralPath (Join-Path $root "packages")))
    Check "A: Uninstall.exe present, Apps entry owned by the Rust setup" ((Test-Path -LiteralPath (Join-Path $root "Uninstall.exe")) -and (Test-Path -LiteralPath "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam"))
    $lost = Compare-Inventory $before (Inventory $data)
    Check "A: every data file kept unchanged" ($lost.Count -eq 0) "$($before.Count) files, changed/lost: $($lost -join ', ')"
    Check "A: HKCU lock state kept" ((Lock-State) -eq $lockBefore -and $lockBefore -eq "sentinel-lock-state") "state '$(Lock-State)'"
    Uninstall-All
    Check "A: uninstall keeps the data folder" (@(Compare-Inventory $before (Inventory $data)).Count -eq 0)

    # ---- Path B: the C# install applies the Rust nupkg through its own Update.exe ----
    $ok = Install-CSharp $csharp
    Check "B: C# reinstalled" $ok
    $updateExe = Join-Path $root "Update.exe"
    $before = Inventory $data
    $package = Join-Path $work "rust/$($rustNupkg.Name)"
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $package) | Out-Null
    Copy-Item -LiteralPath $rustNupkg.FullName -Destination $package
    $outLog = Join-Path $validation "migration-update-exe.out.log"
    $errLog = Join-Path $validation "migration-update-exe.err.log"
    $p = Start-Process -FilePath $updateExe -ArgumentList "apply", "--norestart", "--package", "`"$package`"" -PassThru -RedirectStandardOutput $outLog -RedirectStandardError $errLog -WorkingDirectory $root
    $exited = $p.WaitForExit(180000)
    if (-not $exited) { $p.Kill() }
    Start-Sleep -Seconds 5
    Check "B: Update.exe apply finished" ($exited -and $p.ExitCode -eq 0) "exit $(if ($exited) { $p.ExitCode } else { 'timeout' }); $((Get-Content -LiteralPath $errLog -Raw -ErrorAction SilentlyContinue) -replace '\r?\n', ' ')"
    $swapped = Wait-Until { (Hash $csharpExe) -eq $rustExeHash } 30
    Check "B: current\FairPlay.Shell.exe is now the Rust app" $swapped
    Stop-App
    Check "B: Velopack's Update.exe is still there (Settings entry keeps working)" (Test-Path -LiteralPath $updateExe)
    $hooked = Wait-Until { Test-Path -LiteralPath (Join-Path $data "migrated-to-rust.json") } 45
    Check "B: the Rust exe ran the --veloapp-updated hook and wrote migrated-to-rust.json" $hooked
    Check "B: protocol handler and Start menu shortcut registered" ((Test-Path -LiteralPath "HKCU:\Software\Classes\fairplay\shell\open\command") -and (Test-Path -LiteralPath (Join-Path ([Environment]::GetFolderPath("Programs")) "FairPlay.lnk")))
    $lost = Compare-Inventory $before (Inventory $data)
    Check "B: every data file kept unchanged" ($lost.Count -eq 0) "$($before.Count) files, changed/lost: $($lost -join ', ')"
    Check "B: HKCU lock state kept" ((Lock-State) -eq "sentinel-lock-state")
} catch {
    Check "migration script ran to the end" $false $_.Exception.Message
} finally {
    Uninstall-All
    $setupLog = Join-Path $data "logs/setup.log"
    if (Test-Path -LiteralPath $setupLog) { Copy-Item -LiteralPath $setupLog -Destination (Join-Path $validation "migration-setup.log") }
    Remove-Item -LiteralPath (Join-Path $data "logs/csharp-sentinel.log"), (Join-Path $data "pending"), (Join-Path $data "native-lock.dat"), (Join-Path $data "policy-journal.json") -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $lockKey -Recurse -Force -ErrorAction SilentlyContinue
}
$failed = @($results | Where-Object { -not $_.ok })
$results | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $validation "migration.json") -Encoding utf8
$md = @("| Result | Check | Detail |", "|---|---|---|") + ($results | ForEach-Object { "| $(if ($_.ok) { 'pass' } else { 'FAIL' }) | $($_.check) | $(($_.detail -replace '\|', '/') -replace '\r?\n', ' ') |" })
$md | Set-Content -LiteralPath (Join-Path $validation "migration.md") -Encoding utf8
if ($env:GITHUB_STEP_SUMMARY) { "### Migration from the C# install`n" | Add-Content $env:GITHUB_STEP_SUMMARY; $md | Add-Content $env:GITHUB_STEP_SUMMARY }
Write-Host "$($results.Count - $failed.Count) of $($results.Count) checks passed."
if ($failed.Count -gt 0) { exit 1 }
