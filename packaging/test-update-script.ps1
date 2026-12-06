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
Write-Output "Native acceptance installs are quiet and cleanup only terminates processes beneath its installation directory."
