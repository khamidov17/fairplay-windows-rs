<#
.SYNOPSIS
  The upgrade path students really take: the published C# FairPlay 0.9.4 -> the Rust app -> the next Rust version,
  plus a broken update that must leave the working version in place. Runs only on a disposable GitHub Windows runner.
.DESCRIPTION
  Everything runs against the PUBLIC C# installer (FairPlay-Windows-Setup.exe of release v0.9.4, SHA-256 pinned below)
  and Rust packages built from this commit with a test build configuration (an https server on 127.0.0.1 with a
  self-signed certificate that the runner trusts and the build pins).
  The released C# app is a release build: its server address and TLS pins are embedded in FairPlay.Shell.dll and
  nothing can change them at run time. To make the REAL C# updater talk to the fake server, scenario R1 rewrites that
  one embedded JSON resource inside the installed copy (same byte length; only ServerUrl and Pins change). All C#
  update code that runs afterwards is the shipped code.

  R1  The real C# app, below the server minimum, updates itself from the server feed (Velopack, what a forced update does).
  R2  What the C# 0.9.2+ "setup update" does: the Rust Setup.exe is started with --silent while the C# app is running,
      the C# app exits, and its PowerShell relaunch command starts whatever is at the old exe path.
  R3  Velopack's Update.exe applies the Rust package directly (the step the C# updater runs after its download).
  After each: Rust app installed and running, C# files gone, data and identity files kept, shortcuts, uninstall entry,
  migration record. Then, with the Rust app installed: bad advertised hash is refused (S1), Rust -> Rust update
  through the real app (S2), a release that fails its first start is rolled back (S3), uninstall keeps the data (S4).
  Results: out/validation/migration.json and .md; server request log, config summary and screenshots in out/validation/.
#>
[CmdletBinding()]
param(
    [string]$BuildProfile = "release",
    [string]$VersionA = "0.10.0",
    [string]$VersionB = "0.10.1",
    [string]$VersionC = "0.10.2",
    [int]$Port = 18444,
    [string[]]$Scenarios = @("R1", "R2", "R3", "S")
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_OS -ne "Windows") {
    throw "Migration validation is restricted to disposable GitHub Windows runners."
}
$CSharpUrl = "https://github.com/avazbekkhamidovedu-creator/fairplay-download/releases/download/v0.9.4/FairPlay-Windows-Setup.exe"
$CSharpSha256 = "490b82661c58e3198ffc06572a425c1e8bf1b103009e0896f153a78daa474925"
$CSharpVersion = "0.9.4"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
$validation = Join-Path $repo "out/validation"
$work = Join-Path $repo "out/migration"
$root = Join-Path ([Environment]::GetFolderPath("LocalApplicationData")) "FairPlay.Exam"
$data = Join-Path ([Environment]::GetFolderPath("LocalApplicationData")) "FairPlay"
$current = Join-Path $root "current"
$mainExe = Join-Path $current "FairPlay.Shell.exe"
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\FairPlay.Exam"
$protocolKey = "HKCU:\Software\Classes\fairplay"
$startMenu = [Environment]::GetFolderPath("Programs")
$desktop = [Environment]::GetFolderPath("Desktop")
$results = [System.Collections.Generic.List[object]]::new()
$firewall = [System.Collections.Generic.List[string]]::new()
$script:server = $null
$script:certThumbprint = $null
$serverLog = Join-Path $validation "server-requests.jsonl"
$controlFile = Join-Path $work "control.json"
$serveRoot = Join-Path $work "serve"
New-Item -ItemType Directory -Force -Path $validation, $work, $serveRoot | Out-Null

foreach ($path in @($root, $data, $uninstallKey, $protocolKey, "HKCU:\Software\FairPlay\NativeLock", "HKCU:\Software\FairPlay-Dev\NativeLock")) {
    if (Test-Path -LiteralPath $path) { throw "Refusing to overwrite an existing installation or exam data: $path" }
}

# ---------------------------------------------------------------------------------------------------- helpers

