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
$outputAssignments = @($buildAst.FindAll({
    param($node)
    $node -is [Management.Automation.Language.AssignmentStatementAst] -and $node.Left.Extent.Text -ceq '$release'
}, $true))
if ($outputAssignments.Count -ne 1) { throw "Expected one packaging output directory assignment." }
$metadata = [pscustomobject]@{ target_directory = Join-Path ([IO.Path]::GetTempPath()) "fairplay-cargo-output" }
$Target = "x86_64-pc-windows-msvc"
foreach ($BuildProfile in @("release", "dist", "dev")) {
    . ([scriptblock]::Create($outputAssignments[0].Extent.Text))
    $expectedProfile = if ($BuildProfile -eq "dev") { "debug" } else { $BuildProfile }
    $expectedOutput = Join-Path (Join-Path $metadata.target_directory $Target) $expectedProfile
    if ($release -cne $expectedOutput) { throw "Packaging reads the wrong Cargo output directory for $BuildProfile." }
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
    $probe = Join-Path $fixture "app-health-rename-probe.exe"
    & rustc --edition 2024 -C debuginfo=0 (Join-Path $PSScriptRoot "app-health-rename-probe.rs") -o $probe
    if ($LASTEXITCODE -ne 0) { throw "Production rename boundary probe compilation failed." }
    $boundary = [ordered]@{
        api = "Rust std::fs::rename (fp-update fsutil::write_atomic replacement)"
        rustc = (& rustc --version)
        powershell = $PSVersionTable.PSVersion.ToString()
        destination_attributes = [IO.File]::GetAttributes($observed).ToString()
        replacement_attributes = [IO.File]::GetAttributes($replacement).ToString()
        no_delete_share = $null
        observer = $null
        snapshots_preserved = $false
    }
    try {
        if (([IO.File]::GetAttributes($observed) -band [IO.FileAttributes]::ReadOnly) -ne 0) {
            throw "Observer fixture unexpectedly created a read-only destination."
        }
        $denying = [IO.File]::Open($observed, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
        try {
            $boundary.no_delete_share = (& $probe $replacement $observed) | ConvertFrom-Json -AsHashtable
            if ($LASTEXITCODE -ne 0 -or $boundary.no_delete_share.ok -or
                [IO.File]::ReadAllText($observed) -cne "original" -or [IO.File]::ReadAllText($replacement) -cne "replacement") {
                throw "Rename probe did not respect a reader that denies delete sharing."
            }
        } finally { $denying.Dispose() }
        $handle = Open-AppHealthEvidenceFile $observed
        try {
            if ($handle -isnot [IO.FileStream] -or -not $handle.CanRead -or $handle.CanWrite) {
                throw "Evidence observer did not return the expected read-only FileStream."
            }
            $boundary.observer = (& $probe $replacement $observed) | ConvertFrom-Json -AsHashtable
            if ($LASTEXITCODE -ne 0 -or -not $boundary.observer.ok) {
                throw "Production rename failed with the evidence observer held: $($boundary.observer | ConvertTo-Json -Compress)"
            }
            if ((Read-AppHealthEvidenceFile $observed) -cne "replacement") { throw "Observer blocked atomic evidence replacement." }
            $reader = [IO.StreamReader]::new($handle)
            try {
                if ($reader.ReadToEnd() -cne "original") { throw "Held evidence handle did not preserve its original snapshot." }
            } finally { $reader.Dispose() }
            $boundary.snapshots_preserved = $true
        } finally { $handle.Dispose() }
    } finally {
        $validation = Join-Path (Split-Path -Parent $PSScriptRoot) "out/validation"
        New-Item -ItemType Directory -Force -Path $validation | Out-Null
        $boundary | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $validation "app-health-observer-boundary.json") -Encoding utf8
    }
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
    $powerShellImage = (Get-Process -Id $PID).Path
    foreach ($case in @(
        @{ command = "exit 23"; wait = 10000; normal = $true; exitCode = 23 },
        @{ command = "Start-Sleep -Seconds 60"; wait = 50; normal = $false; exitCode = $null }
    )) {
        $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($case.command))
        $process = Start-Process -FilePath $powerShellImage -ArgumentList @("-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand", $encoded) -PassThru
        try {
            $null = $process.Handle
            $normal = Wait-AppHealthProcessExit $process $case.wait
            if ($normal -ne $case.normal -or -not $process.HasExited) {
                throw "Real fixture process exit was not confirmed with the expected timeout result."
            }
            if ($case.normal -and $process.ExitCode -ne $case.exitCode) {
                throw "Real fixture process exit code was lost."
            }
        } finally {
            try {
                if (-not $process.HasExited) {
                    $process.Kill($true)
                    if (-not $process.WaitForExit(10000)) { throw "Real fixture regression child termination is unconfirmed." }
                }
            } finally { $process.Dispose() }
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
