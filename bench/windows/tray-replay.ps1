# PowerShell 7.4+. Uses target-process messages unless -PhysicalHotkeys is supplied.
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Trial,
    [ValidateSet(15,180)][int]$BufferSeconds=15,
    [ValidateSet('h264','hevc')][string]$Codec='h264',
    [switch]$ExpectUnload,
    [switch]$ExpectIsolation,
    [switch]$StudioSmoke,
    [switch]$PhysicalHotkeys,
    [switch]$DetailedMotion,
    [switch]$Hud,
    [switch]$RenderProbe,
    [switch]$VerifyNotification,
    [string]$FFmpeg = 'ffmpeg',
    [string]$Blender = 'C:/Program Files/Blender Foundation/Blender 5.2/blender.exe',
    [ValidateRange(1,500)][int]$RenderFrames = 36
)
$ErrorActionPreference='Stop'
$exe=(Resolve-Path -LiteralPath $Executable).Path
$trialDir=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Trial)
if (Test-Path -LiteralPath $trialDir) { throw "Trial directory already exists" }
if (Get-Process -Name clipflow -ErrorAction SilentlyContinue) { throw "Another ClipFlow process is running" }
$profileDir=Join-Path $trialDir 'appdata'
$clips=Join-Path $trialDir 'clipflow'
$stderr=Join-Path $trialDir 'primary.stderr.log'
New-Item -ItemType Directory -Path "$profileDir/ClipFlow",$clips | Out-Null
$runKey=Get-ItemProperty -LiteralPath 'HKCU:/Software/Microsoft/Windows/CurrentVersion/Run' -ErrorAction SilentlyContinue
$startupStatus=Get-ItemProperty -LiteralPath 'HKCU:/Software/Microsoft/Windows/CurrentVersion/Explorer/StartupApproved/Run' -ErrorAction SilentlyContinue
$approval=@($startupStatus.ClipFlow)
$loginEnabled=[bool]$runKey.ClipFlow -and ($approval.Count -lt 8 -or @($approval | Select-Object -Last 8 | Where-Object { $_ -ne 0 }).Count -eq 0)
if ($ExpectIsolation) { $ExpectUnload=$true }
$settings=@{
    bufferSeconds=$BufferSeconds; targetFps=60; bitrateKbps=10000; codec=$Codec; monitorIndex=0
    outputDir=$clips; autostartBuffer=$true; minimizeToTray=$true; captureSystemAudio=$true
    # The tagged build attempts its Windows toast only with this preference
    # enabled when our motion source is foreground. Use the same path in both.
    captureMicrophone=$false; openTrimmerAfterSave=[bool]$VerifyNotification; hotkeySave='Alt+C'; hotkeyToggle='Alt+Shift+C'
    playSaveSound=$false; hudEnabled=[bool]$Hud; autoCleanupDays=0; launchAtStartup=$loginEnabled
    privacyPauseWhenUnfocused=$false; adaptiveEco=$false; autoSwitchProfiles=$false; organizeByGame=$false
    autosaveOnGameExit=$false; alwaysOnTop=$false
}
$settings | ConvertTo-Json -Depth 25 | Set-Content "$profileDir/ClipFlow/settings.json"
$testEnv=@{APPDATA=$profileDir; WEBVIEW2_USER_DATA_FOLDER="$trialDir/webview"; RUST_LOG='info,clipflow_lib=trace'}
if ($StudioSmoke) {
    $testEnv.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=0 --remote-debugging-address=127.0.0.1'
}
Get-FileHash $exe | Select-Object Path,Hash | ConvertTo-Json | Set-Content "$trialDir/executable.json"
(Get-Date).ToUniversalTime().ToString('O') | Set-Content "$trialDir/start-utc.txt"
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class BenchWindows {
    private delegate bool Callback(IntPtr window, IntPtr unused);
    [DllImport("user32.dll")] private static extern bool EnumWindows(Callback cb, IntPtr unused);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr w, out uint pid);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] private static extern int GetClassName(IntPtr w, StringBuilder b, int n);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] private static extern int GetWindowText(IntPtr w, StringBuilder b, int n);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr w);
    [DllImport("user32.dll",EntryPoint="GetWindowLongW")] private static extern int GetWindowLong(IntPtr w,int index);
    public static bool IsTopmost(int pid) { return (GetWindowLong(Find(pid,false),-20)&8)!=0; }
    [DllImport("user32.dll")] private static extern bool GetWindowDisplayAffinity(IntPtr w,out uint flags);
    [DllImport("user32.dll",SetLastError=true)] private static extern bool PostMessage(IntPtr w,uint msg,IntPtr wp,IntPtr lp);
    [DllImport("user32.dll")] private static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] private static extern void keybd_event(byte vk,byte scan,uint flags,UIntPtr extra);
    public static void PressRegisteredShortcut(bool toggle) {
        foreach (int key in new int[]{0x10,0x11,0x12,0x43,0x5B,0x5C})
            if ((GetAsyncKeyState(key)&0x8000)!=0) throw new InvalidOperationException("Another chord is held");
        keybd_event(0x12,0,0,UIntPtr.Zero);
        if (toggle) keybd_event(0x10,0,0,UIntPtr.Zero);
        keybd_event(0x43,0,0,UIntPtr.Zero);
        keybd_event(0x43,0,2,UIntPtr.Zero);
        if (toggle) keybd_event(0x10,0,2,UIntPtr.Zero);
        keybd_event(0x12,0,2,UIntPtr.Zero);
    }
    public static IntPtr Find(int pid, bool shortcut) {
        IntPtr result=IntPtr.Zero;
        EnumWindows((w,unused) => {
            GetWindowThreadProcessId(w,out uint owner);
            if (owner!=pid) return true;
            var text=new StringBuilder(256);
            if(shortcut) GetClassName(w,text,256); else GetWindowText(w,text,256);
            if(shortcut ? text.ToString()=="global_hotkey_app" : text.ToString().Contains("Instant Replay Studio")) {
                result=w; return false;
            }
            return true;
        },IntPtr.Zero);
        return result;
    }
    public static void Send(int pid, bool save) {
        var target=Find(pid,save);
        if(target==IntPtr.Zero || !PostMessage(target,save?0x312U:0x10U,(IntPtr)(save?65557:0),(IntPtr)(save?0x430001:0)))
            throw new InvalidOperationException("Benchmark window message failed");
    }
    private static IntPtr OwnedClass(int pid, string wanted) {
        IntPtr target=IntPtr.Zero;
        EnumWindows((w,unused) => {
            GetWindowThreadProcessId(w,out uint owner);
            if(owner!=pid) return true;
            var name=new StringBuilder(128);
            GetClassName(w,name,128);
            if(name.ToString()!=wanted) return true;
            target=w; return false;
        },IntPtr.Zero);
        if(target==IntPtr.Zero) throw new InvalidOperationException(wanted+" not found");
        return target;
    }
    public static void TrayOpen(int pid) {
        // tray-icon 0.27's Shell_NotifyIcon callback, scoped to the trial process.
        if(!PostMessage(OwnedClass(pid,"tray_icon_app"),6002,IntPtr.Zero,(IntPtr)0x202))
            throw new InvalidOperationException("Tray callback failed");
    }
    public static uint HudAffinity(int pid) {
        var hud=OwnedClass(pid,"dev.clipflow.app.RecordingHUD");
        if(!IsWindowVisible(hud) || !GetWindowDisplayAffinity(hud,out uint flags))
            throw new InvalidOperationException("Visible HUD affinity unavailable");
        return flags;
    }
    public static void Toggle(int pid) {
        // global-hotkey ID uses keyboard-types SHIFT (0x200), while LPARAM uses Win32 MOD_SHIFT (4).
        if(!PostMessage(Find(pid,true),0x312,(IntPtr)((0x201 << 16) | 21),(IntPtr)0x430005))
            throw new InvalidOperationException("Toggle message failed");
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct MemoryCounters {
        public uint cb, pageFaults;
        public UIntPtr peakWorking, working, peakPaged, paged, peakNonpaged, nonpaged, pagefile, peakPagefile, privateBytes;
    }
    [DllImport("psapi.dll",SetLastError=true)]
    private static extern bool GetProcessMemoryInfo(IntPtr process, ref MemoryCounters data, uint bytes);
    public static System.Threading.Tasks.Task ProbeSaveMemory(int pid, string output) {
        return System.Threading.Tasks.Task.Run(() => {
            using (var process=System.Diagnostics.Process.GetProcessById(pid)) {
                IntPtr handle=process.Handle;
                var counters=new MemoryCounters();
                counters.cb=(uint)Marshal.SizeOf<MemoryCounters>();
                var clock=System.Diagnostics.Stopwatch.StartNew();
                var rows=new StringBuilder("utc,workingBytes,privateBytes\n");
                while (clock.ElapsedMilliseconds < 8000) {
                    if (!GetProcessMemoryInfo(handle,ref counters,counters.cb))
                        throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
                    rows.Append(DateTime.UtcNow.ToString("O")).Append(',').Append(counters.working.ToUInt64())
                        .Append(',').AppendLine(counters.privateBytes.ToUInt64().ToString());
                    System.Threading.Thread.Sleep(5);
                }
                System.IO.File.WriteAllText(output,rows.ToString());
            }
        });
    }
}
'@
function BrowserChildren {
    # Keep every known descendant PID, even if its parent was the first to exit.
    $rows=Get-CimInstance Win32_Process -Property Name,ProcessId,ParentProcessId
    do {
        $before=$known.Count
        foreach ($row in $rows) {
            if ($known.Contains([int]$row.ParentProcessId)) { [void]$known.Add([int]$row.ProcessId) }
        }
    } while ($known.Count -gt $before)
    @($rows | Where-Object { $known.Contains([int]$_.ProcessId) -and $_.Name -eq 'msedgewebview2.exe' })
}
function Wait-Until([scriptblock]$condition,[string]$label,[int]$seconds=20) {
    $end=[datetime]::UtcNow.AddSeconds($seconds)
    while (!(& $condition)) {
        if ($cf.HasExited -or [datetime]::UtcNow -gt $end) { throw "Failed waiting for $label" }
        Start-Sleep -Milliseconds 150
    }
}
function StudioOwner {
    if ([BenchWindows]::Find($cf.Id,$false) -ne [IntPtr]::Zero) { return $cf.Id }
    $children=Get-CimInstance Win32_Process -Filter "ParentProcessId=$($cf.Id) AND Name='clipflow.exe'" -Property ExecutablePath,ProcessId
    foreach ($entry in $children) {
        if ($entry.ExecutablePath -eq $exe -and [BenchWindows]::Find($entry.ProcessId,$false) -ne [IntPtr]::Zero) {
            return $entry.ProcessId
        }
    }
    return 0
}
function VisibleStudio {
    $owner=StudioOwner
    return $owner -ne 0 -and [BenchWindows]::IsWindowVisible([BenchWindows]::Find($owner,$false))
}
try {
    $cf=Start-Process $exe -WindowStyle Hidden -PassThru -Environment $testEnv -RedirectStandardError $stderr
    $known=[Collections.Generic.HashSet[int]]::new()
    [void]$known.Add($cf.Id)
    Wait-Until { (Get-Content -Raw $stderr) -match 'submitted=\d+, encoded=[1-9]' } 'capture'
    Wait-Until { (StudioOwner) -ne 0 -and @(BrowserChildren).Count -gt 0 } 'initial Studio and WebView2'
    $beforeClose=@(BrowserChildren).Count
    if ($StudioSmoke) {
        node "$PSScriptRoot/studio-smoke.mjs" $trialDir initial 0
        if ($LASTEXITCODE) { throw "Initial Studio IPC check failed" }
        if (![BenchWindows]::IsTopmost((StudioOwner))) { throw "Actual Studio HWND is not pinned" }
    }
    $firstStudio=StudioOwner
    [BenchWindows]::Send($firstStudio,$false)
    Wait-Until { !(VisibleStudio) } 'studio close'
    if ($ExpectUnload) { Wait-Until { @(BrowserChildren).Count -eq 0 } 'WebView2 shutdown' 35 }
    $afterClose=@(BrowserChildren).Count
    $closedModules=@((Get-Process -Id $cf.Id).Modules | Where-Object ModuleName -Match 'WebView|msedge' |
        Select-Object -ExpandProperty ModuleName)
    if ($ExpectIsolation) {
        if ($firstStudio -eq $cf.Id -or $closedModules.Count) { throw "Recorder loaded the browser runtime" }
        Wait-Until { !(Get-Process -Id $firstStudio -ErrorAction SilentlyContinue) } 'Studio host to exit'
    }
    if ($RenderProbe) {
        & "$PSScriptRoot/run-offscreen-render.ps1" -Trial $trialDir -Blender $Blender -Frames $RenderFrames
        if ($cf.HasExited) { throw 'Recorder exited during offscreen render' }
        $afterRender=@(BrowserChildren).Count
        if ($ExpectUnload -and $afterRender -ne 0) { throw 'Studio reloaded during render' }
        [pscustomobject]@{pid=$cf.Id; beforeClose=$beforeClose; closed=$afterClose; afterRender=$afterRender} |
            ConvertTo-Json | Set-Content "$trialDir/render-lifecycle.json"
        return
    }
    $long=$BufferSeconds -eq 180
    $duration=if ($long) { 197 } else { 60 }
    $saveAt=if ($long) { @(190) } else { @(18,35,52) }
    $timer=[Diagnostics.Stopwatch]::StartNew()
    $python=(Get-Command python.exe).Source
    $motionArgs=@(
        "`"$PSScriptRoot/motion.py`"", "`"$trialDir/source-presents.csv`"", $duration, '--fullscreen'
    )
    if ($VerifyNotification) {
        $motionArgs += '--windowed-foreground'
    }
    if ($long) { $motionArgs += '--audio' }
    if ($DetailedMotion) { $motionArgs += '--detail' }
    $source=Start-Process $python -WindowStyle Hidden -PassThru -ArgumentList $motionArgs -RedirectStandardError "$trialDir/source.stderr.log"
    if (Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue) {
        $gpu=Start-Process nvidia-smi.exe -WindowStyle Hidden -PassThru -ArgumentList @(
            '--query-gpu=timestamp,utilization.gpu,utilization.encoder,utilization.decoder,memory.used',
            '--format=csv,nounits','-l','1') -RedirectStandardOutput "$trialDir/gpu.csv"
    }
    $index=0
    $nextGpuSample=0
    $saveProbe=$null
    while (!$source.HasExited) {
        if ($long -and !$saveProbe -and $timer.Elapsed.TotalSeconds -ge 187) {
            $saveProbe=[BenchWindows]::ProbeSaveMemory($cf.Id,(Join-Path $trialDir 'save-memory.csv'))
        }
        if ($index -lt $saveAt.Count -and $timer.Elapsed.TotalSeconds -ge $saveAt[$index]) {
            if ($PhysicalHotkeys) { [BenchWindows]::PressRegisteredShortcut($false) }
            else { [BenchWindows]::Send($cf.Id,$true) }
            $index++
        }
        $browsers=@(BrowserChildren)
        $procs=@(Get-Process -Id @($known) -ErrorAction SilentlyContinue)
        [pscustomobject]@{
            elapsedS=$timer.Elapsed.TotalSeconds; app='ClipFlow'; cpuS=($procs | Measure-Object CPU -Sum).Sum
            workingSetMiB=($procs | Measure-Object WorkingSet64 -Sum).Sum / 1MB
            processes=$procs.Count; webviews=$browsers.Count; privateMiB=($procs | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB
        } | Export-Csv "$trialDir/load.csv" -Append
        if ($timer.Elapsed.TotalSeconds -ge $nextGpuSample) {
            $nextGpuSample=$timer.Elapsed.TotalSeconds+4
            $where=($procs | ForEach-Object { "Name LIKE 'pid_$($_.Id)[_]%'" }) -join ' OR '
            Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUEngine -Filter $where -ErrorAction SilentlyContinue |
                Select-Object Name,RunningTime,Timestamp_Sys100NS,@{n='elapsedS';e={$timer.Elapsed.TotalSeconds}} |
                Export-Csv "$trialDir/gpu-engines.csv" -Append
        }
        if ($ExpectUnload -and $browsers.Count) { throw "WebView2 returned during recording" }
        Start-Sleep -Milliseconds 900
    }
    if ($source.ExitCode -ne 0) { throw "Motion source failed" }
    if ($saveProbe) { $saveProbe.GetAwaiter().GetResult() }
    Wait-Until { @(Get-ChildItem $clips -Filter '*.mp4').Count -eq $saveAt.Count -and
        [regex]::Matches((Get-Content -Raw $stderr),'replay saved:').Count -eq $saveAt.Count } 'completed clips'
    if ($VerifyNotification) {
        & powershell.exe -NoProfile -File "$PSScriptRoot/verify-notice.ps1" -Trial $trialDir -FFmpeg $FFmpeg
        if ($LASTEXITCODE -ne 0) { throw 'Native notification was not observed in the generated footage' }
    }
    $second=Start-Process $exe -WindowStyle Hidden -PassThru -Environment $testEnv -RedirectStandardError "$trialDir/second.stderr.log"
    Wait-Until { $second.HasExited -and $second.ExitCode -eq 0 -and
        (VisibleStudio) } 'second launch reopening the same recorder'
    $afterReopen=@(BrowserChildren).Count
    if ($StudioSmoke) {
        $assets=New-Item -ItemType Directory -Path "$trialDir/probe-assets"
        $finished=Get-ChildItem -LiteralPath $clips -Filter '*.mp4' | Select-Object -First 1
        Copy-Item -LiteralPath $finished.FullName -Destination (Join-Path $assets 'sample.mp4')
        node "$PSScriptRoot/studio-smoke.mjs" $trialDir reopened $index
        if ($LASTEXITCODE) { throw "Reopened Studio IPC check failed" }
        if (![BenchWindows]::IsTopmost((StudioOwner))) { throw "Reopened Studio HWND is not pinned" }
    }
    [BenchWindows]::Send((StudioOwner),$false)
    if ($ExpectUnload) { Wait-Until { @(BrowserChildren).Count -eq 0 } 'second complete unload' 35 }
    if ($ExpectUnload) {
        [BenchWindows]::TrayOpen($cf.Id)
        Wait-Until { VisibleStudio } 'tray reopen'
        [BenchWindows]::Send((StudioOwner),$false)
        Wait-Until { @(BrowserChildren).Count -eq 0 } 'tray close'
        if ($PhysicalHotkeys) { [BenchWindows]::PressRegisteredShortcut($true) }
        else { [BenchWindows]::Toggle($cf.Id) }
        Wait-Until { (Get-Content -Raw $stderr) -match 'arm/disarm hotkey pressed' } 'registered toggle dispatch'
        Start-Sleep -Milliseconds 700
        $disarmedCount=[regex]::Matches((Get-Content -Raw $stderr),'desktop frames=').Count
        Start-Sleep -Milliseconds 1050
        if ([regex]::Matches((Get-Content -Raw $stderr),'desktop frames=').Count -ne $disarmedCount) { throw "Disarm did not stop capture" }
        if ($PhysicalHotkeys) { [BenchWindows]::PressRegisteredShortcut($true) }
        else { [BenchWindows]::Toggle($cf.Id) }
        Wait-Until { [regex]::Matches((Get-Content -Raw $stderr),'desktop frames=').Count -gt $disarmedCount } 'one toggle rearms capture'
        if ([regex]::Matches((Get-Content -Raw $stderr),'arm/disarm hotkey pressed').Count -ne 2) { throw "Unexpected toggle count" }
        if ($Hud) { $affinity=[BenchWindows]::HudAffinity($cf.Id) }
    }
    [pscustomobject]@{pid=$cf.Id; second=$second.Id; beforeClose=$beforeClose; closed=$afterClose; reopened=$afterReopen;
        afterSecondClose=@(BrowserChildren).Count; closedHostModules=$closedModules; nativeHudAffinity=$affinity;
        saves=$index; seconds=$BufferSeconds; hud=[bool]$Hud; physicalHotkeys=[bool]$PhysicalHotkeys;
        detailedMotion=[bool]$DetailedMotion} | ConvertTo-Json | Tee-Object "$trialDir/lifecycle.json"
} finally {
    foreach ($child in @($gpu,$source,$second,$cf)) {
        if ($child -and !$child.HasExited) {
            Stop-Process -InputObject $child
            if (!$child.WaitForExit(10000)) { throw "Test process $($child.Id) did not exit" }
        }
    }
}
