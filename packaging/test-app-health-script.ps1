[CmdletBinding()]
param()
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot "app-health-functions.ps1")
$buildTokens = $null
$buildErrors = $null
$buildAst = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot "build.ps1"), [ref]$buildTokens, [ref]$buildErrors)
if ($buildErrors.Count -gt 0) { throw "Packaging build script does not parse." }
$profileAssignments = @($buildAst.FindAll({
    param($node)
    $node -is [Management.Automation.Language.AssignmentStatementAst] -and $node.Left.Extent.Text -match '\$profileArgs$'
}, $true))
if ($profileAssignments.Count -ne 1) { throw "Expected one packaging profile argument assignment." }
foreach ($BuildProfile in @("release", "dist", "dev")) {
    . ([scriptblock]::Create($profileAssignments[0].Extent.Text))
    if ($profileArgs -isnot [string[]]) { throw "Packaging profile arguments must remain an array for native splatting." }
    $observedArguments = python -c 'import json,sys; print(json.dumps(sys.argv[1:]))' build @profileArgs --locked --target x86_64-pc-windows-msvc -p fp-watchdog
    if ($LASTEXITCODE -ne 0) { throw "Native packaging argument capture failed." }
    $observedArguments = @($observedArguments | ConvertFrom-Json)
    $expectedArguments = @("build") + $(if ($BuildProfile -eq "release") { @("--release") } else { @("--profile", $BuildProfile) }) + @("--locked", "--target", "x86_64-pc-windows-msvc", "-p", "fp-watchdog")
    if (($observedArguments | ConvertTo-Json -Compress) -cne ($expectedArguments | ConvertTo-Json -Compress)) {
        throw "Packaging changed native argument boundaries for $BuildProfile."
    }
}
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
    $observed = Join-Path $fixture "observed.json"
    $replacement = Join-Path $fixture "replacement.json"
    [IO.File]::WriteAllText($observed, "original")
    [IO.File]::WriteAllText($replacement, "replacement")
    $handle = Open-AppHealthEvidenceFile $observed
    try {
        [IO.File]::Move($replacement, $observed, $true)
        if ((Read-AppHealthEvidenceFile $observed) -cne "replacement") { throw "Observer blocked atomic evidence replacement." }
        $reader = [IO.StreamReader]::new($handle)
        try {
            if ($reader.ReadToEnd() -cne "original") { throw "Held evidence handle did not preserve its original snapshot." }
        } finally { $reader.Dispose() }
    } finally { $handle.Dispose() }
    [IO.File]::WriteAllText($observed, ("a" * 65536), [Text.UTF8Encoding]::new($false))
    if ((Read-AppHealthEvidenceFile $observed).Length -ne 65536) { throw "Evidence reader rejected its exact size limit." }
    [IO.File]::WriteAllBytes($observed, [byte[]]::new(65537))
    $refused = $false
    try { $null = Read-AppHealthEvidenceFile $observed } catch [IO.InvalidDataException] { $refused = $true }
    if (-not $refused) { throw "Oversized health evidence accepted." }
    [IO.File]::WriteAllBytes($observed, [byte[]]@(0xff))
    $refused = $false
    try { $null = Read-AppHealthEvidenceFile $observed } catch { $refused = $true }
    if (-not $refused) { throw "Invalid UTF-8 health evidence accepted." }
    foreach ($case in @(
        @{ waits = @($true); kills = 0; result = $true; refuses = $false; killFails = $false },
        @{ waits = @($false, $true); kills = 1; result = $false; refuses = $false; killFails = $false },
        @{ waits = @($false, $false); kills = 1; result = $false; refuses = $true; killFails = $false },
        @{ waits = @($false); kills = 1; result = $false; refuses = $true; killFails = $true }
    )) {
        $process = [pscustomobject]@{ waits = [Collections.Generic.Queue[bool]]::new(); calls = [Collections.Generic.List[int]]::new(); kills = 0; killFails = $case.killFails }
        foreach ($wait in $case.waits) { $process.waits.Enqueue($wait) }
        $process | Add-Member ScriptMethod WaitForExit {
            param([int]$timeout)
            $this.calls.Add($timeout)
            return $this.waits.Dequeue()
        }
        $process | Add-Member ScriptMethod Kill {
            param([bool]$tree)
            if (-not $tree) { throw "Cleanup must terminate owned descendants." }
            $this.kills += 1
            if ($this.killFails) { throw "Injected termination failure." }
        }
        $refused = $false
        $result = $null
        try { $result = Wait-AppHealthProcessExit $process 123 } catch { $refused = $true }
        if ($refused -ne $case.refuses -or $process.kills -ne $case.kills) { throw "Incorrect process cleanup authority." }
        if (-not $refused -and $result -ne $case.result) { throw "Incorrect normal/terminated process result." }
        if ($process.calls[0] -ne 123 -or ($process.calls.Count -gt 1 -and $process.calls[1] -ne 10000)) {
            throw "Process cleanup lost its bounded waits."
        }
    }
    foreach ($setupExited in @($false, $true)) {
        foreach ($appExited in @($false, $true)) {
            $refused = $false
            try { Assert-AppHealthCleanupAuthority $setupExited $appExited } catch { $refused = $true }
            if ($refused -eq ($setupExited -and $appExited)) { throw "Uninstall authority did not require every owned process to exit." }
        }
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
