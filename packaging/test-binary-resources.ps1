[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Version
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$binary = (Resolve-Path -LiteralPath $Path).Path
$expected = [Version]$Version
$info = [Diagnostics.FileVersionInfo]::GetVersionInfo($binary)
$expectedParts = @($expected.Major, $expected.Minor, $expected.Build, [Math]::Max(0, $expected.Revision))
$actualParts = @($info.FileMajorPart, $info.FileMinorPart, $info.FileBuildPart, $info.FilePrivatePart)
if (($actualParts -join '.') -ne ($expectedParts -join '.') -or $info.ProductName -ne 'FairPlay' -or $info.OriginalFilename -ne 'FairPlay.Shell.exe') {
    throw "The executable's Windows version resource does not match the package."
}
if (-not ('FairPlayResourceValidation' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FairPlayResourceValidation {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr LoadLibraryEx(string file, IntPtr unused, uint flags);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr FindResource(IntPtr module, IntPtr name, IntPtr type);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr LoadResource(IntPtr module, IntPtr resource);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern uint SizeofResource(IntPtr module, IntPtr resource);
    [DllImport("kernel32.dll")]
    public static extern IntPtr LockResource(IntPtr resource);
    [DllImport("kernel32.dll")]
    public static extern bool FreeLibrary(IntPtr module);
}
'@
}
$module = [FairPlayResourceValidation]::LoadLibraryEx($binary, [IntPtr]::Zero, 0x22)
if ($module -eq [IntPtr]::Zero) { throw 'Executable resources could not be opened.' }
try {
    $icon = [FairPlayResourceValidation]::FindResource($module, [IntPtr]101, [IntPtr]14)
    if ($icon -eq [IntPtr]::Zero) { throw 'FairPlay icon resource is missing.' }
    $resource = [FairPlayResourceValidation]::FindResource($module, [IntPtr]1, [IntPtr]24)
    if ($resource -eq [IntPtr]::Zero) { throw 'Windows application manifest is missing.' }
    $size = [FairPlayResourceValidation]::SizeofResource($module, $resource)
    if ($size -eq 0 -or $size -gt 65536) { throw 'Invalid Windows application manifest size.' }
    $loaded = [FairPlayResourceValidation]::LoadResource($module, $resource)
    $pointer = [FairPlayResourceValidation]::LockResource($loaded)
    if ($pointer -eq [IntPtr]::Zero) { throw 'Windows application manifest could not be read.' }
    $bytes = [byte[]]::new($size)
    [Runtime.InteropServices.Marshal]::Copy($pointer, $bytes, 0, $size)
    $text = [Text.Encoding]::UTF8.GetString($bytes).TrimEnd([char]0)
    $settings = [Xml.XmlReaderSettings]::new()
    $settings.DtdProcessing = [Xml.DtdProcessing]::Prohibit
    $settings.XmlResolver = $null
    $reader = [Xml.XmlReader]::Create([IO.StringReader]::new($text), $settings)
    try { $document = [Xml.XmlDocument]::new(); $document.XmlResolver = $null; $document.Load($reader) } finally { $reader.Dispose() }
    $controls = $document.SelectSingleNode("//*[local-name()='dependentAssembly']/*[local-name()='assemblyIdentity' and @name='Microsoft.Windows.Common-Controls' and @version='6.0.0.0' and @publicKeyToken='6595b64144ccf1df']")
    if ($null -eq $controls) { throw 'Native Windows common-controls dependency is missing.' }
    $execution = $document.SelectSingleNode("//*[local-name()='requestedExecutionLevel']")
    $dpi = $document.SelectSingleNode("//*[local-name()='dpiAwareness']")
    $compatibility = $document.SelectSingleNode("//*[local-name()='supportedOS' and @Id='{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}']")
    if ($null -eq $execution -or $execution.GetAttribute('level') -ne 'asInvoker' -or $execution.GetAttribute('uiAccess') -ne 'false' -or $null -eq $dpi -or $dpi.InnerText -ne 'PerMonitorV2' -or $null -eq $compatibility) {
        throw 'Windows privilege, DPI or compatibility manifest contract failed.'
    }
} finally {
    [FairPlayResourceValidation]::FreeLibrary($module) | Out-Null
}
Write-Output 'FairPlay Windows icon, version and application manifest passed.'
