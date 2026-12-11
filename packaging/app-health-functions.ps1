function Assert-AppHealthFixtureAuthority([string]$root, [string]$data) {
    foreach ($path in @($root, $data)) {
        if (Test-Path -LiteralPath $path) { throw "Refusing existing fixture state: $path" }
    }
    foreach ($path in @(
        "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam",
        "HKCU:\Software\Classes\fairplay",
        "HKCU:\Software\FairPlay\NativeLock",
        "HKCU:\Software\FairPlay-Dev\NativeLock",
        (Join-Path ([Environment]::GetFolderPath("Programs")) "FairPlay.lnk"),
        (Join-Path ([Environment]::GetFolderPath("Desktop")) "FairPlay.lnk")
    )) {
        if (Test-Path -LiteralPath $path) { throw "Refusing existing fixture registration: $path" }
    }
}

function New-AppHealthJournal([string]$root, [string]$version, [long]$now) {
    if ($version -notmatch '^\d+\.\d+\.\d+(\.\d+)?$' -or $version -eq "0.0.0" -or $now -le 0) {
        throw "Invalid fixture version or timestamp."
    }
    foreach ($name in @("health.ok", "update-journal.json", "previous", "staging")) {
        if (Test-Path -LiteralPath (Join-Path $root $name)) { throw "Refusing existing update authority: $name" }
    }
    $journal = [ordered]@{ state = "swapped"; from = "0.0.0"; to = $version; starts = 0; updated = $now }
    $bytes = [Text.Encoding]::UTF8.GetBytes(($journal | ConvertTo-Json -Compress))
    $stream = [IO.File]::Open((Join-Path $root "update-journal.json"), [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try {
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Flush($true)
    } finally {
        $stream.Dispose()
    }
    return $journal
}

function Test-AppHealthEvidence($journal, [string]$health, [string]$version, [long]$seededAt) {
    if ($journal -isnot [Collections.IDictionary]) { return $false }
    foreach ($key in @("state", "from", "to", "starts", "updated")) {
        if (-not $journal.Contains($key)) { return $false }
    }
    if (($journal.starts -isnot [int] -and $journal.starts -isnot [long]) -or
        ($journal.updated -isnot [int] -and $journal.updated -isnot [long])) { return $false }
    return $journal.state -ceq "confirmed" -and $journal.from -ceq "0.0.0" -and
        $journal.to -ceq $version -and $journal.starts -ge 1 -and $journal.starts -le 2 -and
        $journal.updated -ge $seededAt -and $health -ceq $version
}

function Open-AppHealthEvidenceFile([string]$path) {
    return [IO.File]::Open($path, [IO.FileMode]::Open, [IO.FileAccess]::Read,
        ([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
}

function Read-AppHealthEvidenceFile([string]$path) {
    $stream = Open-AppHealthEvidenceFile $path
    try {
        $limit = 65536
        $bytes = [byte[]]::new($limit + 1)
        $length = 0
        while ($length -lt $bytes.Length) {
            $read = $stream.Read($bytes, $length, $bytes.Length - $length)
            if ($read -eq 0) { break }
            $length += $read
        }
        if ($length -gt $limit) { throw [IO.InvalidDataException]::new("App health evidence exceeds 65536 bytes.") }
        return [Text.UTF8Encoding]::new($false, $true).GetString($bytes, 0, $length)
    } finally { $stream.Dispose() }
}

function Wait-AppHealthProcessExit($process, [int]$timeoutMs) {
    if ($process.WaitForExit($timeoutMs)) { return $true }
    $process.Kill($true)
    if (-not $process.WaitForExit(10000)) { throw "Owned process termination is unconfirmed; preserving installation." }
    return $false
}

function Assert-AppHealthCleanupAuthority([bool]$setupExited, [bool]$appExited) {
    if (-not $setupExited -or -not $appExited) { throw "Refusing uninstall while an owned process termination is unconfirmed." }
}

function Test-AppHealthChildObservation($row, $process, [int]$parentPid, [datetime]$parentStarted, [string]$image) {
    if ($row.CreationDate -isnot [datetime] -or $process.StartTime -isnot [datetime]) { return $false }
    if ($row.ProcessId -ne $process.Id -or $row.ParentProcessId -ne $parentPid -or
        $row.ExecutablePath -ine $image -or $process.Path -ine $image -or
        $row.CommandLine -notmatch '(?:^|\s)--exam-desktop(?:\s|=|$)') { return $false }
    $observed = $row.CreationDate.ToUniversalTime().Ticks
    $opened = $process.StartTime.ToUniversalTime().Ticks
    return $opened -ge $parentStarted.ToUniversalTime().Ticks -and
        ($observed - ($observed % 10)) -eq ($opened - ($opened % 10))
}

function Assert-AppHealthProcessAbsence([bool]$includeShell) {
    $filter = "Name = 'FairPlay.Watchdog.exe'"
    if ($includeShell) { $filter += " OR Name = 'FairPlay.Shell.exe'" }
    if (@(Get-CimInstance Win32_Process -Filter $filter -ErrorAction Stop).Count -ne 0) {
        throw "An unexpected FairPlay process remains; preserving installation."
    }
}

# A tracked child whose retained handle proves it exited is "exited", never "a different process". Proof needs the
# exit code, a signalled handle (WaitForExit(0)) and the creation time of the retained handle matching the CIM row;
# an unreadable image path says nothing either way. Anything unprovable returns false so the caller stays fail-closed.
function Test-AppHealthTrackedChildExited($row, $process, [int]$parentPid, [datetime]$parentStarted) {
    try {
        if (-not $process.HasExited) { return $false }
        $null = $process.ExitCode
        if (-not $process.WaitForExit(0)) { return $false }
        if ($row.CreationDate -isnot [datetime] -or $process.StartTime -isnot [datetime]) { return $false }
        if ($row.ProcessId -ne $process.Id -or $row.ParentProcessId -ne $parentPid) { return $false }
        $observed = $row.CreationDate.ToUniversalTime().Ticks
        $opened = $process.StartTime.ToUniversalTime().Ticks
        return $opened -ge $parentStarted.ToUniversalTime().Ticks -and
            ($observed - ($observed % 10)) -eq ($opened - ($opened % 10))
    } catch { return $false }
}
