[CmdletBinding()]
param()
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$tokens = $null
$errors = $null
$source = Join-Path $PSScriptRoot "test-update-path.ps1"
$ast = [System.Management.Automation.Language.Parser]::ParseFile($source, [ref]$tokens, [ref]$errors)
if ($errors.Count -gt 0) { throw "Updater script did not parse." }
$installCalls = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and $node.GetCommandName() -eq "Invoke-Setup"
}, $true))
if ($installCalls.Count -ne 2) { throw "Expected real-package and probe native installation calls." }
foreach ($call in $installCalls) {
    $arguments = @($call.FindAll({ param($node)
        $node -is [System.Management.Automation.Language.StringConstantExpressionAst]
    }, $true) | ForEach-Object Value)
    if ($arguments -notcontains "--quiet" -or $arguments -notcontains "--no-launch" -or $arguments -contains "--silent") {
        throw "Native acceptance installations must suppress dialogs and application launch: $($call.Extent.Text)"
    }
}
$functions = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq "Stop-App"
}, $true))
if ($functions.Count -ne 1) { throw "Expected exactly one updater process cleanup function." }
. ([scriptblock]::Create($functions[0].Extent.Text))
$diagnosticFunctions = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq "Show-SetupDiagnostic"
}, $true))
if ($diagnosticFunctions.Count -ne 1) { throw "Expected exactly one setup diagnostic function." }
. ([scriptblock]::Create($diagnosticFunctions[0].Extent.Text))

$setupFunctions = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq "Invoke-Setup"
}, $true))
if ($setupFunctions.Count -ne 1) { throw "Expected exactly one setup invocation function." }
. ([scriptblock]::Create($setupFunctions[0].Extent.Text))
function Start-Process {
    param($FilePath, $ArgumentList, [switch]$PassThru)
    if ($FilePath -ne "fixture.exe" -or -not $PassThru) { throw "Unexpected setup process invocation." }
    return $script:fixtureSetup
}
$installAst = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot "test-install-ci.ps1"), [ref]$tokens, [ref]$errors)
if ($errors.Count -gt 0) { throw "Install script did not parse." }
$installFunctions = @($installAst.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq "Run-Setup"
}, $true))
if ($installFunctions.Count -ne 1) { throw "Expected exactly one install invocation function." }
. ([scriptblock]::Create($installFunctions[0].Extent.Text))
$setup = "fixture.exe"
foreach ($invoker in @("Invoke-Setup", "Run-Setup")) {
    foreach ($case in @(
        @{ ExitCode = 0; Finished = $true; Error = "" },
        @{ ExitCode = 1; Finished = $true; Error = "Setup returned exit code 1." },
        @{ ExitCode = 2; Finished = $true; Error = "Setup returned exit code 2." },
        @{ ExitCode = 0; Finished = $false; Error = "Setup did not finish in 12 minutes." }
    )) {
        $script:fixtureSetup = [pscustomobject]@{ ExitCode = $case.ExitCode; Finished = $case.Finished; Killed = $false; Disposed = $false }
        $script:fixtureSetup | Add-Member -MemberType ScriptMethod -Name WaitForExit -Value {
            param($milliseconds)
            if ($milliseconds -ne 720000) { throw "Incorrect setup deadline." }
            return $this.Finished
        }
        $script:fixtureSetup | Add-Member -MemberType ScriptMethod -Name Kill -Value { param($entireProcessTree)
            if (-not $entireProcessTree) { throw "Setup timeout must terminate its process tree." }
            $this.Killed = $true
        }
        $script:fixtureSetup | Add-Member -MemberType ScriptMethod -Name Dispose -Value { $this.Disposed = $true }
        $expected = $case.Error
        if ($invoker -eq "Run-Setup") {
            if (-not $case.Finished) { $expected = "Installer exceeded the twelve-minute test deadline." }
            elseif ($case.ExitCode -ne 0) { $expected = "Installer returned $($case.ExitCode)." }
        }
        $failure = ""
        try {
            if ($invoker -eq "Invoke-Setup") {
                $code = Invoke-Setup "fixture.exe" @("--quiet", "--no-launch")
                if ($code -ne 0) { throw "Invalid successful setup code." }
            } else {
                Run-Setup @("--quiet", "--no-launch")
            }
        } catch {
            $failure = $_.Exception.Message
        }
        if ($failure -ne $expected) { throw "Setup failure was not preserved: '$failure'." }
        if ($script:fixtureSetup.Killed -eq $case.Finished -or -not $script:fixtureSetup.Disposed) {
            throw "Setup process cleanup did not match its completion state."
        }
    }
}