function Check([string]$name, [bool]$ok, [string]$detail = "") {
    $results.Add([ordered]@{ check = $name; ok = $ok; detail = $detail })
    Write-Host ("{0}  {1}  {2}" -f $(if ($ok) { "PASS" } else { "FAIL" }), $name, $detail)
}
function Require([string]$name, [bool]$ok, [string]$detail = "") {
    Check $name $ok $detail
    if (-not $ok) { throw "Required step failed: $name" }
}
function Wait-Until([scriptblock]$condition, [int]$seconds = 60, [int]$pollMs = 500) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt $seconds) {
        if (& $condition) { return $true }
        Start-Sleep -Milliseconds $pollMs
    }
    return [bool](& $condition)
}
function Hash([string]$path) {
    if (Test-Path -LiteralPath $path -PathType Leaf) {
        try { return (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() } catch { return "unreadable" }
    }
    return "missing"
}
function Snap([string]$name) {
    try {
        Add-Type -AssemblyName System.Windows.Forms, System.Drawing
        $bounds = [Windows.Forms.SystemInformation]::VirtualScreen
        $bitmap = [Drawing.Bitmap]::new($bounds.Width, $bounds.Height)
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        $graphics.CopyFromScreen($bounds.Location, [Drawing.Point]::Empty, $bounds.Size)
        $bitmap.Save((Join-Path $validation "screen-$name.png"), [Drawing.Imaging.ImageFormat]::Png)
        $graphics.Dispose(); $bitmap.Dispose()
    } catch { Write-Host "screenshot $name failed: $($_.Exception.Message)" }
}
function App-Processes {
    $prefix = $root.TrimEnd('\') + '\'
    @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase) })
}
# The app writes its diagnostics to stderr when it runs on the normal desktop (the exam desktop is unavailable on the
# elevated runner), so its output is kept as evidence.
function Start-RustApp([string]$tag) {
    Start-Process -FilePath $mainExe -WorkingDirectory $current `
        -RedirectStandardOutput (Join-Path $validation "app-$tag-stdout.log") -RedirectStandardError (Join-Path $validation "app-$tag-stderr.log") | Out-Null
}
# The exact Windows call the Rust updater uses to find its proxy (fp-windows proxy.rs), run with the same options, so the
# runner's answer is on record: a failure here means the Rust app refuses the request before it ever connects.
function Probe-WinHttpProxy([string]$url) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FpWinHttp {
    [StructLayout(LayoutKind.Sequential)] public struct IeConfig { public bool AutoDetect; public IntPtr AutoConfigUrl; public IntPtr Proxy; public IntPtr Bypass; }
    [StructLayout(LayoutKind.Sequential)] public struct AutoOptions { public uint Flags; public uint DetectFlags; public IntPtr ConfigUrl; public IntPtr Reserved; public uint ReservedLength; public bool AutoLogon; }
    [StructLayout(LayoutKind.Sequential)] public struct ProxyInfo { public uint AccessType; public IntPtr Proxy; public IntPtr Bypass; }
    [DllImport("winhttp.dll", SetLastError=true)] public static extern bool WinHttpGetIEProxyConfigForCurrentUser(out IeConfig config);
    [DllImport("winhttp.dll", CharSet=CharSet.Unicode, SetLastError=true)] public static extern IntPtr WinHttpOpen(string agent, uint type, IntPtr proxy, IntPtr bypass, uint flags);
    [DllImport("winhttp.dll", CharSet=CharSet.Unicode, SetLastError=true)] public static extern bool WinHttpGetProxyForUrl(IntPtr session, string url, ref AutoOptions options, out ProxyInfo info);
    public static string Run(string url) {
        IeConfig config;
        if (!WinHttpGetIEProxyConfigForCurrentUser(out config)) return "IE proxy config failed, error " + Marshal.GetLastWin32Error();
        string text = "IE config: autodetect=" + config.AutoDetect + " pac=" + (config.AutoConfigUrl == IntPtr.Zero ? "" : Marshal.PtrToStringUni(config.AutoConfigUrl)) + " static=" + (config.Proxy == IntPtr.Zero ? "" : Marshal.PtrToStringUni(config.Proxy));
        if (!config.AutoDetect && config.AutoConfigUrl == IntPtr.Zero) return text + "; static route only (no WinHttpGetProxyForUrl call)";
        IntPtr session = WinHttpOpen("FairPlay/NativeProxy", 1, IntPtr.Zero, IntPtr.Zero, 0);
        AutoOptions options = new AutoOptions();
        options.AutoLogon = true;
        if (config.AutoConfigUrl != IntPtr.Zero) { options.Flags |= 2; options.ConfigUrl = config.AutoConfigUrl; }
        if (config.AutoDetect) { options.Flags |= 1; options.DetectFlags = 3; }
        ProxyInfo info;
        bool ok = WinHttpGetProxyForUrl(session, url, ref options, out info);
        return text + "; WinHttpGetProxyForUrl ok=" + ok + (ok ? " access_type=" + info.AccessType : " error=" + Marshal.GetLastWin32Error());
    }
}
'@ -ErrorAction SilentlyContinue
    try { [FpWinHttp]::Run($url) } catch { "probe failed: $($_.Exception.Message)" }
}
# Evidence about what the app does on the network while no update request reaches the test server.
$script:lastProbe = [DateTime]::MinValue
$script:probeCount = 0
function Probe-Network([string]$tag) {
    if (([DateTime]::UtcNow - $script:lastProbe).TotalSeconds -lt 15) { return }
    $script:lastProbe = [DateTime]::UtcNow
    $file = Join-Path $validation "network-$tag.txt"
    $ids = @(App-Processes | ForEach-Object { $_.Id })
    Add-Content -LiteralPath $file -Value ("--- " + [DateTime]::UtcNow.ToString("o") + " app pids: " + ($ids -join ","))
    foreach ($p in @(App-Processes)) {
        try { Add-Content -LiteralPath $file -Value ("  pid {0} responding={1} cpu={2:n1}s threads={3} window='{4}'" -f $p.Id, $p.Responding, $p.CPU, $p.Threads.Count, $p.MainWindowTitle) } catch {}
    }
    $script:probeCount++
    Snap ("$tag-t" + $script:probeCount)
    try {
        $rows = @(Get-NetTCPConnection -ErrorAction SilentlyContinue | Where-Object { $ids -contains $_.OwningProcess -or $_.RemotePort -eq $Port -or $_.LocalPort -eq $Port })
        foreach ($row in $rows) { Add-Content -LiteralPath $file -Value ("  {0}:{1} -> {2}:{3} {4} pid {5}" -f $row.LocalAddress, $row.LocalPort, $row.RemoteAddress, $row.RemotePort, $row.State, $row.OwningProcess) }
    } catch { Add-Content -LiteralPath $file -Value "  connection query failed: $($_.Exception.Message)" }
    if (-not (Test-Path -LiteralPath (Join-Path $validation "network-$tag-proxy.txt"))) {
        $text = (& netsh winhttp show proxy 2>&1 | Out-String)
        $text += (Get-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings" -ErrorAction SilentlyContinue | Format-List ProxyEnable, ProxyServer, AutoConfigURL, AutoDetect | Out-String)
        $text += ((Get-ChildItem Env: | Where-Object { $_.Name -match "proxy" } | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join "`n")
        $text += "`n" + (Probe-WinHttpProxy "https://127.0.0.1:$Port/api/app/update?platform=windows&version=$VersionA")
        Set-Content -LiteralPath (Join-Path $validation "network-$tag-proxy.txt") -Value $text
    }
}
function Stop-App {
    # Ask politely first so the app flushes its diagnostics log; a killed app loses its buffered lines.
    foreach ($p in App-Processes) { try { if ($p.MainWindowHandle -ne 0) { [void]$p.CloseMainWindow() } } catch {} }
    Start-Sleep -Seconds 6
    for ($attempt = 0; $attempt -lt 4; $attempt++) {
        foreach ($p in App-Processes) { try { $p.Kill($true); $p.WaitForExit(5000) | Out-Null } catch {} }
        Start-Sleep -Milliseconds 400
        if (@(App-Processes).Count -eq 0) { return }
    }
}
function Run-Exe([string]$exe, [string[]]$arguments, [int]$seconds = 600) {
    $p = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru
    try {
        if (-not $p.WaitForExit($seconds * 1000)) { $p.Kill($true); throw "Executable exceeded its deadline: $([IO.Path]::GetFileName($exe))" }
        return $p.ExitCode
    } finally { $p.Dispose() }
}
function Rust-Version([string]$exe) {
    $out = Join-Path $work "version.txt"
    Remove-Item -LiteralPath $out -ErrorAction SilentlyContinue
    $p = Start-Process -FilePath $exe -ArgumentList "--version" -PassThru -RedirectStandardOutput $out -WindowStyle Hidden
    try {
        if (-not $p.WaitForExit(15000)) { $p.Kill(); return "timeout" }
        if ($p.ExitCode -ne 0 -or -not (Test-Path -LiteralPath $out)) { return "exit-$($p.ExitCode)" }
        return (Get-Content -LiteralPath $out -Raw).Trim()
    } finally { $p.Dispose() }
}
function Set-Control([hashtable]$values) {
    $base = @{ feed = ""; latest = ""; min = ""; setup = ""; corrupt_package_sha = $false; corrupt_setup_sha = $false; offline = $false }
    foreach ($key in $values.Keys) { $base[$key] = $values[$key] }
    $temp = "$controlFile.tmp"
    ($base | ConvertTo-Json -Compress) | Set-Content -LiteralPath $temp -Encoding utf8
    Move-Item -LiteralPath $temp -Destination $controlFile -Force
}
function Requests([string]$pattern) {
    if (-not (Test-Path -LiteralPath $serverLog)) { return @() }
    @(Get-Content -LiteralPath $serverLog | Where-Object { $_ -match $pattern })
}
function Rotate-Log([string]$tag) {
    if (Test-Path -LiteralPath $serverLog) {
        Copy-Item -LiteralPath $serverLog -Destination (Join-Path $validation "requests-$tag.jsonl") -Force
        Remove-Item -LiteralPath $serverLog -Force -ErrorAction SilentlyContinue
    }
}
# Browser files that exist only while a process runs (metrics, lock, rename temp files, caches): never user data.
$script:volatile = '\.tmp$|BrowserMetrics|(^|/)(Crashpad|GPUCache|Code Cache|ShaderCache|GrShaderCache|DawnGraphiteCache|DawnWebGPUCache|Cache)/|(^|/)(LOCK|lockfile|SingletonLock|SingletonCookie|SingletonSocket)$|^logs/|\.pma$'
function Inventory {
    $map = @{}
    # The running app deletes temp files and folders while this walks the tree; a vanished entry can end the
    # enumeration with a terminating error, so walk again (up to 5 times) and keep the last complete result.
    for ($attempt = 1; $attempt -le 5; $attempt++) {
        $map = @{}
        try {
            if (Test-Path -LiteralPath $data) {
                Get-ChildItem -LiteralPath $data -File -Recurse -Force -ErrorAction SilentlyContinue | ForEach-Object {
                    $relative = [IO.Path]::GetRelativePath($data, $_.FullName).Replace('\', '/')
                    if ($relative -notmatch $script:volatile) { $map[$relative] = Hash $_.FullName }
                }
            }
            return $map
        } catch {
            if ($attempt -eq 5) { throw }
            Start-Sleep -Milliseconds 500
        }
    }
}
function Shortcut-Target([string]$lnk) {
    if (-not (Test-Path -LiteralPath $lnk)) { return "" }
    $shell = New-Object -ComObject WScript.Shell
    $target = $shell.CreateShortcut($lnk).TargetPath
    [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell)
    return $target
}
function FairPlay-Shortcuts {
    @(Get-ChildItem -LiteralPath $startMenu, $desktop -Filter "FairPlay*.lnk" -File -ErrorAction SilentlyContinue)
}

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
public static class FpUi {
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern IntPtr OpenDesktop(string name, uint flags, bool inherit, uint access);
    [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr d);
    [DllImport("user32.dll", SetLastError=true)] static extern bool SetThreadDesktop(IntPtr d);
    [DllImport("user32.dll")] static extern bool EnumDesktopWindows(IntPtr d, EnumProc p, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr w, EnumProc p, IntPtr l);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    const uint BM_CLICK = 0x00F5;
    static string Text(IntPtr h) { var s = new StringBuilder(512); GetWindowText(h, s, s.Capacity); return s.ToString(); }
    static string Class(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, s.Capacity); return s.ToString(); }
    static string Clean(string s) { return s.Replace("&", "").Trim(); }
    static T OnDesktop<T>(string name, Func<IntPtr, T> work, T fallback) {
        T result = fallback;
        var t = new Thread(() => {
            IntPtr d = OpenDesktop(name, 0, false, 0x1FF);
            if (d == IntPtr.Zero) return;
            try { if (SetThreadDesktop(d)) result = work(d); } finally { }
        });
        t.Start();
        if (!t.Join(15000)) return fallback;
        return result;
    }
    // One line per visible top-level window: class | title | pid | buttons
    public static string Windows(string desktop) {
        return OnDesktop(desktop, d => {
            var lines = new List<string>();
            EnumDesktopWindows(d, (h, l) => {
                if (!IsWindowVisible(h)) return true;
                uint pid; GetWindowThreadProcessId(h, out pid);
                var buttons = new List<string>();
                EnumChildWindows(h, (c, l2) => { if (Class(c).Equals("Button", StringComparison.OrdinalIgnoreCase)) buttons.Add(Clean(Text(c))); return true; }, IntPtr.Zero);
                lines.Add(Class(h) + " | " + Text(h) + " | pid " + pid + " | [" + string.Join(", ", buttons) + "]");
                return true;
            }, IntPtr.Zero);
            return string.Join("\n", lines);
        }, "(desktop not available)");
    }
    public static bool ClickButton(string desktop, string text) {
        return OnDesktop(desktop, d => {
            bool clicked = false;
            EnumDesktopWindows(d, (h, l) => {
                if (clicked || !IsWindowVisible(h)) return true;
                EnumChildWindows(h, (c, l2) => {
                    if (!clicked && Class(c).Equals("Button", StringComparison.OrdinalIgnoreCase) && Clean(Text(c)).Equals(text, StringComparison.OrdinalIgnoreCase)) {
                        clicked = PostMessage(c, BM_CLICK, IntPtr.Zero, IntPtr.Zero);
                    }
                    return !clicked;
                }, IntPtr.Zero);
                return !clicked;
            }, IntPtr.Zero);
            return clicked;
        }, false);
    }
}
'@
function Click-AppButton([string]$text) {
    foreach ($desktopName in @("FairPlayExam", "Default")) {
        if ([FpUi]::ClickButton($desktopName, $text)) { Write-Host "clicked '$text' on desktop $desktopName"; return $true }
    }
    return $false
}
function Describe-Windows {
    foreach ($desktopName in @("Default", "FairPlayExam")) { "[$desktopName]`n" + [FpUi]::Windows($desktopName) }
}

