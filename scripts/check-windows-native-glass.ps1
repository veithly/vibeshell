# Requires the isolated windows_glass_smoke example and its localhost CDP port.
# Reads a few on-screen pixels of a synthetic background, never saved sessions.
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices; using System.Collections.Generic; using System.Text;
public class VibeGlassQA {
 public delegate bool Walk(IntPtr h,IntPtr p);
 [StructLayout(LayoutKind.Sequential)] public struct Rect {public int L,T,R,B;}
 [StructLayout(LayoutKind.Sequential)] public struct Point {public int X,Y;}
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
 [DllImport("user32.dll")] public static extern bool EnumWindows(Walk cb,IntPtr p);
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h,out uint pid);
 [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h,StringBuilder s,int count);
 [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h,IntPtr after,int x,int y,int w,int height,uint flags);
 [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h,out Rect r);
 [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h,ref Point p);
 [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(Point p);
 [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h,uint flags);
 [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h,int cmd);
 [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern int GetWindowLongW(IntPtr h,int index);
 [DllImport("user32.dll")] public static extern IntPtr GetDC(IntPtr h);
 [DllImport("user32.dll")] public static extern int ReleaseDC(IntPtr h,IntPtr dc);
 [DllImport("gdi32.dll")] public static extern uint GetPixel(IntPtr dc,int x,int y);
 [DllImport("dwmapi.dll")] public static extern int DwmSetWindowAttribute(IntPtr h,int a,ref int v,int size);
 public static Dictionary<string,IntPtr> Find(uint pid){var r=new Dictionary<string,IntPtr>();EnumWindows((h,p)=>{uint owner;GetWindowThreadProcessId(h,out owner);if(owner==pid){var n=new StringBuilder(512);GetWindowTextW(h,n,512);r[n.ToString()]=h;}return true;},IntPtr.Zero);return r;}
}
'@
$previous = [VibeGlassQA]::SetThreadDpiAwarenessContext([IntPtr](-4))
$report = @{checks=@();colors=@{}}
$fixture = Join-Path $PSScriptRoot 'windows-glass-fixture.mjs'
function Set-Background([string]$mode) {
 & node $fixture background $mode | Out-Null
 if($LASTEXITCODE -ne 0){throw 'Could not update isolated background'}
 Start-Sleep -Milliseconds 350
}
function Read-Pixel([int]$x,[int]$y) {
 $dc=[VibeGlassQA]::GetDC([IntPtr]::Zero)
 try {
  $rgb=[VibeGlassQA]::GetPixel($dc,$x,$y)
  if($rgb -eq [uint32]::MaxValue){throw 'Screen pixel unavailable'}
  return @{r=[int]($rgb-band255);g=[int](($rgb-shr8)-band255);b=[int](($rgb-shr16)-band255)}
 } finally { [VibeGlassQA]::ReleaseDC([IntPtr]::Zero,$dc)|Out-Null }
}
try {
 $process=Get-Process windows_glass_smoke -ErrorAction Stop | Select-Object -First 1
 $windows=[VibeGlassQA]::Find($process.Id)
 $main=$windows['VibeShell Glass QA - isolated'];$back=$windows['VibeShell Glass QA Background']
 if(!$main -or !$back){throw 'Run the isolated native example, not the production app'}
 if($windows.ContainsKey('VibeShell Glass QA - detached')){[VibeGlassQA]::ShowWindow($windows['VibeShell Glass QA - detached'],0)|Out-Null}
 [VibeGlassQA]::ShowWindow($main,9)|Out-Null
 [VibeGlassQA]::SetWindowPos($main,[IntPtr](-1),180,140,1200,840,0x50)|Out-Null
 [VibeGlassQA]::SetWindowPos($back,$main,40,40,1600,1000,0x50)|Out-Null
 $origin=[VibeGlassQA+Point]::new();[VibeGlassQA]::ClientToScreen($main,[ref]$origin)|Out-Null
 foreach($theme in @('dark','light')) {
  & node $fixture theme $theme | Out-Null
  if($LASTEXITCODE -ne 0){throw 'Could not set fixture theme'}
  $nativeTheme=[int]($theme -eq 'dark')
  [VibeGlassQA]::DwmSetWindowAttribute($main,20,[ref]$nativeTheme,4)|Out-Null
  Set-Background red; $red=Read-Pixel ($origin.X+200) ($origin.Y+660)
  Set-Background blue; $blue=Read-Pixel ($origin.X+200) ($origin.Y+660)
  if(($red.r-$blue.r) -lt 25 -or ($blue.b-$red.b) -lt 25){throw "$theme glass does not follow its real background: $($red|ConvertTo-Json -Compress) / $($blue|ConvertTo-Json -Compress)"}
  $report.colors[$theme]=@{red=$red;blue=$blue}
  $report.checks+= "$theme material tracks a separate HWND in live desktop pixels"
  Set-Background edge
  $backOrigin=[VibeGlassQA+Point]::new();[VibeGlassQA]::ClientToScreen($back,[ref]$backOrigin)|Out-Null
  $edge=[int]($backOrigin.X + 400*[VibeGlassQA]::GetDpiForWindow($back)/96)
  $mid=Read-Pixel $edge ($origin.Y+660)
  $low=[Math]::Min($red.r,$blue.r);$high=[Math]::Max($red.r,$blue.r)
  if($mid.r -le ($low+5) -or $mid.r -ge ($high-5)){throw "$theme hard edge was not diffused: $($mid|ConvertTo-Json -Compress)"}
  $report.colors[$theme].edge=$mid
  $report.checks+= "$theme material blurs a sharp color boundary rather than merely lowering opacity"
  # Keep z-order unchanged: a moving background must not freeze until focus
  # changes. The hard split moves 120 physical pixels to the right.
  [VibeGlassQA]::SetWindowPos($back,[IntPtr]::Zero,160,40,1600,1000,0x54)|Out-Null
  Start-Sleep -Milliseconds 350
  $moved=Read-Pixel $edge ($origin.Y+660)
  if(($moved.r-$mid.r) -lt 10){throw "$theme native background position remained stale"}
  $report.colors[$theme].moved=$moved
  $report.checks+= "$theme material follows movement of a background HWND without a focus change"
  [VibeGlassQA]::SetWindowPos($back,[IntPtr]::Zero,40,40,1600,1000,0x54)|Out-Null
 }
 for($i=0;$i -lt 8;$i++) {
  [VibeGlassQA]::ShowWindow($main,3)|Out-Null;Start-Sleep -Milliseconds 120
  [VibeGlassQA]::ShowWindow($main,9)|Out-Null;Start-Sleep -Milliseconds 120
  if(([VibeGlassQA]::GetWindowLongW($main,-16) -band 0x00c00000) -ne 0){throw "Native caption returned at cycle $i"}
 }
 $report.checks+='8 maximize/restore cycles preserve the custom native frame'
 if($windows.ContainsKey('VibeShell Glass QA - detached')) {
  $child=$windows['VibeShell Glass QA - detached']
  # Keep all three hosts in the same native band. Framework-managed window
  # flags may reset a raw topmost flag after resize. Verify the sampled HWND,
  # otherwise an obscured child could accidentally pass using its parent.
  [VibeGlassQA]::SetWindowPos($back,[IntPtr](-2),40,40,1600,1000,0x50)|Out-Null
  [VibeGlassQA]::SetWindowPos($main,[IntPtr](-2),100,90,900,780,0x50)|Out-Null
  [VibeGlassQA]::SetWindowPos($child,[IntPtr]::Zero,740,320,780,600,0x40)|Out-Null
  $one=0;[VibeGlassQA]::DwmSetWindowAttribute($child,20,[ref]$one,4)|Out-Null
  Set-Background red
  $sample=[VibeGlassQA+Point]::new();$sample.X=1100;$sample.Y=840
  if([VibeGlassQA]::GetAncestor([VibeGlassQA]::WindowFromPoint($sample),2) -ne $child){throw 'The detached sample is obscured; cannot claim a child material pass'}
  $red=Read-Pixel 1100 840
  Set-Background blue; $blue=Read-Pixel 1100 840
  if(($red.r-$blue.r) -lt 25 -or ($blue.b-$red.b) -lt 25){throw 'Detached material is opaque or recursively samples its own foreground'}
  for($i=0;$i -lt 12;$i++) {
   [VibeGlassQA]::SetWindowPos($child,[IntPtr]::Zero,(740+($i%3)*30),(320+($i%2)*30),780,600,0x54)|Out-Null
   Start-Sleep -Milliseconds 40
   if(([VibeGlassQA]::GetWindowLongW($child,-16) -band 0x00c00000) -ne 0){throw 'Detached native caption returned'}
  }
  [VibeGlassQA]::SetWindowPos($child,[IntPtr]::Zero,740,320,780,600,0x54)|Out-Null
  Set-Background red
  if([VibeGlassQA]::GetAncestor([VibeGlassQA]::WindowFromPoint($sample),2) -ne $child){throw 'The moved detached sample is obscured'}
  $after=Read-Pixel 1100 840
  if([Math]::Abs($after.r-$red.r) -gt 5 -or [Math]::Abs($after.b-$red.b) -gt 5){throw 'Detached backdrop drifted after overlapping movement'}
  $report.colors.detached=@{red=$red;blue=$blue;afterMovement=$after}
  $report.checks+='overlapping detached host tracks background colors before and after 12 native movements, without feedback drift'
 }
 New-Item -ItemType Directory -Force (Join-Path $PSScriptRoot '../test-results')|Out-Null
 $report|ConvertTo-Json -Depth 6|Set-Content (Join-Path $PSScriptRoot '../test-results/windows-native-glass.json')
 $report|ConvertTo-Json -Depth 6
} finally {
 & node $fixture background restore | Out-Null
 [VibeGlassQA]::SetThreadDpiAwarenessContext($previous)|Out-Null
}