function Get-Process {
    param($ErrorAction)
    return $script:fixtureProcesses
}
function Start-Sleep {
    param($Milliseconds)
}
function Get-Content {
    param($LiteralPath, $Tail, $ErrorAction)
    if ($Tail -ne 40 -or $ErrorAction -ne "Stop") { throw "Invalid diagnostic read bounds." }
    if ($script:diagnosticReadFails) { throw "Synthetic missing or unreadable log." }
    return $script:diagnosticLines
}
function Write-Host {
    param($Object)
    $script:diagnosticOutput.Add([string]$Object)
}

$script:diagnosticOutput = [System.Collections.Generic.List[string]]::new()
$script:diagnosticReadFails = $false
$script:diagnosticLines = @("old entry") * 100 + @(("x" * 2000), "failed: synthetic install error")
Show-SetupDiagnostic "synthetic setup log"
if ($script:diagnosticOutput.Count -ne 41) { throw "Setup diagnostic line limit was not enforced." }
if ($script:diagnosticOutput[-1] -ne "failed: synthetic install error") { throw "Setup failure tail was lost." }
if (@($script:diagnosticOutput | Where-Object Length -gt 1000).Count -ne 0) { throw "Setup diagnostic character limit was not enforced." }
$script:diagnosticOutput.Clear()
$script:diagnosticReadFails = $true
Show-SetupDiagnostic "synthetic missing log"
if ($script:diagnosticOutput.Count -ne 1 -or $script:diagnosticOutput[0] -notmatch "original test failure is retained") {
    throw "Missing setup log obscured the original failure."
}

foreach ($root in @('C:\Users\runner\AppData\Local\FairPlay.Exam', 'C:\Users\runner\AppData\Local\FairPlay.Exam\')) {
    $base = $root.TrimEnd('\')
    $script:fixtureProcesses = @(
        [pscustomobject]@{ Path = "$base\current\FairPlay.Shell.exe"; Expected = $true; Killed = $false },
        [pscustomobject]@{ Path = "$($base.ToLowerInvariant())\updater\FairPlay.Shell.exe"; Expected = $true; Killed = $false },
        [pscustomobject]@{ Path = "${base}Backup\tool.exe"; Expected = $false; Killed = $false },
        [pscustomobject]@{ Path = "${base}.exe"; Expected = $false; Killed = $false },
        [pscustomobject]@{ Path = $null; Expected = $false; Killed = $false }
    )
    foreach ($process in $script:fixtureProcesses) {
        $process | Add-Member -MemberType ScriptMethod -Name Kill -Value { $this.Killed = $true }
    }
    Stop-App
    foreach ($process in $script:fixtureProcesses) {
        if ($process.Killed -ne $process.Expected) { throw "Incorrect cleanup decision for '$($process.Path)' with root '$root'." }
    }
}
$installDiagnostics = @($installAst.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq "Show-SetupDiagnostic"
}, $true))
if ($installDiagnostics.Count -ne 1) { throw "Expected exactly one installer diagnostic function." }
. ([scriptblock]::Create($installDiagnostics[0].Extent.Text))
$script:diagnosticReadFails = $false
$script:diagnosticOutput.Clear()
Show-SetupDiagnostic "synthetic install setup log"
if ($script:diagnosticOutput.Count -ne 41 -or $script:diagnosticOutput[-1] -ne "failed: synthetic install error") {
    throw "Installer setup diagnostic did not preserve the bounded failure tail."
}
if (@($script:diagnosticOutput | Where-Object Length -gt 1000).Count -ne 0) { throw "Installer diagnostic character limit was not enforced." }
$script:diagnosticReadFails = $true
$script:diagnosticOutput.Clear()
Show-SetupDiagnostic "synthetic missing install log"
if ($script:diagnosticOutput.Count -ne 1 -or $script:diagnosticOutput[0] -notmatch "original test failure is retained") {
    throw "Missing installer setup log obscured the original failure."
}
Write-Output "Native acceptance installs are quiet and cleanup only terminates processes beneath its installation directory."