# ---------------------------------------------------------------------------------------------- machine and server

function Block-Internet([string]$program) {
    $rule = "FairPlayMigration-" + [guid]::NewGuid().ToString("N")
    New-NetFirewallRule -Name $rule -DisplayName $rule -Direction Outbound -Action Block -Program $program -RemoteAddress Internet -Profile Any | Out-Null
    $firewall.Add($rule)
}
function New-TestCertificate {
    $rsa = [Security.Cryptography.RSA]::Create(2048)
    $request = [Security.Cryptography.X509Certificates.CertificateRequest]::new("CN=FairPlay migration test server", $rsa,
        [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $san = [Security.Cryptography.X509Certificates.SubjectAlternativeNameBuilder]::new()
    $san.AddIpAddress([Net.IPAddress]::Loopback)
    $san.AddDnsName("localhost")
    $request.CertificateExtensions.Add($san.Build())
    $request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]::new($false, $false, 0, $true))
    $usage = [Security.Cryptography.OidCollection]::new()
    [void]$usage.Add([Security.Cryptography.Oid]::new("1.3.6.1.5.5.7.3.1"))
    $request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($usage, $true))
    $request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509KeyUsageExtension]::new(
        [Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature -bor [Security.Cryptography.X509Certificates.X509KeyUsageFlags]::KeyEncipherment, $true))
    $cert = $request.CreateSelfSigned([DateTimeOffset]::UtcNow.AddDays(-1), [DateTimeOffset]::UtcNow.AddDays(2))
    $certPem = Join-Path $work "server-cert.pem"
    $keyPem = Join-Path $work "server-key.pem"
    Set-Content -LiteralPath $certPem -Value $cert.ExportCertificatePem() -Encoding ascii
    Set-Content -LiteralPath $keyPem -Value $rsa.ExportPkcs8PrivateKeyPem() -Encoding ascii
    $cer = Join-Path $work "server-cert.cer"
    [IO.File]::WriteAllBytes($cer, $cert.Export([Security.Cryptography.X509Certificates.X509ContentType]::Cert))
    $imported = Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\Root
    $script:certThumbprint = $imported.Thumbprint
    return [ordered]@{ cert = $certPem; key = $keyPem; pin = [Convert]::ToBase64String([Security.Cryptography.SHA256]::HashData($cert.RawData)) }
}
function Start-Server([hashtable]$tls) {
    Set-Control @{}
    $script:server = Start-Process -FilePath python -PassThru -WindowStyle Hidden -ArgumentList @("-B", (Join-Path $PSScriptRoot "test/migration-server.py"),
        "--root", $serveRoot, "--control", $controlFile, "--log", $serverLog, "--cert", $tls.cert, "--key", $tls.key, "--port", $Port) `
        -RedirectStandardError (Join-Path $validation "server-stderr.log")
    $ok = Wait-Until { try { (Invoke-WebRequest -Uri "https://127.0.0.1:$Port/api/app/update?platform=windows&version=0.0.1" -UseBasicParsing -TimeoutSec 3).StatusCode -eq 200 } catch { $false } } 40
    Require "test server answers over TLS and the runner trusts its certificate" $ok
    Remove-Item -LiteralPath $serverLog -ErrorAction SilentlyContinue
}

# ------------------------------------------------------------------------------------------------------- packages

function New-Feed([string]$name, [string[]]$packageDirs, [string]$setupFrom = "") {
    $dir = Join-Path $serveRoot $name
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $assets = @()
    foreach ($packageDir in $packageDirs) {
        $feed = Get-Content -LiteralPath (Join-Path $packageDir "velopack/releases.win.json") -Raw | ConvertFrom-Json
        foreach ($asset in @($feed.Assets | Where-Object { $_.Type -eq "Full" })) {
            Copy-Item -LiteralPath (Join-Path $packageDir "velopack/$($asset.FileName)") -Destination $dir -Force
            $assets += $asset
        }
    }
    @{ Assets = $assets } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $dir "releases.win.json") -Encoding utf8
    if ($setupFrom) { Copy-Item -LiteralPath (Join-Path $setupFrom "FairPlay-Windows-Setup.exe") -Destination $dir -Force }
}
function Build-Packages([hashtable]$tls) {
    $config = [ordered]@{
        ServerUrl = "https://127.0.0.1:$Port"
        AppKey = "migration-test-app-key-not-for-exams"
        Pins = @($tls.pin)
        NativeExitPublicKey = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
        NativeLockSigningPublicKey = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
        RequireSignedVerdicts = $true
        # False like the C# build default: on the elevated runner the exam desktop cannot host WebView2 (0x80070578) and
        # both apps fall back to the normal desktop, which is what the C# app does here as well.
        RequireSeparateDesktop = $false
    }
    foreach ($version in @($VersionA, $VersionB)) {
        $env:FAIRPLAY_BUILD_JSON = ($config | ConvertTo-Json -Compress)
        try {
            & (Join-Path $PSScriptRoot "build.ps1") -Version $version -Out "out/migration/pkg-$version" -BuildProfile $BuildProfile | Out-Host
            if (-not $?) { throw "build.ps1 failed for $version" }
        } finally { $env:FAIRPLAY_BUILD_JSON = $null }
    }
    # C: a release that starts and fails before it confirms its health (the probe, as in test-update-path.ps1).
    $extra = Join-Path $work "probe-extra"
    New-Item -ItemType Directory -Force -Path $extra | Out-Null
    Set-Content -LiteralPath (Join-Path $extra "probe.json") -Value (@{ version = $VersionC; behavior = "fail-first-start" } | ConvertTo-Json -Compress) -Encoding ascii
    & (Join-Path $PSScriptRoot "build.ps1") -Version $VersionC -ShellPackage fp-update -ShellBin fp-update-probe -WatchdogPackage fp-watchdog -WatchdogBin fairplay-watchdog-development `
        -ExtraFiles @((Join-Path $extra "probe.json")) -Out "out/migration/pkg-$VersionC" -BuildProfile $BuildProfile -SkipVelopack | Out-Host
    if (-not $?) { throw "build.ps1 failed for the failing-start release" }
    python -B (Join-Path $PSScriptRoot "test/make-probe-feed.py") --app (Join-Path $repo "out/migration/pkg-$VersionC/app") --out (Join-Path $repo "out/migration/pkg-$VersionC/velopack") --version $VersionC
    if ($LASTEXITCODE -ne 0) { throw "feed creation failed for the failing-start release" }
    $a = Join-Path $repo "out/migration/pkg-$VersionA"
    $b = Join-Path $repo "out/migration/pkg-$VersionB"
    $c = Join-Path $repo "out/migration/pkg-$VersionC"
    New-Feed "a" @($a) $a
    New-Feed "ab" @($a, $b) $b
    New-Feed "abc" @($a, $b, $c) $b
    return @{ a = $a; b = $b; c = $c }
}

