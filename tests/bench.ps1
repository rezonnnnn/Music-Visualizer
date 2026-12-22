# Compares the resource use of one or more builds: tests\bench.ps1 -Exe a.exe,b.exe
# Plays the built-in test signal in a locked, always-on-top widget and alternates between the builds, so that
# whatever else the PC is doing hits them equally. -Idle also samples the widget asleep (only meaningful while
# the PC is silent). -Wav plays a file on the speakers instead of the test signal, to include real audio capture. Uses portable copies; your own settings are not touched.
param([Parameter(Mandatory)] [string[]]$Exe, [int]$Seconds = 8, [int]$Rounds = 3, [switch]$Idle, [string]$Wav)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System; using System.Runtime.InteropServices;
public class B {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("kernel32.dll")] public static extern bool QueryProcessCycleTime(IntPtr p, out ulong c);
}
'@
if (Get-Process music-visualizer -ErrorAction SilentlyContinue) { throw 'Quit Music Visualizer first.' }
function Sample($p, $secs) {   # percent of one core, and million CPU cycles a second
    $a = [uint64]0; $b = [uint64]0; $sw = [Diagnostics.Stopwatch]::StartNew()
    $p.Refresh(); $t = $p.TotalProcessorTime.TotalSeconds; [B]::QueryProcessCycleTime($p.Handle, [ref]$a) | Out-Null
    Start-Sleep -Seconds $secs
    $p.Refresh(); $s = $sw.Elapsed.TotalSeconds; [B]::QueryProcessCycleTime($p.Handle, [ref]$b) | Out-Null
    [pscustomobject]@{ Core = ($p.TotalProcessorTime.TotalSeconds - $t) / $s * 100; Cycles = ($b - $a) / $s / 1e6 }
}
$rows = foreach ($round in 1..$Rounds) { foreach ($path in $Exe) {
    $dir = Join-Path $env:TEMP "mvbench_$([IO.Path]::GetFileNameWithoutExtension($path))"
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item $path "$dir\music-visualizer.exe" -Force
    Set-Content "$dir\settings.ini" '[visualizer]', 'locked=1', 'always_on_top=1', 'hide_on_fullscreen=0' -Encoding ASCII
    $p = Start-Process "$dir\music-visualizer.exe" -PassThru
    Start-Sleep -Seconds 2
    $w = [B]::FindWindow('MusicVisualizer', [NullString]::Value)
    if ($w -eq [IntPtr]::Zero) { throw "$path did not open its window" }
    $asleep = if ($Idle) { (Sample $p $Seconds).Cycles } else { 0 }
    if ($Wav) { $player = New-Object System.Media.SoundPlayer (Resolve-Path $Wav).Path; $player.PlayLooping() }
    else { [B]::PostMessage($w, 0x8004, [IntPtr]1, [IntPtr]0) | Out-Null }
    Start-Sleep -Seconds 1
    $s = Sample $p $Seconds
    [pscustomobject]@{ Build = Split-Path $path -Leaf; 'Core %' = $s.Core; 'Mcycles/s' = $s.Cycles; 'Idle Mcycles/s' = $asleep
                       'Private MB' = $p.PrivateMemorySize64 / 1MB; 'Working set MB' = $p.WorkingSet64 / 1MB }
    if ($Wav) { $player.Stop() }
    [B]::PostMessage($w, 0x10, [IntPtr]0, [IntPtr]0) | Out-Null
    if (-not $p.WaitForExit(4000)) { $p.Kill() }
} }
$rows | Group-Object Build | ForEach-Object {
    $o = [ordered]@{ Build = $_.Name; 'File KB' = '' }
    $o['File KB'] = [int]((Get-Item ($Exe | Where-Object { (Split-Path $_ -Leaf) -eq $o.Build })).Length / 1KB)
    foreach ($k in 'Core %', 'Mcycles/s', 'Idle Mcycles/s', 'Private MB', 'Working set MB') { $o[$k] = '{0:N2}' -f ($_.Group | Measure-Object $k -Average).Average }
    [pscustomobject]$o
} | Format-Table -AutoSize
