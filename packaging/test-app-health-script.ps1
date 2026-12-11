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
$identityTime = [datetime]::new(2026, 12, 7, 0, 0, 1, [DateTimeKind]::Utc).AddTicks(1234560)
$identityParentTime = $identityTime.AddSeconds(-1)
$identityImage = "C:\fixture\FairPlay.Shell.exe"
$identityRow = [pscustomobject]@{ ProcessId = 123; ParentProcessId = 122; ExecutablePath = $identityImage; CommandLine = '"C:\fixture\FairPlay.Shell.exe" --exam-desktop=fixture'; CreationDate = $identityTime }
$identityProcess = [pscustomobject]@{ Id = 123; Path = $identityImage; StartTime = $identityTime.AddTicks(9) }
if (-not (Test-AppHealthChildObservation $identityRow $identityProcess 122 $identityParentTime $identityImage)) {
    throw "Matching CIM and held-process identity rejected at CIM microsecond precision."
}
foreach ($case in @(
    @{ target = $identityRow; key = "ProcessId"; value = 124 },
    @{ target = $identityRow; key = "ParentProcessId"; value = 121 },
    @{ target = $identityRow; key = "ExecutablePath"; value = "C:\other.exe" },
    @{ target = $identityRow; key = "CommandLine"; value = '"C:\fixture\FairPlay.Shell.exe" --exam-desktop-spoof' },
    @{ target = $identityRow; key = "CreationDate"; value = $null },
    @{ target = $identityRow; key = "CreationDate"; value = $identityTime.AddTicks(-10) },
    @{ target = $identityProcess; key = "Path"; value = "C:\other.exe" },
    @{ target = $identityProcess; key = "StartTime"; value = $identityTime.AddTicks(10) }
)) {
    $original = $case.target.($case.key)
    $case.target.($case.key) = $case.value
    try {
        if (Test-AppHealthChildObservation $identityRow $identityProcess 122 $identityParentTime $identityImage) {
            throw "Mismatched child observation accepted: $($case.key)."
        }
    } finally { $case.target.($case.key) = $original }
}
if (Test-AppHealthChildObservation $identityRow $identityProcess 122 $identityTime.AddSeconds(1) $identityImage) {
    throw "Process created before its supervisor was accepted."
}
& {
    $tokens = $null
    $errors = $null
    $ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot "test-app-health.ps1"), [ref]$tokens, [ref]$errors)
    if ($errors.Count -gt 0) { throw "Installed App health script does not parse." }
    $observers = @($ast.FindAll({
        param($node)
        $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -ceq "Observe-AppHealthChildren"
    }, $true))
    if ($observers.Count -ne 1) { throw "Expected one production App child observer." }
    . ([scriptblock]::Create($observers[0].Extent.Text))
    function Get-CimInstance {
        param($ClassName, $Filter)
        if ($fixtureEnumerationFailure) { throw "Injected child enumeration failure." }
        return $fixtureRows
    }
    function Get-Process {
        param($Id, $ErrorAction)
        if ($fixtureOpenFailure) { throw "Injected process observation failure." }
        return $fixtureChild
    }
    $script:installedExe = $identityImage
    $supervisor = [pscustomobject]@{ Id = 122; StartTime = $identityParentTime }
    foreach ($scenario in @("matched", "changed-creation", "open-failure", "enumeration-failure", "incomplete-row", "tracked-match", "tracked-reused")) {
        $children = @{}
        $processEvidence = [Collections.Generic.List[object]]::new()
        $script:processCleanupConfirmed = $true
        $fixtureRows = @($identityRow)
        if ($scenario -eq "incomplete-row") {
            $fixtureRows = @([pscustomobject]@{ ExecutablePath = $null; CommandLine = $null; CreationDate = $null })
        }
        $fixtureOpenFailure = $scenario -in @("open-failure", "tracked-match", "tracked-reused")
        $fixtureEnumerationFailure = $scenario -eq "enumeration-failure"
        $fixtureChild = [pscustomobject]@{ Id = 123; Path = $identityImage; StartTime = $identityTime; Handle = 123; disposed = 0 }
        $fixtureChild | Add-Member ScriptMethod Dispose { $this.disposed += 1 }
        if ($scenario -eq "changed-creation") { $fixtureChild.StartTime = $identityTime.AddSeconds(1) }
        if ($scenario -in @("tracked-match", "tracked-reused")) {
            if ($scenario -eq "tracked-reused") { $fixtureChild.StartTime = $identityTime.AddTicks(-10) }
            $children[123] = $fixtureChild
        }
        $refused = $false
        try { Observe-AppHealthChildren } catch { $refused = $true }
        if ($scenario -in @("matched", "tracked-match")) {
            $expectedEvidence = if ($scenario -eq "matched") { 1 } else { 0 }
            if ($refused -or -not $script:processCleanupConfirmed -or $children.Count -ne 1 -or
                $processEvidence.Count -ne $expectedEvidence -or $fixtureChild.disposed -ne 0) {
                throw "Matched child observation lost its retained process handle."
            }
            $fixtureChild.Dispose()
        } else {
            $expectedDisposals = if ($fixtureOpenFailure -or $fixtureEnumerationFailure -or $scenario -eq "incomplete-row") { 0 } else { 1 }
            $expectedChildren = if ($scenario -eq "tracked-reused") { 1 } else { 0 }
            if (-not $refused -or $script:processCleanupConfirmed -or $children.Count -ne $expectedChildren -or
                $processEvidence.Count -ne 0 -or $fixtureChild.disposed -ne $expectedDisposals) {
                throw "Uncertain child observation gained cleanup authority: $scenario."
            }
            $fixtureRows = @()
            $fixtureEnumerationFailure = $false
            Observe-AppHealthChildren
            $uninstallRefused = $false
            try { Assert-AppHealthCleanupAuthority $true $script:processCleanupConfirmed } catch { $uninstallRefused = $true }
            if (-not $uninstallRefused) { throw "A later empty observation erased earlier child uncertainty." }
            if ($scenario -eq "tracked-reused") { $fixtureChild.Dispose() }
        }
    }
    # Race: the retained child exited (its image path is no longer readable) while CIM still lists it.
    foreach ($scenario in @("exited-same", "exited-reused", "exited-unsignalled", "exited-no-exit-code", "exited-row-incomplete")) {
        $children = @{}
        $processEvidence = [Collections.Generic.List[object]]::new()
        $script:processCleanupConfirmed = $true
        $fixtureOpenFailure = $true
        $fixtureEnumerationFailure = $false
        $exitedRow = [pscustomobject]@{ ProcessId = 123; ParentProcessId = 122; ExecutablePath = $identityImage; CommandLine = $identityRow.CommandLine; CreationDate = $identityTime }
        if ($scenario -eq "exited-row-incomplete") { $exitedRow.CreationDate = $null }
        $fixtureRows = @($exitedRow)
        $exited = [pscustomobject]@{ Id = 123; Path = $null; StartTime = $identityTime; Handle = 123; HasExited = $true; ExitCode = 1; signalled = ($scenario -ne "exited-unsignalled") }
        if ($scenario -eq "exited-reused") { $exited.StartTime = $identityTime.AddTicks(-10) }
        if ($scenario -eq "exited-no-exit-code") { $exited.PSObject.Properties.Remove("ExitCode") }
        $exited | Add-Member ScriptMethod WaitForExit { param($ms) if ($ms -ne 0) { throw "Exit proof must not block." }; return $this.signalled }
        $children[123] = $exited
        $refused = $false
        try { Observe-AppHealthChildren } catch { $refused = $true }
        if ($scenario -eq "exited-same") {
            if ($refused -or -not $script:processCleanupConfirmed -or $children.Count -ne 1) {
                throw "A tracked launcher that proved its exit was treated as a different process."
            }
        } else {
            if (-not $refused -or $script:processCleanupConfirmed) { throw "Unprovable exit gained cleanup authority: $scenario." }
            $uninstallRefused = $false
            try { Assert-AppHealthCleanupAuthority $true $script:processCleanupConfirmed } catch { $uninstallRefused = $true }
            if (-not $uninstallRefused) { throw "Unprovable exit did not deny uninstall: $scenario." }
        }
    }
}
& {
    $tokens = $null
    $errors = $null
    $ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot "test-app-health.ps1"), [ref]$tokens, [ref]$errors)
    if ($errors.Count -gt 0) { throw "Installed App health script does not parse." }
    $cleanup = @($ast.FindAll({
        param($node)
        $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -ceq "Stop-AppHealthProcesses"
    }, $true))
    if ($cleanup.Count -ne 1) { throw "Expected one production App process cleanup function." }
    . ([scriptblock]::Create($cleanup[0].Extent.Text))
    function Assert-AppHealthProcessAbsence {
        param($includeShell)
        if ($includeShell) {
            $events.Add("inventory-after")
            if ($scenario -eq "survivor-after") { throw "Injected unexpected shell survivor." }
        } else {
            $events.Add("inventory-before")
            if ($scenario -eq "helper-before") { throw "Injected unexpected recovery helper." }
        }
    }
    function Observe-AppHealthChildren {
        $events.Add("observe")
        if (-not $supervisor.HasExited) { throw "Child observation raced a running supervisor." }
        if ($scenario -eq "observation-failure") { throw "Injected final child observation failure." }
        $children[124] = $lateChild
    }
    function Wait-AppHealthProcessExit {
        param($process, $timeoutMs)
        $events.Add("child-wait")
        if ($timeoutMs -ne 5000) { throw "Child cleanup lost its bounded wait." }
        if ($scenario -eq "child-failure") { throw "Injected child termination uncertainty." }
        $process.HasExited = $true
        return $true
    }
    foreach ($scenario in @("late-child", "already-exited", "kill-failure", "wait-failure", "observation-failure", "child-failure", "prior-uncertainty", "helper-before", "survivor-after")) {
        $children = @{}
        $checks = [Collections.Generic.List[object]]::new()
        $events = [Collections.Generic.List[string]]::new()
        $script:processCleanupConfirmed = $scenario -ne "prior-uncertainty"
        $supervisor = [pscustomobject]@{ HasExited = $scenario -eq "already-exited" }
        $supervisor | Add-Member ScriptMethod Kill {
            if ($args.Count -ne 0) { throw "Supervisor stop must not reopen descendant PIDs." }
            $events.Add("supervisor-kill")
            if ($scenario -eq "kill-failure") { throw "Injected supervisor termination failure." }
            $this.HasExited = $true
        }
        $supervisor | Add-Member ScriptMethod WaitForExit {
            param($timeoutMs)
            $events.Add("supervisor-wait")
            if ($timeoutMs -ne 10000) { throw "Supervisor cleanup lost its bounded wait." }
            return $scenario -ne "wait-failure"
        }
        $lateChild = [pscustomobject]@{ HasExited = $false }
        $lateChild | Add-Member ScriptMethod CloseMainWindow {
            $events.Add("child-close")
            return $true
        }
        if ($scenario -in @("kill-failure", "wait-failure", "observation-failure")) { $children[124] = $lateChild }
        Stop-AppHealthProcesses
        $expected = switch ($scenario) {
            "kill-failure" { @("supervisor-kill", "child-close", "child-wait") }
            "wait-failure" { @("supervisor-kill", "supervisor-wait", "child-close", "child-wait") }
            "observation-failure" { @("supervisor-kill", "supervisor-wait", "observe", "child-close", "child-wait") }
            "already-exited" { @("supervisor-wait", "observe", "child-close", "child-wait") }
            default { @("supervisor-kill", "supervisor-wait", "observe", "child-close", "child-wait") }
        }
        $expected = @("inventory-before") + @($expected) + @("inventory-after")
        if (($events.ToArray() | ConvertTo-Json -Compress) -cne ($expected | ConvertTo-Json -Compress)) {
            throw "Process cleanup lost its no-more-supervisor-spawns boundary: $scenario."
        }
        $expectedAuthority = $scenario -in @("late-child", "already-exited")
        if ($script:processCleanupConfirmed -ne $expectedAuthority) {
            throw "Process cleanup granted incorrect uninstall authority: $scenario."
        }
        if ($expectedAuthority -and (-not $lateChild.HasExited -or $children.Count -ne 1 -or $checks.Count -ne 0)) {
            throw "A child created before supervisor termination escaped cleanup: $scenario."
        }
        if ($scenario -in @("kill-failure", "wait-failure", "observation-failure") -and -not $lateChild.HasExited) {
            throw "A retained child escaped best-effort cleanup after supervisor uncertainty: $scenario."
        }
        if ($scenario -in @("kill-failure", "wait-failure", "observation-failure", "child-failure", "helper-before", "survivor-after") -and $checks.Count -ne 1) {
            throw "Process cleanup omitted uncertainty evidence: $scenario."
        }
    }
}
& {
    function Get-CimInstance {
        param($ClassName, $Filter, $ErrorAction)
        if ($ClassName -cne "Win32_Process" -or $ErrorAction -cne "Stop") { throw "Process inventory lost fail-closed enumeration." }
        $script:inventoryFilter = $Filter
        if ($inventoryFailure) { throw "Injected inventory failure." }
        return $inventoryRows
    }
    foreach ($includeShell in @($false, $true)) {
        foreach ($scenario in @("empty", "foreign-same-name", "missing-identity", "enumeration-failure")) {
            $inventoryFailure = $scenario -eq "enumeration-failure"
            $inventoryRows = switch ($scenario) {
                "foreign-same-name" { @([pscustomobject]@{ ExecutablePath = "C:\other\FairPlay.Watchdog.exe"; ProcessId = 999 }) }
                "missing-identity" { @([pscustomobject]@{ ExecutablePath = $null; ProcessId = $null }) }
                default { @() }
            }
            $refused = $false
            try { Assert-AppHealthProcessAbsence $includeShell } catch { $refused = $true }
            if ($refused -ne ($scenario -ne "empty")) { throw "Unexpected process inventory granted uninstall authority: $scenario." }
            $expectedFilter = "Name = 'FairPlay.Watchdog.exe'"
            if ($includeShell) { $expectedFilter += " OR Name = 'FairPlay.Shell.exe'" }
            if ($script:inventoryFilter -cne $expectedFilter) { throw "Unexpected process inventory narrowed its deny-only scope." }
        }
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
