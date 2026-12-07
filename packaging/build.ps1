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
    package-report.json               sizes, MiB, hashes, within_budget (<20,000,000 bytes, decimal 20 MB)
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
    [string]$AssetsDir = "assets/app-assets",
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
    [ValidateRange(1, [long]::MaxValue)][int64]$BudgetBytes = 20000000
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

if ($Target -ne "x86_64-pc-windows-msvc") { throw "Packaging requires the x86_64-pc-windows-msvc target." }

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
[string[]]$profileArgs = if ($BuildProfile -eq "release") { @("--release") } else { @("--profile", $BuildProfile) }
if ([string]::IsNullOrWhiteSpace($ShellPackage) -or [string]::IsNullOrWhiteSpace($ShellBin)) { throw "A package and executable name are required." }
$metadata = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json)
if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed." }
foreach ($entry in @(@($ShellPackage, $ShellBin), @($WatchdogPackage, $WatchdogBin))) {
    if ([string]::IsNullOrWhiteSpace($entry[0]) -and [string]::IsNullOrWhiteSpace($entry[1])) { continue }
    $matchingPackage = @($metadata.packages | Where-Object { $_.name -eq $entry[0] })
    if ($matchingPackage.Count -ne 1) { throw "Unknown executable package '$($entry[0])'." }
    $matchingBinary = @($matchingPackage[0].targets | Where-Object { $_.kind -contains "bin" -and $_.name -eq $entry[1] })
    if ($matchingBinary.Count -ne 1) { throw "Package '$($entry[0])' does not provide executable '$($entry[1])'." }
}