# ---------------------------------------------------------------------------------------------------- C# install

function Install-CSharp {
    Reset-Machine
    foreach ($program in @((Join-Path $current "FairPlay.Shell.exe"), (Join-Path $current "FairPlay.Watchdog.exe"), (Join-Path $root "Update.exe"))) { Block-Internet $program }
    foreach ($programs in @(${env:ProgramFiles(x86)}, $env:ProgramFiles)) {
        $webview = Join-Path $programs "Microsoft/EdgeWebView/Application"
        if (Test-Path -LiteralPath $webview) {
            foreach ($exe in @(Get-ChildItem -LiteralPath $webview -Filter msedgewebview2.exe -Recurse -File)) { Block-Internet $exe.FullName }
        }
    }
    $code = Run-Exe $script:csharpSetup @("--silent") 600
    Require "C# 0.9.4 setup exits 0" ($code -eq 0) "exit $code"
    Require "C# install has Update.exe and its managed Shell" (Wait-Until { (Test-Path -LiteralPath (Join-Path $root "Update.exe")) -and (Test-Path -LiteralPath (Join-Path $current "FairPlay.Shell.dll")) } 120)
    Stop-App   # Velopack starts the app after installing; it had no network (firewall) and is not what we test
    Require "C# uninstall entry exists" (Test-Path -LiteralPath $uninstallKey)
    Remove-Item -LiteralPath (Join-Path $data "logs") -Recurse -Force -ErrorAction SilentlyContinue
}
function Seed-Data {
    New-Item -ItemType Directory -Force -Path (Join-Path $data "sealed"), (Join-Path $data "migration-sentinel") | Out-Null
    $script:seeded = [ordered]@{
        "sealed/seed-attempt.json" = '{"attempt":"seed","answers":[1,2,3],"sealed":"offline"}'
        "homework-remember.json" = '{"v":1,"items":[]}'
        "migration-sentinel/settings.json" = '{"recent":["https://example.test/a","https://example.test/b"],"setting":"kept"}'
    }
    foreach ($relative in $script:seeded.Keys) {
        $path = Join-Path $data $relative
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $path) | Out-Null
        Set-Content -LiteralPath $path -Value $script:seeded[$relative] -Encoding ascii -NoNewline
    }
    $script:seededHash = @{}
    foreach ($relative in $script:seeded.Keys) { $script:seededHash[$relative] = Hash (Join-Path $data $relative) }
}
function Patch-CSharpConfig {
    $dll = Join-Path $current "FairPlay.Shell.dll"
    $bytes = [IO.File]::ReadAllBytes($dll)
    $text = [Text.Encoding]::Latin1.GetString($bytes)
    $index = $text.IndexOf('"ServerUrl"', [StringComparison]::Ordinal)
    Require "embedded build configuration found in FairPlay.Shell.dll" ($index -gt 0)
    $start = $text.LastIndexOf('{', $index)
    if ($start -ge 3 -and $bytes[$start - 3] -eq 0xEF -and $bytes[$start - 2] -eq 0xBB -and $bytes[$start - 1] -eq 0xBF) { $start -= 3 }
    $length = [BitConverter]::ToInt32($bytes, $start - 4)
    Require "embedded configuration length prefix is plausible" ($length -gt 20 -and $length -lt 65536 -and ($start + $length) -le $bytes.Length) "length $length"
    $json = [Text.UTF8Encoding]::new($false).GetString($bytes, $start, $length).TrimStart([char]0xFEFF).Trim()
    $config = $json | ConvertFrom-Json -AsHashtable
    $summary = [ordered]@{ server_host = ([Uri]$config.ServerUrl).Host; pin_count = @($config.Pins).Count; keys = @($config.Keys | Sort-Object)
        RequireSeparateDesktop = $config["RequireSeparateDesktop"]; RequireSignedVerdicts = $config["RequireSignedVerdicts"] }
    $summary | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $validation "csharp-embedded-config-summary.json") -Encoding utf8
    $config.ServerUrl = "https://127.0.0.1:$Port"
    $config.Pins = @($script:pin)
    $replacement = [Text.UTF8Encoding]::new($false).GetBytes(($config | ConvertTo-Json -Compress))
    $prefix = if ($start -lt $index -and $bytes[$start] -eq 0xEF) { [byte[]](0xEF, 0xBB, 0xBF) } else { [byte[]]@() }
    $body = $prefix + $replacement
    Require "patched configuration fits the original resource" ($body.Length -le $length) "new $($body.Length) <= old $length"
    $patched = [byte[]]::new($length)
    [Array]::Fill($patched, [byte]0x20)
    [Array]::Copy($body, $patched, $body.Length)
    [Array]::Copy($patched, 0, $bytes, $start, $length)
    [IO.File]::WriteAllBytes($dll, $bytes)
    Check "C# embedded config now points at the test server" $true "$($summary.server_host) -> 127.0.0.1, $($summary.pin_count) pin(s) -> 1"
}

