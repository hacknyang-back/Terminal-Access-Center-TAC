# Puts the window of a program in front, as a click on it would, and says which program is in front afterwards.
#   powershell -File front.ps1 -Id 1234        -Id 0: only turns on the movement of windows (a Windows Server has it off)
param([int]$Id)
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Front {
  [DllImport("user32")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32")] public static extern bool AttachThreadInput(uint a, uint b, bool on);
  [DllImport("kernel32")] public static extern uint GetCurrentThreadId();
  [DllImport("user32")] public static extern bool SystemParametersInfo(uint what, uint n, IntPtr v, uint how);
}
'@
if ($Id -eq 0) { [void][Front]::SystemParametersInfo(0x1043, 0, [IntPtr]1, 3); return }
$window = (Get-Process -Id $Id).MainWindowHandle
$now = [uint32]0
for ($i = 0; $i -lt 10 -and $now -ne $Id; $i++) {
  [void][Front]::SystemParametersInfo(0x2001, 0, [IntPtr]0, 0)
  $thread = [Front]::GetWindowThreadProcessId([Front]::GetForegroundWindow(), [ref]$now)
  $me = [Front]::GetCurrentThreadId()
  [void][Front]::AttachThreadInput($me, $thread, $true)
  [void][Front]::SetForegroundWindow($window)
  [void][Front]::AttachThreadInput($me, $thread, $false)
  Start-Sleep -Milliseconds 300
  [void][Front]::GetWindowThreadProcessId([Front]::GetForegroundWindow(), [ref]$now)
}
[Console]::WriteLine($now)