function Assert-AssetPack([string]$directory) {
    $compiledManifest = Join-Path $repo "assets/app-assets/manifest.json"
    $manifestPath = Join-Path $directory "manifest.json"
    $expectedManifest = (Get-FileHash -LiteralPath $compiledManifest -Algorithm SHA256).Hash.ToLowerInvariant()
    if ((Get-FileHash -LiteralPath $manifestPath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $expectedManifest) {
        throw "The packaged asset manifest differs from the compiled source manifest."
    }
    $manifest = Get-Content -LiteralPath $compiledManifest -Raw | ConvertFrom-Json -AsHashtable
    $root = [System.IO.Path]::GetFullPath($directory)
    foreach ($name in $manifest.files.Keys) {
        $asset = Join-Path $root $name
        if ((Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant() -ne $manifest.files[$name].ToLowerInvariant()) {
            throw "Asset hash mismatch: $name"
        }
    }
    foreach ($file in Get-ChildItem -LiteralPath $root -File -Recurse) {
        $relative = [System.IO.Path]::GetRelativePath($root, $file.FullName).Replace('\', '/')
        if ($relative -ne "manifest.json" -and -not $manifest.files.Contains($relative)) {
            throw "Unlisted asset file: $relative"
        }
    }
    return $expectedManifest
}
if ($ShellPackage -eq "fp-shell" -and $ShellBin -eq "fairplay" -and [string]::IsNullOrWhiteSpace($AssetsDir)) {
    throw "The production package requires the verified bundled asset pack."
}
$assetManifestHash = if ($AssetsDir) { Assert-AssetPack $AssetsDir } else { "" }

$release = Join-Path (Join-Path $metadata.target_directory $Target) $(if ($BuildProfile -eq "release") { "release" } else { $BuildProfile })
$configured = $ShellPackage -eq "fp-shell" -and ($env:FAIRPLAY_BUILD_JSON -or $env:FAIRPLAY_APP_KEY)
if ($SkipBuild -and $configured) { throw "Configured packages must rebuild the shell against the actual watchdog hash; omit -SkipBuild." }
$oldVersion = $env:FAIRPLAY_VERSION
try {
    if (-not $SkipBuild) { $env:FAIRPLAY_VERSION = $Version }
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

} finally {
    $env:FAIRPLAY_VERSION = $oldVersion
}

function Resolve-Exe([string]$name) {
    $path = Join-Path $release "$name.exe"
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing release binary $path." }
    & python -B (Join-Path $PSScriptRoot "pe-imports.py") $path | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Native dependency audit failed for $path." }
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
    $stagedAssetHash = Assert-AssetPack (Join-Path $app "app-assets")
    if ($stagedAssetHash -ne $assetManifestHash) { throw "The asset pack changed while staging." }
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
$nativeImages = @(Get-ChildItem -LiteralPath $app -File -Recurse | Where-Object { $_.Extension -in @('.exe', '.dll') } | ForEach-Object { $_.FullName })
& python -B (Join-Path $PSScriptRoot "pe-imports.py") @nativeImages --report (Join-Path $outDir "native-app-imports.json")
if ($LASTEXITCODE -ne 0) { throw "Staged native dependency audit failed." }
if ($configured -and (Get-FileHash -LiteralPath (Join-Path $app "FairPlay.Watchdog.exe") -Algorithm SHA256).Hash.ToLowerInvariant() -ne $helperHash) {
    throw "The staged watchdog differs from the configured application pin."
}
if ($ShellPackage -eq "fp-shell" -and $ShellBin -eq "fairplay") {
    & (Join-Path $PSScriptRoot "test-binary-resources.ps1") -Path (Join-Path $app "FairPlay.Shell.exe") -Version $Version
    $versionFile = Join-Path $outDir "embedded-version.txt"
    $versionError = Join-Path $outDir "embedded-version-error.txt"
    $versionProcess = Start-Process -FilePath (Join-Path $app "FairPlay.Shell.exe") -ArgumentList "--version" -PassThru -RedirectStandardOutput $versionFile -RedirectStandardError $versionError
    if (-not $versionProcess.WaitForExit(10000)) {
        $versionProcess.Kill()
        $versionProcess.WaitForExit(5000) | Out-Null
        throw "The shell did not answer its embedded build version."
    }
    if ($versionProcess.ExitCode -ne 0 -or (Get-Content -LiteralPath $versionFile -Raw).Trim() -ne $Version) {
        throw "The shell's embedded version does not match package version $Version. Rebuild without -SkipBuild."
    }
    $manifestFile = Join-Path $outDir "embedded-assets-manifest.txt"
    $manifestError = Join-Path $outDir "embedded-assets-error.txt"
    $manifestProcess = Start-Process -FilePath (Join-Path $app "FairPlay.Shell.exe") -ArgumentList "--asset-manifest-sha256" -PassThru -RedirectStandardOutput $manifestFile -RedirectStandardError $manifestError
    if (-not $manifestProcess.WaitForExit(10000)) {
        $manifestProcess.Kill()
        $manifestProcess.WaitForExit(5000) | Out-Null
        throw "The shell did not answer its embedded asset manifest hash."
    }
    if ($manifestProcess.ExitCode -ne 0 -or (Get-Content -LiteralPath $manifestFile -Raw).Trim() -ne $assetManifestHash) {
        throw "The shell's trusted asset manifest does not match the staged pack. Rebuild without -SkipBuild."
    }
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
        vpk pack --packId FairPlay.Exam --packVersion $Version --packTitle FairPlay --packDir $app --runtime win-x64 `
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
if ($packExit -eq 3) { throw "A download is not smaller than the exclusive $BudgetBytes byte budget (see package-report.json)." }
if ($packExit -ne 0) { throw "fp-pack failed with exit code $packExit." }
$auditArgs = @((Join-Path $outDir "FairPlay-Windows-Setup.exe"), "--archive", (Join-Path $outDir "FairPlay-Windows.zip"))
if (-not $SkipVelopack) { $auditArgs += @("--archive", (Join-Path $velopack "FairPlay.Exam-$Version-full.nupkg")) }
& python -B (Join-Path $PSScriptRoot "pe-imports.py") @auditArgs --report (Join-Path $outDir "native-package-imports.json")
if ($LASTEXITCODE -ne 0) { throw "Packaged native dependency audit failed." }
Write-Host "Packages are in $outDir"