# -------------------------------------------------------------------------------------------- migration assertions

function Assert-Migrated([string]$label, [string]$expectedVersion, [hashtable]$pre, [string]$expectedExeHash) {
    Check "${label}: Rust exe is the installed main exe" ((Hash $mainExe) -eq $expectedExeHash)
    Check "${label}: it reports version $expectedVersion" ((Rust-Version $mainExe) -eq $expectedVersion) "got '$(Rust-Version $mainExe)'"
    $leftovers = @(@("FairPlay.Shell.dll", "FairPlay.Core.dll", "FairPlay.Guard.dll", "FairPlay.Shell.deps.json") | Where-Object { Test-Path -LiteralPath (Join-Path $current $_) })
    Check "${label}: no C# assemblies left in current\" ($leftovers.Count -eq 0) ($leftovers -join ", ")
    Check "${label}: protocol handler fairplay:// points at the installed exe" ((Test-Path -LiteralPath "$protocolKey\shell\open\command") -and ((Get-Item -LiteralPath "$protocolKey\shell\open\command").GetValue("") -like "*FairPlay.Exam*FairPlay.Shell.exe*")) ""
    $links = @(FairPlay-Shortcuts)
    $targets = @($links | ForEach-Object { "$($_.Name)=$(Shortcut-Target $_.FullName)" })
    Check "${label}: at least one FairPlay shortcut exists" ($links.Count -ge 1) ($targets -join "; ")
    $bad = @($links | Where-Object { (Shortcut-Target $_.FullName) -ne $mainExe })
    Check "${label}: every FairPlay shortcut targets the installed exe" ($bad.Count -eq 0) ($targets -join "; ")
    $entry = if (Test-Path -LiteralPath $uninstallKey) { Get-ItemProperty -LiteralPath $uninstallKey } else { $null }
    $uninstall = if ($entry -and $entry.PSObject.Properties["UninstallString"]) { [string]$entry.UninstallString } else { "" }
    Check "${label}: Settings > Apps entry exists and its uninstaller exists on disk" ($uninstall -ne "" -and ($uninstall -match '"?([^"]+?\.exe)"?' ) -and (Test-Path -LiteralPath $Matches[1])) $uninstall
    $after = Inventory
    $pre.Keys | Sort-Object | ForEach-Object { "$_ $($pre[$_])" } | Set-Content -LiteralPath (Join-Path $validation "inventory-$label-before.txt") -Encoding utf8
    $after.Keys | Sort-Object | ForEach-Object { "$_ $($after[$_])" } | Set-Content -LiteralPath (Join-Path $validation "inventory-$label-after.txt") -Encoding utf8
    $lost = @($pre.Keys | Where-Object { -not $after.ContainsKey($_) })
    Check "${label}: every data file of the C# run is still there" ($lost.Count -eq 0) ($lost -join ", ")
    $changed = @($script:seededHash.Keys | Where-Object { (Hash (Join-Path $data $_)) -ne $script:seededHash[$_] })
    Check "${label}: seeded settings, recent sites and offline answers are byte-identical" ($changed.Count -eq 0) ($changed -join ", ")
    Check "${label}: migration record written" (Test-Path -LiteralPath (Join-Path $data "migrated-to-rust.json"))
}
function Assert-RustRuns([string]$label, [string]$exeHash, [int]$seconds = 25) {
    $started = Wait-Until { @(App-Processes | Where-Object { $_.Path -ieq $mainExe }).Count -ge 1 } 90
    Check "${label}: the Rust app is running" $started
    if ($started) {
        Start-Sleep -Seconds $seconds
        $alive = @(App-Processes | Where-Object { $_.Path -ieq $mainExe })
        $pids = ($alive | ForEach-Object { "pid $($_.Id)" }) -join ","
        Check "${label}: it is still running $seconds s later" ($alive.Count -ge 1) $pids
    }
    $csharp = @(App-Processes | Where-Object { $_.Path -like "*\FairPlay.Shell.exe" -and (Hash $_.Path) -ne $exeHash })
    Check "${label}: no C# process is running" ($csharp.Count -eq 0)
}

