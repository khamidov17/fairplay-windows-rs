[CmdletBinding()]
param()
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot "app-health-functions.ps1")
$fixture = Join-Path ([IO.Path]::GetTempPath()) ("fairplay-health-authority-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $fixture | Out-Null
try {
    $missing = Join-Path $fixture "missing"
    foreach ($paths in @(@($fixture, $missing), @($missing, $fixture))) {
        $refused = $false
        try { Assert-AppHealthFixtureAuthority $paths[0] $paths[1] } catch { $refused = $true }
        if (-not $refused) { throw "Fixture accepted pre-existing installation or data state." }
    }
    foreach ($name in @("health.ok", "update-journal.json", "previous", "staging")) {
        $path = Join-Path $fixture $name
        [IO.File]::WriteAllText($path, "existing-evidence")
        $refused = $false
        try { $null = New-AppHealthJournal $fixture "0.10.0" 100 } catch { $refused = $true }
        if (-not $refused -or [IO.File]::ReadAllText($path) -cne "existing-evidence") {
            throw "Fixture replaced existing $name authority."
        }
        Remove-Item -LiteralPath $path
    }
    foreach ($version in @("", "0.0.0", "garbage", "0.10.0/other")) {
        $refused = $false
        try { $null = New-AppHealthJournal $fixture $version 100 } catch { $refused = $true }
        if (-not $refused) { throw "Fixture accepted invalid version '$version'." }
    }
    $null = New-AppHealthJournal $fixture "0.10.0" 100
    $path = Join-Path $fixture "update-journal.json"
    $raw = [IO.File]::ReadAllText($path)
    $bytes = [IO.File]::ReadAllBytes($path)
    if ($bytes[0] -ne 123) { throw "Fixture journal has a BOM or invalid opening byte." }
    $journal = $raw | ConvertFrom-Json -AsHashtable
    if ($journal.state -cne "swapped" -or $journal.starts -ne 0 -or $journal.to -cne "0.10.0") {
        throw "Fixture journal did not seed an unconfirmed first start."
    }
    $refused = $false
    try { $null = New-AppHealthJournal $fixture "0.11.0" 200 } catch { $refused = $true }
    if (-not $refused -or [IO.File]::ReadAllText($path) -cne $raw) { throw "Repeated seed changed existing authority." }
    if (Test-AppHealthEvidence $journal "0.10.0" "0.10.0" 100) { throw "Seeded journal incorrectly proves App health." }
    $journal.state = "confirmed"
    $journal.starts = 1
    if (-not (Test-AppHealthEvidence $journal "0.10.0" "0.10.0" 100)) { throw "Valid App confirmation rejected." }
    foreach ($pair in @(
        @("state", "swapped"), @("state", "Confirmed"), @("to", "0.11.0"), @("from", "9.0.0"),
        @("starts", 0), @("starts", 3), @("starts", "1"), @("updated", 99), @("updated", "100")
    )) {
        $value = $journal[$pair[0]]
        $journal[$pair[0]] = $pair[1]
        if (Test-AppHealthEvidence $journal "0.10.0" "0.10.0" 100) { throw "Invalid App evidence accepted: $($pair[0])=$($pair[1])." }
        $journal[$pair[0]] = $value
    }
    foreach ($health in @("", "0.10.0`n", "0.9.0")) {
        if (Test-AppHealthEvidence $journal $health "0.10.0" 100) { throw "Wrong health marker accepted." }
    }
    foreach ($value in @($null, @{}, "confirmed")) {
        if (Test-AppHealthEvidence $value "0.10.0" "0.10.0" 100) { throw "Malformed journal accepted." }
    }
    foreach ($name in @("app-health-functions.ps1", "test-app-health.ps1", "test-app-health-script.ps1")) {
        $tokens = $null
        $errors = $null
        $null = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot $name), [ref]$tokens, [ref]$errors)
        if ($errors.Count -gt 0) { throw "App health fixture script does not parse: $name" }
    }
} finally {
    Remove-Item -LiteralPath $fixture -Recurse -Force
}
Write-Output "App health fixture refuses existing authority and requires actual matching first-start confirmation."
