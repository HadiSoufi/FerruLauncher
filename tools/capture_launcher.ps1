# Saves a PNG of the screen area under the launcher's visible window (plus a margin).
param([string]$OutFile)
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public class Win {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public struct RECT { public int Left, Top, Right, Bottom; }
}
'@
[void][Win]::SetProcessDPIAware()
$pids = @(Get-Process launcher -ErrorAction SilentlyContinue | ForEach-Object Id)
$script:found = $null
$callback = [Win+EnumProc]{
  param($h, $l)
  $procId = 0; [void][Win]::GetWindowThreadProcessId($h, [ref]$procId)
  $title = New-Object Text.StringBuilder 64; [void][Win]::GetWindowText($h, $title, 64)
  if ($pids -contains $procId -and [Win]::IsWindowVisible($h) -and $title.ToString() -eq 'FerruLauncher') {
    $r = New-Object Win+RECT; [void][Win]::GetWindowRect($h, [ref]$r); $script:found = $r
  }
  $true
}
[void][Win]::EnumWindows($callback, [IntPtr]::Zero)
if (-not $script:found) { 'launcher window is not visible'; exit 1 }
$r = $script:found; $margin = 40
$x = $r.Left - $margin; $y = $r.Top - $margin
$w = ($r.Right - $r.Left) + 2 * $margin; $h = ($r.Bottom - $r.Top) + 2 * $margin
$bmp = New-Object Drawing.Bitmap $w, $h
$g = [Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($x, $y, 0, 0, $bmp.Size)
$bmp.Save($OutFile, [Drawing.Imaging.ImageFormat]::Png)
"captured window at $($r.Left),$($r.Top) size $($r.Right - $r.Left)x$($r.Bottom - $r.Top) to $OutFile"
