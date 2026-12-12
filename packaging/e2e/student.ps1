<#
.SYNOPSIS
  The student half of the Windows end-to-end exam. Runs as a standard, non-elevated user on a disposable GitHub
  Windows runner (started by packaging/e2e/run.ps1): installs the packaged app with its own installer, then drives
  real exams through the installed app against tools/e2e-win-server.py and measures the machine from this
  helper process after every step.

  Nothing here simulates an effect. Every assertion reads the real machine: the input desktop, the windows on it, the
  registry policy values, the clipboard, real injected keys against the real keyboard hook, real processes.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][int]$Port,
    [Parameter(Mandatory = $true)][string]$Key,
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string]$Setup,
    [string]$Version = "0.9.0"
)
$ErrorActionPreference = "Continue"
$art = Join-Path $Root "artifacts"
$logFile = Join-Path $Root "student.log"
New-Item -ItemType Directory -Force -Path $art | Out-Null
$script:checks = New-Object System.Collections.Generic.List[object]
$script:exams = 0

function Log([string]$message) {
    Add-Content -LiteralPath $logFile -Value ("{0:HH:mm:ss.fff} {1}" -f (Get-Date), $message) -Encoding utf8
}
function Check([string]$name, $passed, [string]$detail = "") {
    $ok = [bool]$passed
    $script:checks.Add([ordered]@{ check = $name; passed = $ok; detail = $detail })
    Log ("{0}  {1}  {2}" -f $(if ($ok) { "PASS" } else { "FAIL" }), $name, $detail)
}
function Wait-Until([scriptblock]$condition, [int]$seconds, [int]$stepMs = 400) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt $seconds) {
        try { if (& $condition) { return $true } } catch { }
        Start-Sleep -Milliseconds $stepMs
    }
    return $false
}

Add-Type -Path (Join-Path $PSScriptRoot "Probe.cs")

$base = "http://127.0.0.1:$Port"
function Srv { try { Invoke-RestMethod -Uri "$base/test/status" -TimeoutSec 5 } catch { $null } }
function SrvPost([string]$path, $body = @{}) {
    try { Invoke-RestMethod -Method Post -Uri "$base$path" -TimeoutSec 5 -ContentType "application/json" -Body ($body | ConvertTo-Json -Compress) } catch { $null }
}

$local = [Environment]::GetFolderPath("LocalApplicationData")
$installRoot = Join-Path $local "FairPlay.Exam"
$exe = Join-Path $installRoot "current\FairPlay.Shell.exe"
$data = Join-Path $local "FairPlay"

