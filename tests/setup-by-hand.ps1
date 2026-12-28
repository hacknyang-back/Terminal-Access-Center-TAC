# Clicks through the pages of an installer like a person who takes every default: Next, Install, Finish.
param([string]$Setup)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public static class Pages {
  delegate bool Each(IntPtr h, IntPtr l);
  [DllImport("user32")] static extern bool EnumWindows(Each f, IntPtr l);
  [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32")] static extern bool IsWindowEnabled(IntPtr h);
  [DllImport("user32")] static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  public static string Next(int id) {
    string clicked = "";
    EnumWindows((h, l) => {
      uint pid; GetWindowThreadProcessId(h, out pid);
      var b = GetDlgItem(h, 1);
      if (pid != id || !IsWindowVisible(h) || b == IntPtr.Zero || !IsWindowEnabled(b)) return true;
      var s = new StringBuilder(100); GetWindowText(b, s, 100); clicked = s.ToString();
      PostMessage(b, 0xF5, IntPtr.Zero, IntPtr.Zero);
      return false;
    }, IntPtr.Zero);
    return clicked;
  }
}
'@
$p = Start-Process $Setup -PassThru
for ($i = 0; -not $p.HasExited; $i++) {
  if ($i -gt 120) { throw 'the installer does not end' }
  Start-Sleep 1
  $b = [Pages]::Next($p.Id)
  if ($b) { "clicked: $b" }
}
Start-Sleep 5
taskkill /T /F /IM tac.exe # the last page starts it
Start-Sleep 2
exit 0