function Reset-Machine {
    Stop-App
    if (Test-Path -LiteralPath (Join-Path $root "Uninstall.exe")) {
        $null = Run-Exe (Join-Path $root "Uninstall.exe") @("--uninstall", "--quiet") 120
    } elseif (Test-Path -LiteralPath (Join-Path $root "Update.exe")) {
        $null = Run-Exe (Join-Path $root "Update.exe") @("--uninstall", "--silent") 120
    }
    [void](Wait-Until { -not (Test-Path -LiteralPath $root) } 60)
    Stop-App
    Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $data -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $uninstallKey, $protocolKey -Recurse -Force -ErrorAction SilentlyContinue
    foreach ($link in FairPlay-Shortcuts) { Remove-Item -LiteralPath $link.FullName -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $root) { throw "Could not reset the machine: $root remains" }
}
function Scenario([string]$name, [scriptblock]$body) {
    Write-Host "`n===== $name ====="
    Rotate-Log "before-$name"
    try { & $body } catch {
        Check "$name completed" $false $_.Exception.Message
        Write-Host $_.ScriptStackTrace
        Snap $name
        try { Add-Content -LiteralPath (Join-Path $validation "windows-$name.txt") -Value (Describe-Windows) } catch {}
        try { Add-Content -LiteralPath (Join-Path $validation "processes-$name.txt") -Value ((Get-Process | Sort-Object Name | ForEach-Object { "$($_.Id) $($_.Name) $($_.Path)" }) -join "`n") } catch {}
    }
    Rotate-Log $name
    foreach ($logName in @("logs", "update-state.json", "update-answer.json", "migrated-to-rust.json")) {
        $source = Join-Path $data $logName
        if (Test-Path -LiteralPath $source) { Copy-Item -LiteralPath $source -Destination (Join-Path $validation "$name-$logName") -Recurse -Force -ErrorAction SilentlyContinue }
    }
    foreach ($journal in @("update-journal.json", "health.ok")) {
        if (Test-Path -LiteralPath (Join-Path $root $journal)) { Copy-Item -LiteralPath (Join-Path $root $journal) -Destination (Join-Path $validation "$name-$journal") -Force -ErrorAction SilentlyContinue }
    }
}

# ------------------------------------------------------------------------------------------------------ the run

