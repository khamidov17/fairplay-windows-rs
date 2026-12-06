<#
.SYNOPSIS
  Build the release exes and assemble the Windows packages: Setup, portable zip, the Velopack-format feed
  (migration of C# installs + in-app updates), SHA-256 sums, sizes and the server environment values.

.EXAMPLE
  pwsh packaging/build.ps1 -Version 0.9.0 -ShellPackage fp-shell -ShellBin fairplay-shell-development

  Output (default out/packaging):
    FairPlay-Windows-Setup.exe        per-user installer (no admin), carries the app + the WebView2 bootstrapper
    FairPlay-Windows.zip              portable copy (extract, run FairPlay.Shell.exe)
    velopack/                         releases.win.json + FairPlay.Exam-<v>-full.nupkg   (upload to <app-files>/windows/)
    SHA256SUMS.txt                    "<sha256>  <name>" for everything the server serves
    package-report.json               sizes, MiB, hashes, within_budget (20 MiB)
    server-env.json                   FAIRPLAY_*_WINDOWS values for the exam server
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Version,
    # The app exe (renamed to FairPlay.Shell.exe in the package) and the optional watchdog exe.
    [string]$ShellPackage = "fp-shell",
    [string]$ShellBin = "fairplay",
    [string]$WatchdogPackage = "fp-watchdog",
    [string]$WatchdogBin = "fairplay-watchdog-development",
    # A folder copied into the app as app-assets (optional).
    [string]$AssetsDir = "",
    # Extra files copied next to the exe (README.txt, Check-This-PC.cmd, ...). Optional.
    [string[]]$ExtraFiles = @(),
    [string]$Out = "out/packaging",
    # A Microsoft-signed MicrosoftEdgeWebview2Setup.exe; downloaded and verified when omitted.
    [string]$BootstrapperPath = "",
    # Skip `vpk pack` (no Velopack feed; migration of C# installs and in-app updates need it).
    [switch]$SkipVelopack,
    [string]$VpkVersion = "1.2.161",
    # Cargo profile: "dist" (opt-level z, fat LTO, 1 codegen unit, strip; see the root Cargo.toml) or "release".
    [string]$BuildProfile = "dist",
    [string]$Target = "x86_64-pc-windows-msvc",
    [switch]$SkipBuild,
    [int64]$BudgetBytes = 20971520
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

if ($Version -notmatch '^\d+\.\d+\.\d+(\.\d+)?$') { throw "Version must be X.Y.Z or X.Y.Z.W, got '$Version'." }

function Invoke-Checked([string]$what, [scriptblock]$command) {
    & $command
    if ($LASTEXITCODE -ne 0) { throw "$what failed with exit code $LASTEXITCODE." }
}

# 1. Release build. --locked: the committed Cargo.lock is what ships.
$packages = @("-p", "fp-update")
foreach ($p in @($ShellPackage, $WatchdogPackage)) {
    if ($p -and ($packages -notcontains $p)) { $packages += @("-p", $p) }
}
$profileArgs = if ($BuildProfile -eq "release") { @("--release") } else { @("--profile", $BuildProfile) }
$metadata = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json)
if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed." }
$release = Join-Path (Join-Path $metadata.target_directory $Target) $(if ($BuildProfile -eq "release") { "release" } else { $BuildProfile })
$configured = $ShellPackage -eq "fp-shell" -and ($env:FAIRPLAY_BUILD_JSON -or $env:FAIRPLAY_APP_KEY)
if ($SkipBuild -and $configured) { throw "Configured packages must rebuild the shell against the actual watchdog hash; omit -SkipBuild." }
if (-not $SkipBuild) {
    if ($configured) {
        if (-not $WatchdogPackage) { throw "A configured FairPlay build requires its watchdog package." }
        Invoke-Checked "watchdog build" { cargo build @profileArgs --locked --target $Target -p $WatchdogPackage }
        $helperImage = Join-Path $release "$WatchdogBin.exe"
        $helperHash = (Get-FileHash -LiteralPath $helperImage -Algorithm SHA256).Hash.ToLowerInvariant()
        $oldPin = $env:FAIRPLAY_WATCHDOG_SHA256
        $oldJson = $env:FAIRPLAY_BUILD_JSON
        try {
            $env:FAIRPLAY_WATCHDOG_SHA256 = $helperHash
            if ($oldJson) {
                try { $build = $oldJson | ConvertFrom-Json -AsHashtable }
                catch { throw "Embedded build configuration is invalid JSON." }
                if ($build -isnot [System.Collections.IDictionary]) { throw "Embedded build configuration must be an object." }
                $build["WatchdogSha256"] = $helperHash
                $env:FAIRPLAY_BUILD_JSON = $build | ConvertTo-Json -Depth 20 -Compress
            }
            Invoke-Checked "configured shell build" { cargo build @profileArgs --locked --target $Target -p $ShellPackage -p fp-update }
            if ((Get-FileHash -LiteralPath $helperImage -Algorithm SHA256).Hash.ToLowerInvariant() -ne $helperHash) {
                throw "The watchdog changed while the configured shell was built."
            }
        } finally {
            $env:FAIRPLAY_WATCHDOG_SHA256 = $oldPin
            $env:FAIRPLAY_BUILD_JSON = $oldJson
        }
    } else {
        Invoke-Checked "cargo build" { cargo build @profileArgs --locked --target $Target @packages }
    }
}

