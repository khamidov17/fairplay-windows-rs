$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
$metadataText = cargo metadata --locked --no-deps --format-version 1
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$metadata = $metadataText | ConvertFrom-Json
$binary = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/release/fp-harness.exe"
$managed = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/release/managed-driver.exe"
$driver = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/release/connect-driver.exe"
$watchdog = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/release/fairplay-watchdog-development.exe"
$shell = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/release/fairplay-shell-development.exe"
if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
    throw "Build the Windows release fp-harness before packaging."
}
if (-not (Test-Path -LiteralPath $driver -PathType Leaf)) {
    throw "Build the Windows release connect-driver before packaging."
}
if (-not (Test-Path -LiteralPath $shell -PathType Leaf)) {
    throw "Build the Windows release fairplay-shell-development before packaging."
}
if (-not (Test-Path -LiteralPath $watchdog -PathType Leaf)) {
    throw "Build the Windows release fairplay-watchdog-development before packaging."
}
if (-not (Test-Path -LiteralPath $managed -PathType Leaf)) {
    throw "Build the Windows release managed-driver before packaging."
}
foreach ($executable in @($binary, $driver, $managed, $shell, $watchdog)) {
    $stream = [System.IO.File]::OpenRead($executable)
    $reader = [System.IO.BinaryReader]::new($stream)
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Artifact is not a PE executable." }
        $stream.Position = 0x3c
        $offset = $reader.ReadUInt32()
        if ($offset -gt $stream.Length - 6) { throw "Invalid PE header offset." }
        $stream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x00004550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw "Artifact is not an x64 Windows executable."
        }
    } finally {
        $reader.Dispose()
    }
}
$destination = Join-Path $repo "out/development"
$stage = Join-Path $destination "FairPlay-Rust-Development"
if (Test-Path -LiteralPath $destination) { Remove-Item -LiteralPath $destination -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item -LiteralPath $binary -Destination $stage
Copy-Item -LiteralPath $driver -Destination $stage
Copy-Item -LiteralPath $managed -Destination $stage
Copy-Item -LiteralPath $shell -Destination $stage
Copy-Item -LiteralPath $watchdog -Destination $stage
Copy-Item -LiteralPath "README.md", "PROGRESS.md", "Cargo.lock" -Destination $stage
Copy-Item -LiteralPath "docs" -Destination $stage -Recurse
Copy-Item -LiteralPath "crates/fp-core/tests/fixtures" -Destination (Join-Path $stage "fixtures") -Recurse
Copy-Item -Path "fixtures/*" -Destination (Join-Path $stage "fixtures") -Recurse
[ordered]@{
    artifact_kind = "development-shell-and-core-harness"
    production_exam_application = $false
    platform = "windows-x64"
    version = ($metadata.packages | Where-Object { $_.name -eq "fp-harness" }).version
    executable_bytes = (Get-Item -LiteralPath $binary).Length
    lifecycle_driver_bytes = (Get-Item -LiteralPath $driver).Length
    managed_driver_bytes = (Get-Item -LiteralPath $managed).Length
    shell_bytes = (Get-Item -LiteralPath $shell).Length
    watchdog_bytes = (Get-Item -LiteralPath $watchdog).Length
    limitations = @("No exam desktop lockdown", "WebView2 shell is offline and development-only", "Microsoft Edge WebView2 Evergreen Runtime required", "Lifecycle driver uses simulated memory persistence", "Development watchdog restores journaled policies but does not relaunch or claim trusted production launch", "No installer or updater feed", "Not approved for exams")
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $stage "artifact.json") -Encoding utf8
$manifest = Get-ChildItem -LiteralPath $stage -File -Recurse | Sort-Object FullName | ForEach-Object {
    $relative = [System.IO.Path]::GetRelativePath($stage, $_.FullName).Replace('\', '/')
    "{0}  {1}" -f (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(), $relative
}
$manifest | Set-Content -LiteralPath (Join-Path $stage "SHA256SUMS.txt") -Encoding ascii
$archive = Join-Path $destination "FairPlay-Rust-Development-Windows-x64.zip"
Compress-Archive -Path "$stage/*" -DestinationPath $archive
$zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
try {
    foreach ($file in (Get-ChildItem -LiteralPath $stage -File -Recurse)) {
        $relative = [System.IO.Path]::GetRelativePath($stage, $file.FullName).Replace('\', '/')
        $entry = $zip.GetEntry($relative)
        if ($null -eq $entry -or $entry.Length -ne $file.Length) {
            throw "Archive entry is missing or has incorrect size: $relative"
        }
        $entryStream = $entry.Open()
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try {
            $actual = [System.Convert]::ToHexString($sha.ComputeHash($entryStream))
            $expected = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
            if ($actual -ne $expected) { throw "Archive entry failed SHA-256 verification: $relative" }
        } finally {
            $sha.Dispose()
            $entryStream.Dispose()
        }
    }
} finally {
    $zip.Dispose()
}
"{0}  {1}" -f (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant(), (Split-Path -Leaf $archive) |
    Set-Content -LiteralPath (Join-Path $destination "SHA256SUMS.txt") -Encoding ascii
[ordered]@{
    artifact_kind = "development-shell-and-core-harness"
    executable_bytes = (Get-Item -LiteralPath $binary).Length
    lifecycle_driver_bytes = (Get-Item -LiteralPath $driver).Length
    managed_driver_bytes = (Get-Item -LiteralPath $managed).Length
    shell_bytes = (Get-Item -LiteralPath $shell).Length
    watchdog_bytes = (Get-Item -LiteralPath $watchdog).Length
    zip_bytes = (Get-Item -LiteralPath $archive).Length
    full_application_size_verified = $false
    host_memory_measured = $false
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $destination "size-report.json") -Encoding utf8
if ($env:GITHUB_STEP_SUMMARY) {
    "Development artifact only. ZIP bytes: $((Get-Item -LiteralPath $archive).Length). Production size and memory targets remain unverified." |
        Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY
}
Remove-Item -LiteralPath $stage -Recurse -Force
