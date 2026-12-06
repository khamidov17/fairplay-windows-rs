[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repo = Split-Path -Parent $PSScriptRoot
$root = Join-Path $repo ("out/validation/size-budget-" + [Guid]::NewGuid().ToString('N'))
$summary = $env:GITHUB_STEP_SUMMARY
New-Item -ItemType Directory -Path $root | Out-Null
function New-SizedFile([string]$Path, [long]$Size) {
    $stream = [IO.FileStream]::new($Path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try { $stream.SetLength($Size) } finally { $stream.Dispose() }
}
try {
    $env:GITHUB_STEP_SUMMARY = $null
    $cases = @(
        @{ Name = 'FairPlay-Windows-Setup.exe'; Size = 19999999L; Fails = $false },
        @{ Name = 'FairPlay-Windows-Setup.exe'; Size = 20000000L; Fails = $true },
        @{ Name = 'FairPlay-Windows-Setup.exe'; Size = 20000001L; Fails = $true },
        @{ Name = 'FairPlay-Windows.zip'; Size = 20000000L; Fails = $true },
        @{ Name = 'FairPlay.Exam-1.0.0-full.nupkg'; Size = 20000000L; Fails = $true },
        @{ Name = 'releases.win.json'; Size = 20000000L; Fails = $false }
    )
    foreach ($case in $cases) {
        $dir = Join-Path $root ([Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $dir | Out-Null
        try {
            New-SizedFile (Join-Path $dir $case.Name) $case.Size
            if ($case.Name -ne 'FairPlay-Windows-Setup.exe') { New-SizedFile (Join-Path $dir 'FairPlay-Windows-Setup.exe') 1 }
            $failed = $false
            try { & (Join-Path $PSScriptRoot 'size-report.ps1') -Dir $dir }
            catch {
                if ($_.Exception.Message -notlike 'At or above the exclusive 20000000 byte budget:*') { throw }
                $failed = $true
            }
            if ($failed -ne $case.Fails) { throw "Wrong budget result for $($case.Name) at $($case.Size) bytes." }
            $report = Get-Content -LiteralPath (Join-Path $dir 'size-report.json') -Raw | ConvertFrom-Json
            if ($report.budget_bytes -ne 20000000 -or $report.budget_exclusive -ne $true) { throw 'Wrong default report budget.' }
            $row = @($report.files | Where-Object { $_.file -eq $case.Name })
            if ($row.Count -ne 1 -or $row[0].bytes -ne $case.Size -or $row[0].over_budget -ne $case.Fails) { throw 'Report budget result disagrees with the actual artifact.' }
        } finally { Remove-Item -LiteralPath $dir -Recurse -Force }
    }
} finally {
    $env:GITHUB_STEP_SUMMARY = $summary
    Remove-Item -LiteralPath $root -Recurse -Force
}
Write-Output 'Decimal 20 MB exclusive download boundary passed for Setup, ZIP and full update packages.'