function Resolve-Exe([string]$name) {
    $path = Join-Path $release "$name.exe"
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing release binary $path." }
    # a Windows x64 PE file
    $bytes = [System.IO.File]::ReadAllBytes($path)
    if ($bytes.Length -lt 0x100 -or $bytes[0] -ne 0x4d -or $bytes[1] -ne 0x5a) { throw "$path is not a PE file." }
    $pe = [BitConverter]::ToUInt32($bytes, 0x3c)
    if ($pe -gt $bytes.Length - 6 -or [BitConverter]::ToUInt32($bytes, $pe) -ne 0x00004550 -or [BitConverter]::ToUInt16($bytes, $pe + 4) -ne 0x8664) {
        throw "$path is not an x64 Windows executable."
    }
    return $path
}

# 2. The application folder (what current\ will contain).
$outDir = Join-Path $repo $Out
$outDir = [System.IO.Path]::GetFullPath($outDir)
$allowedOutput = [System.IO.Path]::GetFullPath((Join-Path $repo "out")) + [System.IO.Path]::DirectorySeparatorChar
if (-not $outDir.StartsWith($allowedOutput, [StringComparison]::OrdinalIgnoreCase)) {
    throw "Package output must be a subfolder of this repository's out directory."
}
if (Test-Path -LiteralPath $outDir) { Remove-Item -LiteralPath $outDir -Recurse -Force }
$app = Join-Path $outDir "app"
New-Item -ItemType Directory -Path $app -Force | Out-Null
Copy-Item -LiteralPath (Resolve-Exe $ShellBin) -Destination (Join-Path $app "FairPlay.Shell.exe")
if ($WatchdogBin) { Copy-Item -LiteralPath (Resolve-Exe $WatchdogBin) -Destination (Join-Path $app "FairPlay.Watchdog.exe") }
if ($AssetsDir) {
    if (-not (Test-Path -LiteralPath $AssetsDir -PathType Container)) { throw "AssetsDir '$AssetsDir' does not exist." }
    Copy-Item -LiteralPath $AssetsDir -Destination (Join-Path $app "app-assets") -Recurse
}
foreach ($file in $ExtraFiles) {
    $extraItem = Get-Item -LiteralPath $file
    if ($extraItem.PSIsContainer) { throw "ExtraFiles entries must be files." }
    $extraName = $extraItem.Name.TrimEnd([char[]]@(' ', '.'))
    if ($extraName -in @("FairPlay.exe", "FairPlay.Shell.exe", "FairPlay.Watchdog.exe", "FairPlay.Update.exe")) {
        throw "ExtraFiles cannot replace a packaged executable."
    }
    Copy-Item -LiteralPath $file -Destination $app
}
if ($configured -and (Get-FileHash -LiteralPath (Join-Path $app "FairPlay.Watchdog.exe") -Algorithm SHA256).Hash.ToLowerInvariant() -ne $helperHash) {
    throw "The staged watchdog differs from the configured application pin."
}
$setupStub = Resolve-Exe "fp-setup"
$packer = Resolve-Exe "fp-pack"

# 3. The WebView2 Evergreen bootstrapper: Microsoft-signed, pinned by SHA-256 inside the setup payload.
$cache = Join-Path $outDir "cache"
New-Item -ItemType Directory -Path $cache -Force | Out-Null
if (-not $BootstrapperPath) {
    $BootstrapperPath = Join-Path $cache "MicrosoftEdgeWebview2Setup.exe"
    Invoke-WebRequest -Uri "https://go.microsoft.com/fwlink/p/?LinkId=2124703" -OutFile $BootstrapperPath -UseBasicParsing
}
$signature = Get-AuthenticodeSignature -LiteralPath $BootstrapperPath
if ($signature.Status -ne "Valid" -or $signature.SignerCertificate.Subject -notmatch "O=Microsoft Corporation") {
    throw "The WebView2 bootstrapper is not validly signed by Microsoft Corporation ($($signature.Status))."
}

# 4. Velopack feed: releases.win.json + the full package (the C# updater and this app's updater both read it).
$velopack = Join-Path $outDir "velopack"
if (-not $SkipVelopack) {
    Invoke-Checked "dotnet tool install vpk" { dotnet tool update --global vpk --version $VpkVersion }
    Invoke-Checked "vpk pack" {
        vpk pack --packId FairPlay.Exam --packVersion $Version --packTitle FairPlay --packDir $app `
            --mainExe FairPlay.Shell.exe --outputDir $velopack
    }
    foreach ($f in @("releases.win.json", "FairPlay.Exam-$Version-full.nupkg")) {
        if (-not (Test-Path -LiteralPath (Join-Path $velopack $f))) { throw "vpk pack did not produce $f." }
    }
    # Velopack's own Setup.exe is not published: FairPlay-Windows-Setup.exe is this repo's installer.
    Get-ChildItem -LiteralPath $velopack -Filter "*Setup.exe" -ErrorAction SilentlyContinue | Remove-Item -Force
}

# 5. Assemble, measure, hash.
$packArgs = @("--app-dir", $app, "--version", $Version, "--stub", $setupStub, "--out", $outDir,
              "--bootstrapper", $BootstrapperPath, "--budget-bytes", $BudgetBytes)
if (-not $SkipVelopack) { $packArgs += @("--velopack-dir", $velopack) }
& $packer @packArgs
$packExit = $LASTEXITCODE
Get-Content -LiteralPath (Join-Path $outDir "package-report.json")
if ($packExit -eq 3) { throw "FairPlay-Windows-Setup.exe is over the $BudgetBytes byte budget (see package-report.json)." }
if ($packExit -ne 0) { throw "fp-pack failed with exit code $packExit." }
Write-Host "Packages are in $outDir"
