<#
.SYNOPSIS
  Print the size of every packaged file and the total, write size-report.md/json, and fail when a download reaches or exceeds the budget.
.DESCRIPTION
  Downloads = what a student or an updating client fetches: FairPlay-Windows-Setup.exe, FairPlay-Windows.zip and the
  Velopack full .nupkg. Each must be < BudgetBytes (20,000,000 bytes, decimal 20 MB). Also lists the exes inside the app folder.
#>
[CmdletBinding()]
param(
    [string]$Dir = "out/packaging",
    [ValidateRange(1, [long]::MaxValue)][int64]$BudgetBytes = 20000000
)
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$root = if ([System.IO.Path]::IsPathRooted($Dir)) { $Dir } else { Join-Path $repo $Dir }
function MiB([int64]$n) { "{0:N2}" -f ($n / 1MB) }

$rows = [System.Collections.Generic.List[object]]::new()
$downloads = @("FairPlay-Windows-Setup.exe", "FairPlay-Windows.zip")
$files = Get-ChildItem -LiteralPath $root -File -Recurse | Where-Object { $_.FullName -notmatch '[\\/]cache[\\/]' } | Sort-Object FullName
$total = 0L
foreach ($f in $files) {
    $rel = [System.IO.Path]::GetRelativePath($root, $f.FullName).Replace('\', '/')
    $isDownload = ($downloads -contains $f.Name) -or ($f.Name -like "*-full.nupkg")
    $isApp = $rel.StartsWith("app/")
    $kind = if ($isDownload) { "download" } elseif ($isApp) { "app file (inside the downloads)" } else { "metadata" }
    $rows.Add([ordered]@{ file = $rel; bytes = $f.Length; mib = [math]::Round($f.Length / 1MB, 3); kind = $kind; over_budget = ($isDownload -and $f.Length -ge $BudgetBytes) })
    if ($isDownload) { $total += $f.Length }
}
$lines = @("| File | Bytes | MiB | Kind |", "|---|---:|---:|---|")
foreach ($r in $rows) { $lines += "| $($r.file) | $($r.bytes) | $(MiB $r.bytes) | $($r.kind) |" }
$lines += ""
$lines += "Exclusive maximum per download: $BudgetBytes bytes ($(MiB $BudgetBytes) MiB). Sum of the three downloads: $total bytes ($(MiB $total) MiB)."
$setup = $rows | Where-Object { $_.file -eq "FairPlay-Windows-Setup.exe" }
if ($setup) { $lines += "Student download (Setup.exe): $($setup.bytes) bytes ($(MiB $setup.bytes) MiB)." }
$lines | ForEach-Object { Write-Host $_ }
$lines | Set-Content -LiteralPath (Join-Path $root "size-report.md") -Encoding utf8
[ordered]@{ budget_bytes = $BudgetBytes; budget_exclusive = $true; downloads_total_bytes = $total; files = $rows } | ConvertTo-Json -Depth 5 |
    Set-Content -LiteralPath (Join-Path $root "size-report.json") -Encoding utf8
if ($env:GITHUB_STEP_SUMMARY) { "### Package sizes`n" | Add-Content $env:GITHUB_STEP_SUMMARY; $lines | Add-Content $env:GITHUB_STEP_SUMMARY }
$over = @($rows | Where-Object { $_.over_budget })
if (-not $setup) { throw "FairPlay-Windows-Setup.exe is missing from $root." }
if ($over.Count -gt 0) {
    throw "At or above the exclusive $BudgetBytes byte budget: $(($over | ForEach-Object { $_.file }) -join ', ')"
}
Write-Host "All downloads are strictly below the budget."