# ---- the policy values the lock writes (fp-core recovery.rs), read from HKCU
$system = "Software\Microsoft\Windows\CurrentVersion\Policies\System"
$explorer = "Software\Microsoft\Windows\CurrentVersion\Policies\Explorer"
$touch = "Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad"
$policies = @(
    @{ n = "DisableTaskMgr"; p = $system; a = "1" }, @{ n = "DisableLockWorkstation"; p = $system; a = "1" },
    @{ n = "DisableChangePassword"; p = $system; a = "1" }, @{ n = "NoWinKeys"; p = $explorer; a = "1" },
    @{ n = "NoLogoff"; p = $explorer; a = "1" }, @{ n = "NoClose"; p = $explorer; a = "1" },
    @{ n = "AppCaptureEnabled"; p = "Software\Microsoft\Windows\CurrentVersion\GameDVR"; a = "0" },
    @{ n = "GameDVR_Enabled"; p = "System\GameConfigStore"; a = "0" },
    @{ n = "EnableClipboardHistory"; p = "Software\Microsoft\Clipboard"; a = "0" },
    @{ n = "CloudClipboardAutomaticUpload"; p = "Software\Microsoft\Clipboard"; a = "0" },
    @{ n = "ToastEnabled"; p = "Software\Microsoft\Windows\CurrentVersion\PushNotifications"; a = "0" },
    @{ n = "ThreeFingerSlideEnabled"; p = $touch; a = "0" }, @{ n = "FourFingerSlideEnabled"; p = $touch; a = "0" },
    @{ n = "ThreeFingerTapEnabled"; p = $touch; a = "0" }, @{ n = "FourFingerTapEnabled"; p = $touch; a = "0" }
)
function Get-Policies {
    $values = [ordered]@{}
    foreach ($policy in $policies) {
        $value = $null
        try { $value = (Get-ItemProperty -LiteralPath ("HKCU:\" + $policy.p) -Name $policy.n -ErrorAction Stop).($policy.n) } catch { }
        $values[$policy.n] = if ($null -eq $value) { "<absent>" } else { "$value" }
    }
    return $values
}
function Diff-Policies($expected, $actual) {
    $differences = @()
    foreach ($name in $expected.Keys) { if ($expected[$name] -ne $actual[$name]) { $differences += "$name expected=$($expected[$name]) actual=$($actual[$name])" } }
    return $differences
}

# Diagnostics only (never a check): can this standard user write the Policies keys the lock writes, and who owns them?
$script:protectedPoliciesWritable = $true
function Probe-PolicyAccess {
    $root = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Policies"
    foreach ($leaf in @("", "\System", "\Explorer")) {
        $path = $root + $leaf
        $existed = Test-Path -LiteralPath $path
        Log "policy-access $path exists=$existed"
        if ($existed) {
            try { $acl = Get-Acl -LiteralPath $path; Log ("policy-access   owner=" + $acl.Owner + " sddl=" + $acl.Sddl) } catch { Log "policy-access   Get-Acl failed: $($_.Exception.Message)" }
        }
        if ($leaf -ne "") {
            try {
                if (-not $existed) { New-Item -Path $path -Force -ErrorAction Stop | Out-Null }
                New-ItemProperty -LiteralPath $path -Name "FpAccessProbe" -Value 1 -PropertyType DWord -Force -ErrorAction Stop | Out-Null
                Log "policy-access   write as this user: ok"
                Remove-ItemProperty -LiteralPath $path -Name "FpAccessProbe" -ErrorAction SilentlyContinue
            } catch { $script:protectedPoliciesWritable = $false; Log "policy-access   write as this user FAILED: $($_.Exception.Message)" }
            if (-not $existed) { Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue }
        }
    }
}

# ---- processes
function Get-FpProcs {
    @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object {
        $_.Name -imatch '^fairplay' -or ($_.Name -ieq 'msedgewebview2.exe' -and $_.CommandLine -imatch 'FairPlay')
    })
}
function Show-Procs([string]$label) {
    foreach ($p in (Get-FpProcs)) {
        $line = ("$($p.CommandLine)" -replace '\s+', ' ')
        Log ("  [{0}] pid={1} ppid={2} {3} {4}" -f $label, $p.ProcessId, $p.ParentProcessId, $p.Name, $line.Substring(0, [Math]::Min(150, $line.Length)))
    }
}
# A standard user cannot end the app (its process is protected on purpose): the administrator side of the test does it.
function Kill-Fp($procs) {
    $ids = @($procs | ForEach-Object { "$($_.ProcessId)" })
    if ($ids.Count -eq 0) { return }
    $request = Join-Path $Root "kill-request.txt"
    Set-Content -LiteralPath $request -Value $ids -Encoding ascii
    [void](Wait-Until { -not (Test-Path -LiteralPath $request) } 30)
}
function Fp-Only { @(Get-FpProcs | Where-Object { $_.Name -imatch '^fairplay' }) }
# The app's process DACL (docs/hardening-1211.md) refuses other processes the right to read its memory, so Windows can no
# longer show its command line to anyone: the exam-desktop app is told apart by what it owns, a window on the exam desktop.
function Shell-Procs { @(Fp-Only | Where-Object { $_.Name -imatch '^FairPlay\.Shell' }) }
function Exam-Desktop-Pids { @([FpProbe]::WindowsOn("FairPlayExam") | ForEach-Object { $f = $_.Split("|"); if ($f.Count -ge 4) { $f[3] } } | Sort-Object -Unique) }
function Host-Proc { $exam = Exam-Desktop-Pids; @(Shell-Procs | Where-Object { $exam -notcontains "$($_.ProcessId)" }) }
function Child-Proc { $exam = Exam-Desktop-Pids; @(Shell-Procs | Where-Object { $exam -contains "$($_.ProcessId)" }) }
function Watchdog-Proc { @(Fp-Only | Where-Object { $_.Name -imatch 'watchdog' }) }

# BitBlt (and PrintWindow PW_RENDERFULLCONTENT, tried on run 48743770172) both return a flat fill for the GPU-composited
# WebView2 exam page on a runner, so screenshots are only evidence for the dialogs and windows GDI can see. What proves the
# exam page rendered is the server: it saw the page load, the in-page answer and the browser-storage round trip.
function Shot([string]$name) { Log ("screenshot {0}: {1}" -f $name, [FpProbe]::Screenshot((Join-Path $art "$name.bmp"))) }
function Save-AppLogs([string]$tag) {
    $target = Join-Path $art "app-logs-$tag"
    New-Item -ItemType Directory -Force -Path $target | Out-Null
    foreach ($file in @(Get-ChildItem -LiteralPath (Join-Path $data "logs") -File -Recurse -ErrorAction SilentlyContinue)) {
        try {
            $in = [IO.File]::Open($file.FullName, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
            $out = [IO.File]::Create((Join-Path $target ($file.Directory.Name + "-" + $file.Name)))
            $in.CopyTo($out); $out.Dispose(); $in.Dispose()
        } catch { Log "log copy failed for $($file.FullName): $($_.Exception.Message)" }
    }
    Set-Content -LiteralPath (Join-Path $target "server-status.json") -Value ((Srv) | ConvertTo-Json -Depth 6) -Encoding utf8
}
function Journal-Files { @(Get-ChildItem -LiteralPath $data -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -match 'marker|journal|native-lock' } | ForEach-Object { $_.Name }) }
function Locked-State { [FpProbe]::EventState("Local\FairPlay.ExamDesktop.Locked") }

# the chords that the keyboard hook swallows while locked (fp-core input.rs should_swallow); `a` is the control
$lockedChords = "win=LWIN;alt-tab=ALT+TAB;alt-esc=ALT+ESCAPE;ctrl-esc=CONTROL+ESCAPE;ctrl-shift-esc=CONTROL+SHIFT+ESCAPE;alt-f4=ALT+F4;apps=APPS;print-screen=SNAPSHOT;ctrl-c=CONTROL+C;ctrl-v=CONTROL+V;a=A"
$safeChords = "apps=APPS;ctrl-c=CONTROL+C;ctrl-v=CONTROL+V;a=A"

function Quit-App([string]$tag) {
    $clean = $true
    foreach ($line in [FpProbe]::WindowsOn("FairPlayExam")) {
        $f = $line.Split("|")
        if ($f.Count -ge 4 -and $f[2] -eq "1" -and (Fp-Only | Where-Object { "$($_.ProcessId)" -eq $f[3] })) { [void][FpProbe]::CloseWindow([long]$f[0]) }
    }
    $closing = [Diagnostics.Stopwatch]::StartNew()
    # While the app finishes, say how the machine's disk and processor are doing (a slow close was seen only when
    # the disk answered in seconds).
    $gone = Wait-Until {
        if ($closing.Elapsed.TotalSeconds -ge 3 -and [int]$closing.Elapsed.TotalSeconds % 4 -eq 0) {
            try {
                $c = (Get-Counter -Counter @('\PhysicalDisk(_Total)\Avg. Disk sec/Transfer', '\PhysicalDisk(_Total)\Current Disk Queue Length', '\Processor(_Total)\% Processor Time') -ErrorAction Stop).CounterSamples
                Log ("$tag closing {0:N0} s: {1}" -f $closing.Elapsed.TotalSeconds, (($c | ForEach-Object { "{0}={1:N3}" -f ($_.Path -replace '^.*\\(.*\\)?', ''), $_.CookedValue }) -join " "))
            } catch { }
        }
        (Fp-Only).Count -eq 0
    } 40
    Log ("$tag the app took {0:N1} s to go after the window close (gone=$gone)" -f $closing.Elapsed.TotalSeconds)
    Check "$tag app closes gracefully and every FairPlay process is gone" $gone ("left: " + ((Fp-Only | ForEach-Object { $_.Name }) -join ","))
    if (-not $gone) {
        # Keep the app's own log from the moment it failed to close (its stack dump of a stuck UI thread and the
        # shutdown wait states), before the processes are ended.
        Show-Procs "quit-failed"
        Save-AppLogs "$tag-quit-failed"
        Kill-Fp (Fp-Only)
        $clean = $false
    }
    $back = Wait-Until { [FpProbe]::InputDesktopName() -eq "Default" } 20
    Check "$tag original (Default) desktop is the input desktop again" $back ([FpProbe]::InputDesktopName())
    $webview = @(Get-CimInstance Win32_Process | Where-Object { $_.Name -ieq 'msedgewebview2.exe' -and $_.CommandLine -imatch 'FairPlay' })
    if ($webview.Count -ne 0) {
        foreach ($p in $webview) {
            $line = ("$($p.CommandLine)" -replace '\s+', ' ')
            Log ("  [browser-left] pid={0} ppid={1} created={2} {3}" -f $p.ProcessId, $p.ParentProcessId, $p.CreationDate, $line.Substring(0, [Math]::Min(200, $line.Length)))
        }
        Save-AppLogs "$tag-browser-left"
    }
    Check "$tag no FairPlay browser process is left" ($webview.Count -eq 0) ("count=$($webview.Count)")
    return $clean
}

# ---- starting an exam through the app
function Start-Exam([string]$tag, [bool]$withLink = $true) {
    $script:exams++
    $env:FAIRPLAY_SERVER = $base
    $env:FAIRPLAY_APP_KEY = $Key
    $env:FAIRPLAY_REQUIRE_SEPARATE_DESKTOP = "1"
    # The runner's own console windows (terminal host, the shells and python that drive this test) are on the
    # normal desktop and are not part of the scenario. Development builds can be told to leave exactly these
    # programs alone; the product's "Close other apps?" question is never answered by the test, and notepad
    # (the app the scenario starts) is not in this list.
    $env:FAIRPLAY_DEV_KEEP = "windowsterminal,openconsole,wt,cmd,conhost,pwsh,powershell,python,pythonw,python3"
    $link = "fairplay://open?url=" + [uri]::EscapeDataString("$base/exam/e2e-1")
    if ($withLink) {
        $process = Start-Process -FilePath $exe -ArgumentList $link -WorkingDirectory (Split-Path $exe) -PassThru
    } else {
        $process = Start-Process -FilePath $exe -WorkingDirectory (Split-Path $exe) -PassThru
    }
    Log "$tag started FairPlay.Shell.exe pid=$($process.Id)"
    $onExamDesktop = Wait-Until { [FpProbe]::InputDesktopName() -eq "FairPlayExam" } 120
    Check "$tag the exam desktop becomes the input desktop" $onExamDesktop ([FpProbe]::InputDesktopName())
    if (-not $onExamDesktop) {
        # Never answered by the test: only recorded. The product asks before it closes anything and the answer is the student's.
        foreach ($desk in @("Default", "FairPlayExam")) {
            foreach ($line in [FpProbe]::DialogText($desk, "Close other apps?")) { Log "$tag dialog on ${desk}: $line" }
            foreach ($line in [FpProbe]::WindowsOn($desk)) { if ($line -match '^\d+\|[^|]*\|1\|') { Log "$tag visible on ${desk}: $line" } }
        }
        Show-Procs "no-exam-desktop"
        Save-AppLogs "$tag-no-exam-desktop"
    }
    return $process
}

function Wait-Locked([string]$tag) {
    $locked = Wait-Until { (Locked-State) -eq 1 } 150
    if (-not $locked) { Shot "$tag-lock-timeout"; Show-Procs "lock-timeout"; Save-AppLogs "$tag-lock-timeout" }
    Check "$tag lock engaged (the exam-desktop Locked event is set)" $locked ("state=$(Locked-State)")
    return $locked
}

function Wait-ExamPage([string]$tag) {
    $page = Wait-Until { $s = Srv; $s -and $s.attempt -and $s.attempt.redeemed -and $s.answers.Count -ge 1 } 90
    $s = Srv
    Check "$tag signed attempt created, locked ticket redeemed, exam page loaded in the app and answered" $page ($s | ConvertTo-Json -Depth 5 -Compress)
    Check "$tag the server accepted every signature the app sent" (($s.rejected).Count -eq 0) (($s.rejected) -join ",")
    return $page
}

function Assert-Locked([string]$tag, $baseline) {
    Check "$tag exam desktop is the input desktop" ([FpProbe]::InputDesktopName() -eq "FairPlayExam") ([FpProbe]::InputDesktopName())
    Check "$tag locked event set" ((Locked-State) -eq 1)
    # --- processes: the host on the original desktop and the app on the exam desktop, plus the trusted watchdog
    Show-Procs "locked"
    Check "$tag one host and one exam-desktop app process" (((Host-Proc).Count -eq 1) -and ((Child-Proc).Count -eq 1)) ("host=$((Host-Proc).Count) child=$((Child-Proc).Count)")
    Check "$tag watchdog helper is running" ((Watchdog-Proc).Count -ge 1) ("count=$((Watchdog-Proc).Count)")
    # --- the screen the student has: no taskbar, no foreign window
    $lines = [FpProbe]::WindowsOn("FairPlayExam")
    Set-Content -LiteralPath (Join-Path $art "$tag-exam-desktop-windows.txt") -Value $lines -Encoding utf8
    $allowedPids = @(Get-FpProcs | ForEach-Object { "$($_.ProcessId)" })
    $taskbar = @($lines | Where-Object { $_ -match '\|(Shell_TrayWnd|Shell_SecondaryTrayWnd|MultitaskingViewFrame|TaskListThumbnailWnd|XamlExplorerHostIslandWindow)\|' })
    Check "$tag no taskbar, task switcher or Task View window on the exam desktop" ($taskbar.Count -eq 0) ($taskbar -join " ; ")
    $visible = @($lines | Where-Object { $_ -match '^\d+\|[^|]*\|1\|' })
    $foreign = @($visible | Where-Object { $allowedPids -notcontains ($_.Split("|")[3]) })
    Check "$tag every visible window on the exam desktop belongs to FairPlay" ($foreign.Count -eq 0) (($foreign | Select-Object -First 5) -join " ; ")
    Check "$tag the exam desktop shows a FairPlay window" ($visible.Count -ge 1) ("visible=$($visible.Count)")
    $defaultLines = [FpProbe]::WindowsOn("Default")
    $hasTray = @($defaultLines | Where-Object { $_ -match '\|Shell_TrayWnd\|' }).Count -gt 0
    Log "$tag the original desktop still has its taskbar (so it is the desktop that is out of reach): $hasTray"
    # --- keyboard hook
    $keys = [FpProbe]::Keys($lockedChords)
    Log "$tag keys: $keys"
    $result = @{}
    foreach ($part in $keys.Split(";")) { $kv = $part.Split("="); if ($kv.Count -eq 2) { $result[$kv[0]] = $kv[1] } }
    # Owner-approved hardening (docs/hardening-1211.md section 2): while locked, every injected key is dropped and counted, so
    # a plain key sent by this test (SendInput) no longer reaches the system. The probe is valid when the plain key is
    # dropped too AND the app counted the injected input (the shortcut checks below can no longer tell the shortcut rule
    # from the injected-key rule; the shortcut rules themselves are the hook's unit tests).
    Check "$tag injected keys are dropped while locked (a plain key stays up)" ($result["a"] -eq "up") $keys
    $counted = Wait-Until { try { (Get-Content -LiteralPath (Join-Path $data "logs\fairplay-diag.log") -Raw -ErrorAction Stop) -match "synthetic_input: injected input events: [1-9]" } catch { $false } } 20
    Check "$tag the app counted the injected input and reported it" $counted ""
    foreach ($chord in @("win", "alt-tab", "alt-esc", "ctrl-esc", "ctrl-shift-esc", "alt-f4", "apps", "print-screen", "ctrl-c", "ctrl-v")) {
        Check "$tag keyboard hook swallows $chord" ($result[$chord] -eq "up") $keys
    }
    # --- the registry policy set
    # Windows protects HKCU\...\CurrentVersion\Policies\{System,Explorer}: on this image the key is owned by SYSTEM and a
    # standard user gets read only (measured by Probe-PolicyAccess before the baseline). The six lock values there
    # (Task Manager, lock workstation, change password, Win keys, logoff, shutdown) therefore cannot be written by a
    # student account; the app must still apply the nine it can, and must say in its log that six could not be applied.
    $locked = Get-Policies
    $notApplied = @()
    $refused = @()
    foreach ($policy in $policies) {
        $protected = $policy.p -in @($system, $explorer)
        $want = if ($protected -and -not $script:protectedPoliciesWritable) { $baseline[$policy.n] } else { $policy.a }
        if ($locked[$policy.n] -ne $want) { $notApplied += "$($policy.n)=$($locked[$policy.n]) (want $want)" }
        if ($protected -and -not $script:protectedPoliciesWritable) { $refused += $policy.n }
    }
    Check "$tag every per-user policy value a standard user may write is applied (refused by Windows: $($refused.Count))" ($notApplied.Count -eq 0) ($notApplied -join "; ")
    $diagText = ""
    try { $diagText = (Get-Content -LiteralPath (Join-Path $data "logs\fairplay-diag.log") -Raw -ErrorAction Stop) } catch { }
    if ($refused.Count -gt 0) {
        Check "$tag the app reports the $($refused.Count) policies Windows refused instead of silently skipping them" ($diagText -match "policy apply failed: $($refused.Count) policies could not be applied") ""
    } else {
        Check "$tag the app reports no policy failure" ($diagText -notmatch "policy apply failed") ""
    }
    # Mac parity (docs/mac-parity-1212.md): Mac drops the presentation options the system refuses and keeps the lock, because
    # the keyboard tap carries it; Windows does the same with the policy values a standard account cannot write. The lock
    # must stay on and the hook must swallow the keys those values would have covered (Win keys, Ctrl+Shift+Esc = Task Manager).
    Check "$tag the lock stays on and the keyboard hook covers the Win keys and Task Manager chord ($($refused.Count) policy values refused by Windows)" (((Locked-State) -eq 1) -and ($result["win"] -eq "up") -and ($result["ctrl-shift-esc"] -eq "up")) $keys
    # --- clipboard: the pre-lock text is gone, and a copy made while locked is wiped
    Check "$tag clipboard text from before the lock was wiped" ((Wait-Until { [FpProbe]::ClipboardFormats() -eq 0 } 15)) ("formats=$([FpProbe]::ClipboardFormats())")
    $set = [FpProbe]::SetClipboardText("copied while locked")
    $wiped = Wait-Until { [FpProbe]::ClipboardFormats() -eq 0 } 15
    Check "$tag clipboard filled while locked is wiped" ($set -and $wiped) ("set=$set formats=$([FpProbe]::ClipboardFormats())")
    # --- a program started during the lock is refused
    $notepad = Start-Process -FilePath "$env:SystemRoot\System32\notepad.exe" -PassThru
    Log "$tag started notepad pid=$($notepad.Id) on the original desktop"
    Start-Sleep -Seconds 6
    $notepad.Refresh()
    Log "$tag notepad after 6 s: exited=$($notepad.HasExited)"
    foreach ($desk in @("Default", "FairPlayExam")) {
        foreach ($line in [FpProbe]::WindowsOn($desk)) { if ($line -notmatch '^\d+\|(IME|MSCTFIME UI|Chrome_WidgetWin_0|Base_PowerMessageWindow|DummyDWMListenerWindow)\|') { Log "$tag after-notepad window on ${desk}: $line" } }
    }
    Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.Name -imatch 'notepad|ApplicationFrameHost' } | ForEach-Object { Log "$tag after-notepad process pid=$($_.ProcessId) ppid=$($_.ParentProcessId) $($_.Name)" }
    $closed = Wait-Until { $notepad.Refresh(); $notepad.HasExited } 45
    Check "$tag a program started while locked is closed by the lock" $closed ("exited=$($notepad.HasExited)")
    if (-not $notepad.HasExited) { Stop-Process -Id $notepad.Id -Force -ErrorAction SilentlyContinue }
    # --- the lock heartbeat reaches the server
    $before = (Srv).beats
    $beating = Wait-Until { (Srv).beats -ge ($before + 2) } 40
    Check "$tag lock heartbeats keep arriving at the server" $beating ("beats $before -> $((Srv).beats)")
    Shot "$tag-locked"
    Save-AppLogs "$tag-locked"
}

function Assert-Restored([string]$tag, $baseline) {
    $restored = Wait-Until { (Diff-Policies $baseline (Get-Policies)).Count -eq 0 } 60
    Check "$tag every per-user policy value is back exactly as before" $restored ((Diff-Policies $baseline (Get-Policies)) -join "; ")
    Check "$tag locked event cleared" ((Wait-Until { (Locked-State) -ne 1 } 30)) ("state=$(Locked-State)")
    $watchdogGone = Wait-Until { (Watchdog-Proc).Count -eq 0 } 40
    Check "$tag watchdog helper has exited" $watchdogGone ("count=$((Watchdog-Proc).Count)")
    # exam-leave-marker.json is the hand-in cover (the 60 s "your session is being cleared" screen); it is checked
    # separately once the cover has ended (Wait-CoverEnd). Any other marker must already be gone.
    $left = Journal-Files
    Check "$tag no lock marker is left behind" (($left | Where-Object { $_ -match 'marker' -and $_ -ne 'exam-leave-marker.json' }).Count -eq 0) ($left -join ",")
}

# After a hand-in the app covers the exam page for COVER_SECONDS (fp-session leave.rs, same as the C# app) while it
# clears the site's sign-in data; closing the window is deliberately ignored until then. Then the leave marker goes.
function Wait-CoverEnd([string]$tag) {
    $marker = Join-Path $data "exam-leave-marker.json"
    $sawCover = Test-Path -LiteralPath $marker
    $ended = Wait-Until { -not (Test-Path -LiteralPath $marker) } 100
    Check "$tag the post-hand-in cover ends and its leave marker is cleared" $ended ("sawCover=$sawCover")
    $left = Journal-Files
    Check "$tag no marker file at all is left after the cover" (($left | Where-Object { $_ -match 'marker' }).Count -eq 0) ($left -join ",")
    foreach ($line in [FpProbe]::WindowsOn("FairPlayExam")) { if ($line -match '^\d+\|[^|]*\|1\|') { Log "$tag after the cover, visible on FairPlayExam: $line" } }
    Check "$tag the exam desktop is still the input desktop until the app is closed" ([FpProbe]::InputDesktopName() -eq "FairPlayExam") ([FpProbe]::InputDesktopName())
}

function Assert-KeysFree([string]$tag) {
    $keys = [FpProbe]::Keys($safeChords)
    Log "$tag keys: $keys"
    $result = @{}
    foreach ($part in $keys.Split(";")) { $kv = $part.Split("="); if ($kv.Count -eq 2) { $result[$kv[0]] = $kv[1] } }
    foreach ($name in @("apps", "ctrl-c", "ctrl-v", "a")) {
        Check "$tag keyboard hook is gone: $name reaches the system again" ($result[$name] -eq "down") $keys
    }
}

function Assert-ClipboardFree([string]$tag) {
    $set = [FpProbe]::SetClipboardText("copied after the exam")
    Start-Sleep -Seconds 6
    Check "$tag clipboard is no longer wiped" ($set -and ([FpProbe]::ClipboardFormats() -gt 0)) ("set=$set formats=$([FpProbe]::ClipboardFormats())")
    [void][FpProbe]::SetClipboardText("")
}

$exitCode = 1
try {
    Log "student run: user=$env:USERNAME session=$([Diagnostics.Process]::GetCurrentProcess().SessionId) pwsh=$($PSVersionTable.PSVersion)"
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    Check "runs as a standard user, not elevated" (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) $identity.Name
    Check "the original desktop is the input desktop at the start" ([FpProbe]::InputDesktopName() -eq "Default") ([FpProbe]::InputDesktopName())
    Check "no FairPlay process exists before the test" ((Get-FpProcs).Count -eq 0)
    Shot "00-start"
    foreach ($w in @(Get-Process | Where-Object { $_.MainWindowTitle })) { Log ("  window owner before the test: {0} pid={1} title={2}" -f $w.ProcessName, $w.Id, $w.MainWindowTitle) }
    foreach ($line in [FpProbe]::WindowsOn("Default")) { if ($line -match '^\d+\|[^|]*\|1\|') { Log "  visible on Default: $line" } }

    # ---------------------------------------------------------------- 1. install as a student
    $installer = Start-Process -FilePath $Setup -ArgumentList @("--quiet", "--no-launch", "--no-desktop-shortcut") -PassThru
    $finished = $installer.WaitForExit(720000)
    Check "installer finishes" ($finished -and $installer.ExitCode -eq 0) ("exit=$($installer.ExitCode)")
    Check "installed application exists" (Test-Path -LiteralPath $exe)
    $versionFile = Join-Path $Root "version.txt"
    $versionProcess = Start-Process -FilePath $exe -ArgumentList "--version" -PassThru -Wait -RedirectStandardOutput $versionFile
    $versionOutput = if (Test-Path -LiteralPath $versionFile) { (Get-Content -LiteralPath $versionFile -Raw) } else { "" }
    Check "installed application reports its version" ("$versionOutput".Trim() -eq $Version) "$versionOutput exit=$($versionProcess.ExitCode)"
    if (-not (Test-Path -LiteralPath $exe)) { throw "the installation failed; nothing further can run" }

    Probe-PolicyAccess
    $baseline = Get-Policies
    Log ("baseline policy values: " + (($baseline.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join " "))
    Check "the baseline has none of the lock's values applied" ((($policies | Where-Object { $baseline[$_.n] -eq $_.a -and $_.a -eq "1" }).Count) -eq 0)
    Check "the clipboard can be filled before the lock" ([FpProbe]::SetClipboardText("secret from before the exam"))

    # ---------------------------------------------------------------- 2. exam 1: the full happy path
    $process = Start-Exam "exam1"
    if (Wait-Locked "exam1") {
        if (Wait-ExamPage "exam1") {
            Start-Sleep -Seconds 10
            Assert-Locked "exam1" $baseline
            $status = Srv
            Check "exam1 the answer reached the server and the attempt is in progress" (($status.attempt.state -eq "progress") -and (@($status.answers | Where-Object { $_.kind -eq "answer" }).Count -ge 1)) ($status.attempt.state)
            Check "exam1 the page's browser storage round-trips" (@($status.loads | Where-Object { $_.roundtrip -eq $true }).Count -ge 1) (($status.loads | ConvertTo-Json -Compress))
            Check "exam1 the exam session cookie is sent back by the exam view" ($status.cookie_requests -ge 1) ("cookie_requests=$($status.cookie_requests)")
            # hand in: the page does it, the server records it, the app's signed state poll sees it and unlocks
            [void](SrvPost "/test/arm-handin" @{ armed = $true })
            $submitted = Wait-Until { (Srv).attempt.state -eq "submitted" } 30
            Check "exam1 the page handed in" $submitted ((Srv).attempt.state)
            $unlocked = Wait-Until { (Locked-State) -ne 1 } 90
            Check "exam1 the app unlocked after the signed submitted state" $unlocked ("locked=$(Locked-State)")
            Shot "exam1-unlocked"
            Save-AppLogs "exam1-unlocked"
            Assert-Restored "exam1" $baseline
            Assert-KeysFree "exam1"
            Assert-ClipboardFree "exam1"
            $notepad = Start-Process -FilePath "$env:SystemRoot\System32\notepad.exe" -PassThru
            Start-Sleep -Seconds 8
            $notepad.Refresh()
            Check "exam1 a program started after the exam is no longer closed" (-not $notepad.HasExited)
            if (-not $notepad.HasExited) { Stop-Process -Id $notepad.Id -Force -ErrorAction SilentlyContinue }
            Wait-CoverEnd "exam1"
        }
    }
    [void](Quit-App "exam1")
    Assert-Restored "exam1-after-quit" $baseline

    # ---------------------------------------------------------------- 2b. the separate exam screen is unavailable (Mac: a lock that cannot be confirmed is not kept)
    # Development builds can run without the exam desktop (FAIRPLAY_SEPARATE_DESKTOP=0) while an exam still requires it
    # (FAIRPLAY_REQUIRE_SEPARATE_DESKTOP=1): that is the "no exam screen here" case. The exam must be refused at once:
    # no question, no app closed, no attempt, no lock, no hook, no policy change, and the student is told.
    $attemptsBefore = [int](Srv).attempt_count
    $env:FAIRPLAY_SERVER = $base; $env:FAIRPLAY_APP_KEY = $Key
    $env:FAIRPLAY_REQUIRE_SEPARATE_DESKTOP = "1"; $env:FAIRPLAY_SEPARATE_DESKTOP = "0"
    $env:FAIRPLAY_DEV_KEEP = "windowsterminal,openconsole,wt,cmd,conhost,pwsh,powershell,python,pythonw,python3"
    $inTheWay = Start-Process -FilePath "$env:SystemRoot\System32\notepad.exe" -PassThru
    $logPath = Join-Path $data "logs\fairplay-diag.log"
    $linesBefore = try { @(Get-Content -LiteralPath $logPath -ErrorAction Stop).Count } catch { 0 }
    $link = "fairplay://open?url=" + [uri]::EscapeDataString("$base/exam/e2e-1")
    $noScreen = Start-Process -FilePath $exe -ArgumentList $link -WorkingDirectory (Split-Path $exe) -PassThru
    Log "noscreen started FairPlay.Shell.exe pid=$($noScreen.Id) on the normal desktop (separate desktop off, exam screen required)"
    $refusedAtOnce = Wait-Until { try { (@(Get-Content -LiteralPath $logPath -ErrorAction Stop) | Select-Object -Skip $linesBefore) -match "the separate exam screen is not available" } catch { $false } } 90
    Check "noscreen the app refuses the exam at once and says why in its log" $refusedAtOnce ""
    Start-Sleep -Seconds 3
    Check "noscreen no attempt was made on the server" ([int](Srv).attempt_count -eq $attemptsBefore) ("attempts $attemptsBefore -> $((Srv).attempt_count)")
    Check "noscreen the exam desktop was never opened and the normal desktop stays the input desktop" ([FpProbe]::InputDesktopName() -eq "Default") ([FpProbe]::InputDesktopName())
    Check "noscreen nothing is locked (no locked event, no lock marker)" (((Locked-State) -ne 1) -and (@(Journal-Files | Where-Object { $_ -match 'marker' }).Count -eq 0)) ((Journal-Files) -join ",")
    Check "noscreen the app in the way was not closed (nothing is closed before a lock)" (-not $inTheWay.HasExited) ("exited=$($inTheWay.HasExited)")
    Check "noscreen no per-user policy value was changed" ((Diff-Policies $baseline (Get-Policies)).Count -eq 0) ((Diff-Policies $baseline (Get-Policies)) -join "; ")
    Assert-KeysFree "noscreen"
    foreach ($line in [FpProbe]::WindowsOn("Default")) {
        $f = $line.Split("|")
        if ($f.Count -ge 4 -and $f[2] -eq "1" -and (Fp-Only | Where-Object { "$($_.ProcessId)" -eq $f[3] })) { [void][FpProbe]::CloseWindow([long]$f[0]) }
    }
    if (-not (Wait-Until { (Fp-Only).Count -eq 0 } 40)) { Show-Procs "noscreen-quit-failed"; Kill-Fp (Fp-Only) }
    if (-not $inTheWay.HasExited) { Stop-Process -Id $inTheWay.Id -Force -ErrorAction SilentlyContinue }
    Remove-Item Env:\FAIRPLAY_SEPARATE_DESKTOP -ErrorAction SilentlyContinue
    Save-AppLogs "noscreen"

    # ---------------------------------------------------------------- 3. exam 2: the app process is killed mid-exam
    $process = Start-Exam "crash1"
    if ((Wait-Locked "crash1") -and (Wait-ExamPage "crash1")) {
        Start-Sleep -Seconds 5
        Show-Procs "before-kill"
        $child = @(Child-Proc)
        Check "crash1 the exam-desktop app process exists to be killed" ($child.Count -eq 1)
        Kill-Fp $child
        Log "crash1 killed the exam-desktop app process"
        Shot "crash1-after-kill"
        # observed on the first run: the trusted watchdog relaunches the app on the exam desktop and the host adopts it
        $killedPid = $child[0].ProcessId
        $relaunched = Wait-Until { @(Child-Proc | Where-Object { $_.ProcessId -ne $killedPid }).Count -eq 1 } 60
        Show-Procs "after-kill"
        Check "crash1 the watchdog relaunches the app on the exam desktop" $relaunched
        Check "crash1 the host adopts the relaunched app and stays" ((Host-Proc).Count -eq 1)
        Check "crash1 the screen stays on the exam desktop with the relaunched app" ([FpProbe]::InputDesktopName() -eq "FairPlayExam") ([FpProbe]::InputDesktopName())
        Check "crash1 the relaunched app is not locked (a crash never leaves a lock without its exam)" (Wait-Until { (Locked-State) -ne 1 } 30) ("state=$(Locked-State)")
        Assert-Restored "crash1" $baseline
        Assert-KeysFree "crash1"
        Save-AppLogs "crash1-recovered"
        $status = Srv
        Check "crash1 the attempt is still open on the server (a crash is not a leave)" ($status.attempt.state -eq "progress") ($status.attempt.state)
        # Mac parity (Watchdog.run for a Connect exam): the app comes back unlocked, the attempt is left open and the crash is
        # not reported through the watchdog (its marker holds no attempt token); nothing was sent as a leave either.
        Check "crash1 no leave and no watchdog crash report reached the server for the Connect exam" (@($status.paths | Where-Object { $_ -match '/leave$|/events$|killed' }).Count -eq 0) (($status.paths | Select-Object -Last 8) -join ",")
    }
    [void](Quit-App "crash1")

    # ---------------------------------------------------------------- 4. exam 3: relaunch after the crash resumes the same attempt
    $loadsBefore = @((Srv).loads).Count
    $process = Start-Exam "resume"
    if ((Wait-Locked "resume") -and (Wait-Until { @((Srv).loads).Count -gt $loadsBefore -and @((Srv).loads)[-1].roundtrip -ne $null } 90)) {
        $status = Srv
        $last = @($status.loads)[-1]
        Check "resume the server reused the same open attempt for the same device (re-entry)" ($status.attempt.state -in @("progress", "started")) ($status.attempt.state)
        Check "resume the previous run's cookie was cleared before the first page" ($last.stale_cookie -eq $false) (($status.loads | ConvertTo-Json -Compress))
        Check "resume the previous run's browser storage was cleared before the first page" ($null -eq $last.prior_marker) (($status.loads | ConvertTo-Json -Compress))
        Assert-Locked "resume" $baseline
        [void](SrvPost "/test/arm-handin" @{ armed = $true })
        Check "resume the page handed in" (Wait-Until { (Srv).attempt.state -eq "submitted" } 30) ((Srv).attempt.state)
        Check "resume the app unlocked" (Wait-Until { (Locked-State) -ne 1 } 90) ("locked=$(Locked-State)")
        Start-Sleep -Seconds 5
        Show-Procs "resume-after-unlock"
        Save-AppLogs "resume-unlocked"
        Assert-Restored "resume" $baseline
        Wait-CoverEnd "resume"
    }
    [void](Quit-App "resume")

    # ---------------------------------------------------------------- 5. exam 4: everything is killed at once, then the app is started again
    $process = Start-Exam "crash2"
    if ((Wait-Locked "crash2") -and (Wait-ExamPage "crash2")) {
        Start-Sleep -Seconds 3
        Show-Procs "before-kill-all"
        Kill-Fp (Fp-Only)
        Log "crash2 killed every FairPlay process"
        Start-Sleep -Seconds 3
        Log ("crash2 right after: input desktop=" + [FpProbe]::InputDesktopName() + " policies differ: " + ((Diff-Policies $baseline (Get-Policies)).Count))
        Shot "crash2-after-kill"
        # the next start recovers: policies back, the screen returned, and the app opens normally
        $process = Start-Exam "crash2-restart" $false
        Check "crash2 after the restart every per-user policy value is back as before" (Wait-Until { (Diff-Policies $baseline (Get-Policies)).Count -eq 0 } 60) ((Diff-Policies $baseline (Get-Policies)) -join "; ")
        Check "crash2 the restarted app is not locked" ((Locked-State) -ne 1) ("state=$(Locked-State)")
        Save-AppLogs "crash2-recovered"
        Assert-KeysFree "crash2"
    }
    [void](Quit-App "crash2")
    Assert-Restored "final" $baseline
    $restoreOnly = Start-Process -FilePath $exe -ArgumentList "--restore-only" -PassThru -Wait
    Check "after the app is closed the restore command finds a consistent journal and exits 0" ($restoreOnly.ExitCode -eq 0) ("exit=$($restoreOnly.ExitCode)")

    # ---------------------------------------------------------------- 6. uninstall
    $uninstaller = Start-Process -FilePath $Setup -ArgumentList @("--uninstall", "--quiet") -PassThru
    $done = $uninstaller.WaitForExit(300000)
    Check "uninstaller finishes" ($done -and $uninstaller.ExitCode -eq 0) ("exit=$($uninstaller.ExitCode)")
    Check "the application folder is removed" (Wait-Until { -not (Test-Path -LiteralPath $installRoot) } 60)
} catch {
    Check "the run completed without an unexpected error" $false ($_ | Out-String)
} finally {
    try { Shot "99-end" } catch { }
    try { Save-AppLogs "final" } catch { }
    Kill-Fp (Fp-Only)
    $failed = @($script:checks | Where-Object { -not $_.passed })
    [ordered]@{
        scope = "installed (development-feature) app, standard user, real WebView2 exam view, real lockdown, real input and clipboard, signed Connect v2 protocol against tools/e2e-win-server.py"
        passed = $script:checks.Count - $failed.Count
        failed = $failed.Count
        checks = $script:checks.ToArray()
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $Root "e2e-result.json") -Encoding utf8
    $exitCode = if ($failed.Count -eq 0 -and $script:checks.Count -gt 0) { 0 } else { 1 }
    Log "student run finished: checks=$($script:checks.Count) failed=$($failed.Count)"
    Set-Content -LiteralPath (Join-Path $Root "student.exit") -Value $exitCode -Encoding ascii
}
exit $exitCode
