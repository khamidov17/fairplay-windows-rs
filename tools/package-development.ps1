$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
$metadataText = cargo metadata --locked --no-deps --format-version 1
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$metadata = $metadataText | ConvertFrom-Json
$binary = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/release/fp-harness.exe"
$driver = Join-Path $metadata.target_directory "x86_64-pc-windows-msvc/release/connect-driver.exe"
if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
    throw "Build the Windows release fp-harness before packaging."
}
if (-not (Test-Path -LiteralPath $driver -PathType Leaf)) {
    throw "Build the Windows release connect-driver before packaging."
}
$destination = Join-Path $repo "out/development"
$stage = Join-Path $destination "FairPlay-Rust-Development"
if (Test-Path -LiteralPath $destination) { Remove-Item -LiteralPath $destination -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item -LiteralPath $binary -Destination $stage
Copy-Item -LiteralPath $driver -Destination $stage
Copy-Item -LiteralPath "README.md", "PROGRESS.md", "Cargo.lock" -Destination $stage
Copy-Item -LiteralPath "docs" -Destination $stage -Recurse
Copy-Item -LiteralPath "crates/fp-core/tests/fixtures" -Destination (Join-Path $stage "fixtures") -Recurse
Copy-Item -Path "fixtures/*" -Destination (Join-Path $stage "fixtures")
[ordered]@{
    artifact_kind = "development-core-harness"
    production_exam_application = $false
    platform = "windows-x64"
    version = ($metadata.packages | Where-Object { $_.name -eq "fp-harness" }).version
    executable_bytes = (Get-Item -LiteralPath $binary).Length
    lifecycle_driver_bytes = (Get-Item -LiteralPath $driver).Length
    limitations = @("No exam desktop lockdown", "No WebView2 shell", "Lifecycle driver uses simulated memory persistence", "No installer or updater feed", "Not approved for exams")
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $stage "artifact.json") -Encoding utf8
$manifest = Get-ChildItem -LiteralPath $stage -File -Recurse | Sort-Object FullName | ForEach-Object {
    $relative = [System.IO.Path]::GetRelativePath($stage, $_.FullName).Replace('\', '/')
    "{0}  {1}" -f (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(), $relative
}
$manifest | Set-Content -LiteralPath (Join-Path $stage "SHA256SUMS.txt") -Encoding ascii
$archive = Join-Path $destination "FairPlay-Rust-Development-Windows-x64.zip"
Compress-Archive -Path "$stage/*" -DestinationPath $archive
"{0}  {1}" -f (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant(), (Split-Path -Leaf $archive) |
    Set-Content -LiteralPath (Join-Path $destination "SHA256SUMS.txt") -Encoding ascii
[ordered]@{
    artifact_kind = "development-core-harness"
    executable_bytes = (Get-Item -LiteralPath $binary).Length
    lifecycle_driver_bytes = (Get-Item -LiteralPath $driver).Length
    zip_bytes = (Get-Item -LiteralPath $archive).Length
    full_application_size_verified = $false
    host_memory_measured = $false
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $destination "size-report.json") -Encoding utf8
if ($env:GITHUB_STEP_SUMMARY) {
    "Development artifact only. ZIP bytes: $((Get-Item -LiteralPath $archive).Length). Production size and memory targets remain unverified." |
        Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY
}
Remove-Item -LiteralPath $stage -Recurse -Force
