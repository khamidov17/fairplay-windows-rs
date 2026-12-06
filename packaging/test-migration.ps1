[CmdletBinding()]
param(
    [string]$RustPackage = "out/packaging",
    [Parameter(Mandatory = $true)][string]$FixtureSetup,
    [Parameter(Mandatory = $true)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$FixtureSha256
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_OS -ne "Windows") {
    throw "Migration validation is restricted to disposable GitHub Windows runners."
}
$repo = Split-Path -Parent $PSScriptRoot
$validation = Join-Path $repo "out/validation"
$work = Join-Path $repo ("out/migration-" + [guid]::NewGuid().ToString("N"))
$root = Join-Path ([Environment]::GetFolderPath("LocalApplicationData")) "FairPlay.Exam"
$data = Join-Path ([Environment]::GetFolderPath("LocalApplicationData")) "FairPlay"
$lockKey = "HKCU:\Software\FairPlay\NativeLock"
$devLockKey = "HKCU:\Software\FairPlay-Dev\NativeLock"
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam"
$protocolKey = "HKCU:\Software\Classes\fairplay"
$shortcut = Join-Path ([Environment]::GetFolderPath("Programs")) "FairPlay.lnk"
$desktopShortcut = Join-Path ([Environment]::GetFolderPath("Desktop")) "FairPlay.lnk"
$results = [System.Collections.Generic.List[object]]::new()
$rules = [System.Collections.Generic.List[string]]::new()
$owned = $false
foreach ($path in @($root, $data, $lockKey, $devLockKey, $uninstallKey, $protocolKey, $shortcut, $desktopShortcut)) {
    if (Test-Path -LiteralPath $path) { throw "Refusing to overwrite existing installation or exam data: $path" }
}
$fixture = (Resolve-Path -LiteralPath $FixtureSetup).Path
if ((Get-FileHash -LiteralPath $fixture -Algorithm SHA256).Hash -ne $FixtureSha256.ToUpperInvariant()) {
    throw "The local C# fixture differs from the explicitly supplied SHA-256."
}
$packageRoot = (Resolve-Path -LiteralPath (Join-Path $repo $RustPackage)).Path
$rustSetup = Join-Path $packageRoot "FairPlay-Windows-Setup.exe"
$rustExe = Join-Path $packageRoot "app/FairPlay.Shell.exe"
$packages = @(Get-ChildItem -LiteralPath (Join-Path $packageRoot "velopack") -Filter "FairPlay.Exam-*-full.nupkg" -File)
if ($packages.Count -ne 1) { throw "Provide exactly one genuine vpk full package." }
$rustPackageFile = $packages[0]
$feed = Get-Content -LiteralPath (Join-Path $packageRoot "velopack/releases.win.json") -Raw | ConvertFrom-Json
$asset = @($feed.Assets | Where-Object { $_.FileName -eq $rustPackageFile.Name })
if ($asset.Count -ne 1 -or $asset[0].SHA256 -ne (Get-FileHash -LiteralPath $rustPackageFile.FullName -Algorithm SHA256).Hash) {
    throw "The vpk feed does not uniquely authenticate the provided package."
}
$rustHash = (Get-FileHash -LiteralPath $rustExe -Algorithm SHA256).Hash
$null = Get-Item -LiteralPath $rustSetup
New-Item -ItemType Directory -Path $validation, $work -Force | Out-Null

function Check([string]$name, [bool]$ok, [string]$detail = "") {
    $results.Add([ordered]@{ check = $name; ok = $ok; detail = $detail })
    Write-Host ("{0} {1}: {2}" -f $(if ($ok) { "PASS" } else { "FAIL" }), $name, $detail)
    if (-not $ok) { throw "Migration validation failed: $name" }
}
function Wait-Until([scriptblock]$condition, [int]$seconds = 60) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $seconds) {
        if (& $condition) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return [bool](& $condition)
}
function Stop-App {
    $prefix = $root.TrimEnd('\') + '\'
    for ($attempt = 0; $attempt -lt 3; $attempt++) {
        Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) } |
            ForEach-Object { try { $_.Kill(); $_.WaitForExit(5000) | Out-Null } catch {} }
        Start-Sleep -Milliseconds 300
    }
}
function Run-Executable([string]$exe, [string[]]$arguments, [int]$seconds = 180) {
    $child = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru
    if (-not $child.WaitForExit($seconds * 1000)) {
        $child.Kill()
        $child.WaitForExit(5000) | Out-Null
        throw "Executable exceeded the test deadline: $([IO.Path]::GetFileName($exe))"
    }
    return $child.ExitCode
}
function Hash([string]$path) {
    if (Test-Path -LiteralPath $path -PathType Leaf) { return (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash }
    return "missing"
}
function Inventory {
    $inventory = @{}
    Get-ChildItem -LiteralPath $data -File -Recurse | ForEach-Object {
        $relative = [IO.Path]::GetRelativePath($data, $_.FullName).Replace('\', '/')
        if ($relative -ne "logs/setup.log" -and $relative -ne "migrated-to-rust.json") {
            $inventory[$relative] = Hash $_.FullName
        }
    }
    return $inventory
}
function Check-Preserved($before, [string]$prefix) {
    $after = Inventory
    $lost = @($before.Keys | Where-Object { -not $after.ContainsKey($_) -or $after[$_] -ne $before[$_] })
    Check "${prefix}: data unchanged" ($lost.Count -eq 0) ($lost -join ", ")
}
function Install-CSharp {
    Check "C# setup exits successfully" ((Run-Executable $fixture @("--silent")) -eq 0)
    Stop-App
    Check "C# installation contains its real Velopack updater" ((Test-Path -LiteralPath (Join-Path $root "Update.exe")) -and (Test-Path -LiteralPath (Join-Path $root "current/FairPlay.Shell.dll")))
}
function Clear-Fixture-Lock {
    foreach ($name in @("native-lock.dat", "native-lock.dev.dat", "locked.marker", "prelock.marker", "exam-active.marker")) {
        Remove-Item -LiteralPath (Join-Path $data $name) -Force -ErrorAction SilentlyContinue
    }
    Remove-Item -LiteralPath $lockKey, $devLockKey -Recurse -Force -ErrorAction SilentlyContinue
}
function Uninstall-Fixture {
    Stop-App
    if (Test-Path -LiteralPath (Join-Path $root "Uninstall.exe")) {
        Check "Native uninstall succeeds" ((Run-Executable $rustSetup @("--uninstall", "--quiet")) -eq 0)
    } elseif (Test-Path -LiteralPath (Join-Path $root "Update.exe")) {
        Check "Velopack uninstall succeeds" ((Run-Executable (Join-Path $root "Update.exe") @("--uninstall", "--silent")) -eq 0)
    }
    Check "Fixture application directory removed" (Wait-Until { -not (Test-Path -LiteralPath $root) })
}

try {
    $networkPrograms = @($fixture, $rustSetup, (Join-Path $root "Update.exe"), (Join-Path $root "current/FairPlay.Shell.exe"), (Join-Path $root "current/FairPlay.Watchdog.exe"))
    foreach ($programs in @(${env:ProgramFiles(x86)}, $env:ProgramFiles)) {
        $webview = Join-Path $programs "Microsoft/EdgeWebView/Application"
        if (Test-Path -LiteralPath $webview) {
            $networkPrograms += @(Get-ChildItem -LiteralPath $webview -Filter msedgewebview2.exe -Recurse -File | ForEach-Object FullName)
        }
    }
    foreach ($program in @($networkPrograms | Select-Object -Unique)) {
        $rule = "FairPlayMigration-" + [guid]::NewGuid().ToString("N")
        New-NetFirewallRule -Name $rule -DisplayName $rule -Direction Outbound -Action Block -Program $program -Profile Any | Out-Null
        $rules.Add($rule)
    }
    $owned = $true
    Install-CSharp
    New-Item -ItemType Directory -Path (Join-Path $data "migration-sentinel") -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $data "migration-sentinel/answers.json") -Value '{"answers":[1,2,3]}' -Encoding ascii
    $oldExe = Join-Path $root "current/FairPlay.Shell.exe"
    $oldHash = Hash $oldExe
    foreach ($name in @("native-lock.dat", "native-lock.dev.dat", "locked.marker", "prelock.marker", "exam-active.marker")) {
        $path = Join-Path $data $name
        Set-Content -LiteralPath $path -Value "active exam fixture" -Encoding ascii
        $before = Inventory
        Check "A: $name blocks migration" ((Run-Executable $rustSetup @("--quiet", "--no-launch")) -ne 0)
        Check "A: blocked migration preserves C# executable" ((Hash $oldExe) -eq $oldHash)
        Check-Preserved $before "A refusal"
        Remove-Item -LiteralPath $path -Force
    }
    foreach ($key in @($lockKey, $devLockKey)) {
        New-Item -Path $key -Force | Out-Null
        Set-ItemProperty -LiteralPath $key -Name state -Value "saved lock fixture"
        Check "A: saved registry lock blocks migration" ((Run-Executable $rustSetup @("--quiet", "--no-launch")) -ne 0)
        Check "A: refused registry state remains exact" ((Get-ItemProperty -LiteralPath $key -Name state).state -eq "saved lock fixture")
        Check "A: refused registry migration keeps C#" ((Hash $oldExe) -eq $oldHash)
        Remove-Item -LiteralPath $key -Recurse -Force
    }
    $before = Inventory
    Check "A: unlocked Rust setup migration succeeds" ((Run-Executable $rustSetup @("--quiet", "--no-launch")) -eq 0)
    Check "A: Rust executable installed" ((Hash $oldExe) -eq $rustHash)
    Check "A: obsolete Velopack updater removed" (-not (Test-Path -LiteralPath (Join-Path $root "Update.exe")))
    Check-Preserved $before "A migration"
    Uninstall-Fixture
    Check-Preserved $before "A uninstall"
    Remove-Item -LiteralPath $data -Recurse -Force
    Install-CSharp
    New-Item -ItemType Directory -Path (Join-Path $data "migration-sentinel") -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $data "migration-sentinel/answers.json") -Value '{"answers":[4,5,6]}' -Encoding ascii
    $record = Join-Path $data "migrated-to-rust.json"
    Check "B: no inherited success record" (-not (Test-Path -LiteralPath $record))
    $before = Inventory
    $localPackage = Join-Path $work $rustPackageFile.Name
    Copy-Item -LiteralPath $rustPackageFile.FullName -Destination $localPackage
    $result = Run-Executable (Join-Path $root "Update.exe") @("apply", "--norestart", "--package", "`"$localPackage`"")
    Check "B: actual C# Velopack updater accepted the package" ($result -eq 0) "exit $result"
    Check "B: Rust executable replaced C#" (Wait-Until { (Hash $oldExe) -eq $rustHash })
    Check "B: Rust update hook ran" (Wait-Until { Test-Path -LiteralPath $record })
    Check "B: hook records the target version" ((Get-Content -LiteralPath $record -Raw | ConvertFrom-Json).version -eq $asset[0].Version)
    Check "B: Velopack uninstall path retained" (Test-Path -LiteralPath (Join-Path $root "Update.exe"))
    Check "B: protocol and shortcut registered" ((Test-Path -LiteralPath "$protocolKey/shell/open/command") -and (Test-Path -LiteralPath $shortcut))
    Check-Preserved $before "B migration"
    Uninstall-Fixture
    Check-Preserved $before "B uninstall"
} catch {
    $results.Add([ordered]@{ check = "Migration validation completed"; ok = $false; detail = $_.Exception.Message })
} finally {
    if ($owned) {
        Stop-App
        Clear-Fixture-Lock
        if (Test-Path -LiteralPath $root) {
            try { Uninstall-Fixture } catch { $results.Add([ordered]@{ check = "Fixture uninstall cleanup"; ok = $false; detail = $_.Exception.Message }) }
        }
        if (Test-Path -LiteralPath $data) { Remove-Item -LiteralPath $data -Recurse -Force }
    }
    foreach ($rule in $rules) { Remove-NetFirewallRule -Name $rule -ErrorAction SilentlyContinue }
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    [ordered]@{
        scope = "Local pinned C# installer and genuine vpk package; outbound blocked for fixture executables and installed WebView2; no production feed or UI acceptance"
        fixture_sha256 = $FixtureSha256.ToLowerInvariant()
        checks = $results.ToArray()
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $validation "migration.json") -Encoding utf8
}
if (@($results | Where-Object { -not $_.ok }).Count -ne 0) { exit 1 }