try {
    # Download and verify the public C# installer exactly as students have it.
    $script:csharpSetup = Join-Path $work "FairPlay-Windows-Setup-0.9.4.exe"
    Invoke-WebRequest -Uri $CSharpUrl -OutFile $script:csharpSetup -UseBasicParsing -MaximumRedirection 5
    Require "downloaded C# 0.9.4 setup matches the published SHA-256" ((Hash $script:csharpSetup) -eq $CSharpSha256) (Hash $script:csharpSetup)

    $tls = New-TestCertificate
    $script:pin = $tls.pin
    Start-Server $tls
    $packages = Build-Packages $tls
    $aHash = Hash (Join-Path $packages.a "app/FairPlay.Shell.exe")
    $bHash = Hash (Join-Path $packages.b "app/FairPlay.Shell.exe")
    Require "the two Rust releases differ" ($aHash -ne $bHash)

    if ($Scenarios -contains "R1") {
        Scenario "R1-real-csharp-updater" {
            Install-CSharp
            Patch-CSharpConfig
            Seed-Data
            Set-Control @{ feed = "a"; latest = $VersionA; min = $VersionA }
            $pre = Inventory
            $csharp = Start-Process -FilePath $mainExe -WorkingDirectory $current -PassThru
            $switched = $false
            $clock = [Diagnostics.Stopwatch]::StartNew()
            while ($clock.Elapsed.TotalMinutes -lt 8 -and -not $switched) {
                if ((Hash $mainExe) -eq $aHash) { $switched = $true; break }
                $snapshot = Inventory
                if (-not (Test-Path -LiteralPath (Join-Path $data "migrated-to-rust.json"))) { $pre = $snapshot }
                if ($clock.Elapsed.TotalSeconds -gt 40 -and [int]$clock.Elapsed.TotalSeconds % 60 -lt 3) { Snap "R1-wait"; Add-Content -LiteralPath (Join-Path $validation "windows-R1-wait.txt") -Value (Describe-Windows) }
                Start-Sleep -Seconds 2
            }
            Require "R1: the real C# app asked the test server for its update answer" (@(Requests "/api/app/update.*0\.9\.4").Count -ge 1)
            Require "R1: the real C# updater replaced itself with the Rust exe" $switched "within $([int]$clock.Elapsed.TotalSeconds) s"
            Check "R1: the C# updater fetched the feed and the Rust package" ((@(Requests "releases.win.json").Count -ge 1) -and (@(Requests "FairPlay.Exam-$VersionA-full.nupkg").Count -ge 1))
            Check "R1: the C# updater did not use the setup route (none was offered)" (@(Requests "FairPlay-Windows-Setup.exe").Count -eq 0)
            Assert-RustRuns "R1" $aHash
            Assert-Migrated "R1" $VersionA $pre $aHash
            Check "R1: Velopack uninstall path kept" (Test-Path -LiteralPath (Join-Path $root "Update.exe"))
            Stop-App
        }
    }

    if ($Scenarios -contains "R2") {
        Scenario "R2-setup-silent-over-running-csharp" {
            Install-CSharp
            Seed-Data
            $old = Start-Process -FilePath $mainExe -WorkingDirectory $current -PassThru
            Start-Sleep -Seconds 8
            $pre = Inventory
            # What the shipped C# SetupUpdater does: Setup --silent from a temp folder, then exit; PowerShell restarts the old exe path afterwards.
            $temp = Join-Path ([IO.Path]::GetTempPath()) ("FairPlay-update/" + [guid]::NewGuid().ToString("N"))
            New-Item -ItemType Directory -Force -Path $temp | Out-Null
            $setup = Join-Path $temp "FairPlay-Windows-Setup.exe"
            Copy-Item -LiteralPath (Join-Path $packages.a "FairPlay-Windows-Setup.exe") -Destination $setup
            $installer = Start-Process -FilePath $setup -ArgumentList "--silent" -PassThru -WindowStyle Hidden
            Start-Sleep -Seconds 2
            foreach ($p in App-Processes) { try { $p.Kill($true) } catch {} }   # "Application.Current.Shutdown()" of the C# app
            $relaunch = "Wait-Process -Id $($installer.Id) -ErrorAction SilentlyContinue; Start-Sleep -Seconds 3; if (Test-Path -LiteralPath '$mainExe') { Start-Process -FilePath '$mainExe' }"
            Start-Process -FilePath powershell.exe -ArgumentList @("-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", $relaunch) -WindowStyle Hidden | Out-Null
            $finished = $installer.WaitForExit(600000)
            Require "R2: the Rust setup finished" $finished
            Check "R2: the Rust setup exit code is 0" ($installer.ExitCode -eq 0) "exit $($installer.ExitCode)"
            Assert-RustRuns "R2" $aHash
            Check "R2: exactly one Rust app instance (installer launch and relaunch collapse)" (@(App-Processes | Where-Object { $_.Path -ieq $mainExe -and $_.MainWindowHandle -ne 0 }).Count -le 1)
            Assert-Migrated "R2" $VersionA $pre $aHash
            Check "R2: obsolete Velopack Update.exe removed, native Uninstall.exe present" ((-not (Test-Path -LiteralPath (Join-Path $root "Update.exe"))) -and (Test-Path -LiteralPath (Join-Path $root "Uninstall.exe")))
            Stop-App
        }
    }

    if ($Scenarios -contains "R3") {
        Scenario "R3-velopack-update-exe-apply" {
            Install-CSharp
            Seed-Data
            $pre = Inventory
            $localPackage = Join-Path $work "FairPlay.Exam-$VersionA-full.nupkg"
            Copy-Item -LiteralPath (Join-Path $packages.a "velopack/FairPlay.Exam-$VersionA-full.nupkg") -Destination $localPackage -Force
            $code = Run-Exe (Join-Path $root "Update.exe") @("apply", "--norestart", "--package", "`"$localPackage`"") 300
            Require "R3: Velopack's Update.exe accepted the Rust package" ($code -eq 0) "exit $code"
            Check "R3: Rust exe replaced C#" (Wait-Until { (Hash $mainExe) -eq $aHash } 60)
            Check "R3: the Rust update hook ran and wrote its record" (Wait-Until { Test-Path -LiteralPath (Join-Path $data "migrated-to-rust.json") } 60)
            Assert-Migrated "R3" $VersionA $pre $aHash
            Stop-App
        }
    }

    if ($Scenarios -contains "S") {
        Scenario "S-rust-to-rust" {
            # Fresh Rust A through its own Setup (no C# involved: the state R2 leaves, rebuilt so S does not depend on R2).
            Reset-Machine
            Seed-Data
            Block-Internet $mainExe
            $code = Run-Exe (Join-Path $packages.a "FairPlay-Windows-Setup.exe") @("--quiet", "--no-launch") 600
            Require "S: Rust A installs" ($code -eq 0 -and (Hash $mainExe) -eq $aHash) "exit $code"
            $pre = Inventory

            Rotate-Log "S-setup"
            # S1: the server advertises a wrong package hash: the app must refuse and stay on A.
            Set-Control @{ feed = "ab"; latest = $VersionB; min = $VersionB; corrupt_package_sha = $true }
            Start-RustApp "S1"
            $asked = Wait-Until { Probe-Network "S1"; @(Requests "/api/app/update.*version=$([regex]::Escape($VersionA))").Count -ge 1 } 120
            Check "S1: the Rust app asked the server for updates" $asked
            if (-not $asked) {
                Snap "S1-no-request"
                # A memory image of the app's process: the strings in it show what the update flow last said or refused.
                foreach ($p in @(App-Processes | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1)) {
                    $dump = Join-Path $work "app-S1.dmp"
                    & rundll32.exe C:\Windows\System32\comsvcs.dll, MiniDump $p.Id $dump full
                    Start-Sleep -Seconds 20
                    if (Test-Path -LiteralPath $dump) { Compress-Archive -LiteralPath $dump -DestinationPath (Join-Path $validation "app-S1-dump.zip") -CompressionLevel Optimal -Force; Remove-Item -LiteralPath $dump -Force }
                }
            }
            [void](Click-AppButton "Download and restart")
            Start-Sleep -Seconds 45
            Add-Content -LiteralPath (Join-Path $validation "windows-S1.txt") -Value (Describe-Windows)
            Check "S1: with a wrong advertised hash the exe stays A" ((Hash $mainExe) -eq $aHash)
            Check "S1: nothing was staged" (-not (Test-Path -LiteralPath (Join-Path $root "staging/$VersionB")))
            Check "S1: the app is still running" (@(App-Processes | Where-Object { $_.Path -ieq $mainExe }).Count -ge 1)
            Stop-App
            Rotate-Log "S1"

            # S2: correct hash: the real app downloads, stages, hands over to the helper, B starts and confirms its health.
            Set-Control @{ feed = "ab"; latest = $VersionB; min = $VersionB }
            Start-RustApp "S2"
            $clicked = Wait-Until { Click-AppButton "Download and restart" } 150 3000
            Check "S2: the update offer appeared and was accepted" $clicked
            $updated = Wait-Until { (Hash $mainExe) -eq $bHash } 300
            Check "S2: the installed exe became B" $updated
            $confirmed = Wait-Until {
                try {
                    $j = Get-Content -LiteralPath (Join-Path $root "update-journal.json") -Raw | ConvertFrom-Json
                    $h = (Get-Content -LiteralPath (Join-Path $root "health.ok") -Raw).Trim()
                    $j.state -eq "confirmed" -and $j.from -eq $VersionA -and $j.to -eq $VersionB -and $h -eq $VersionB
                } catch { $false }
            } 120
            Check "S2: journal says confirmed A -> B and health.ok holds B" $confirmed
            Check "S2: B reports its version" ((Rust-Version $mainExe) -eq $VersionB)
            Check "S2: B is running" (Wait-Until { @(App-Processes | Where-Object { $_.Path -ieq $mainExe }).Count -ge 1 } 30)
            $lost = @($pre.Keys | Where-Object { -not (Inventory).ContainsKey($_) })
            Check "S2: data files kept" ($lost.Count -eq 0) ($lost -join ", ")
            Check "S2: previous\ and staging\ cleaned up" (Wait-Until { -not (Test-Path -LiteralPath (Join-Path $root "previous")) -and -not (Test-Path -LiteralPath (Join-Path $root "staging")) } 60)
            Check "S2: shortcuts and uninstall entry still point at the installed app" (@(FairPlay-Shortcuts | Where-Object { (Shortcut-Target $_.FullName) -ne $mainExe }).Count -eq 0 -and (Test-Path -LiteralPath $uninstallKey))
            Stop-App
            Rotate-Log "S2"

            # S3: C is offered; it fails before confirming health; the helper must put B back.
            Set-Control @{ feed = "abc"; latest = $VersionC; min = $VersionC }
            Start-RustApp "S3"
            $clicked = Wait-Until { Click-AppButton "Download and restart" } 150 3000
            Check "S3: the update offer appeared and was accepted" $clicked
            $rolled = Wait-Until {
                try { $j = Get-Content -LiteralPath (Join-Path $root "update-journal.json") -Raw | ConvertFrom-Json; $j.state -eq "rolledback" -and $j.to -eq $VersionC -and $j.from -eq $VersionB } catch { $false }
            } 240
            Check "S3: the journal records the rollback" $rolled ((Get-Content -LiteralPath (Join-Path $root "update-journal.json") -Raw -ErrorAction SilentlyContinue))
            Check "S3: B is the installed exe again" (Wait-Until { (Hash $mainExe) -eq $bHash } 120)
            Check "S3: B is running again" (Wait-Until { @(App-Processes | Where-Object { $_.Path -ieq $mainExe }).Count -ge 1 } 60)
            Check "S3: the failed release left no files" (-not (Test-Path -LiteralPath (Join-Path $current "probe.json")))
            Check "S3: the rejected version is remembered" (((Get-Content -LiteralPath (Join-Path $data "update-state.json") -Raw -ErrorAction SilentlyContinue) -match [regex]::Escape($VersionC)) -or ((Get-Content -LiteralPath (Join-Path $root "update-state.json") -Raw -ErrorAction SilentlyContinue) -match [regex]::Escape($VersionC)))
            Stop-App
            Rotate-Log "S3"

            # S4: uninstall keeps the data.
            $before = Inventory
            $code = Run-Exe (Join-Path $root "Uninstall.exe") @("--uninstall", "--quiet") 120
            Check "S4: uninstall succeeds" ($code -eq 0) "exit $code"
            Check "S4: program folder gone" (Wait-Until { -not (Test-Path -LiteralPath $root) } 60)
            $afterKeys = (Inventory).Keys
            Check "S4: the data folder is kept" (@($before.Keys | Where-Object { $_ -notin $afterKeys -and $_ -notlike "logs/*" }).Count -eq 0)
        }
    }
} catch {
    Check "Migration validation completed" $false $_.Exception.Message
    Write-Host $_.ScriptStackTrace
} finally {
    try { Stop-App } catch {}
    try { Reset-Machine } catch { Write-Host "final reset: $($_.Exception.Message)" }
    if ($script:server -and -not $script:server.HasExited) { $script:server.Kill() }
    foreach ($rule in $firewall) { Remove-NetFirewallRule -Name $rule -ErrorAction SilentlyContinue }
    if ($script:certThumbprint) { Remove-Item -LiteralPath "Cert:\LocalMachine\Root\$($script:certThumbprint)" -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $serverLog) { Copy-Item -LiteralPath $serverLog -Destination (Join-Path $validation "server-requests-final.jsonl") -Force }
    $failed = @($results | Where-Object { -not $_.ok })
    [ordered]@{
        scope = "Public C# 0.9.4 installer (SHA-256 pinned) on a disposable runner; Rust packages built from this commit with a test configuration; fake exam server on 127.0.0.1 over TLS"
        csharp_sha256 = $CSharpSha256
        passed = @($results | Where-Object { $_.ok }).Count
        failed = $failed.Count
        checks = $results.ToArray()
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $validation "migration.json") -Encoding utf8
    $lines = @("# Migration validation", "", "| result | check | detail |", "|---|---|---|")
    foreach ($r in $results) { $lines += "| $(if ($r.ok) { 'PASS' } else { 'FAIL' }) | $($r.check) | $(([string]$r.detail) -replace '\|', '/' -replace "`r?`n", ' ') |" }
    $lines | Set-Content -LiteralPath (Join-Path $validation "migration.md") -Encoding utf8
    if (Test-Path -LiteralPath $env:GITHUB_STEP_SUMMARY) { Get-Content -LiteralPath (Join-Path $validation "migration.md") | Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY }
}
if (@($results | Where-Object { -not $_.ok }).Count -ne 0) { exit 1 }
