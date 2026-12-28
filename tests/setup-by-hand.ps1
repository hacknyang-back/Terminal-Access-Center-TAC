# Clicks through the pages of an installer like a person who takes every default: Next, Install, Finish. Also in the
# uninstaller of the old version, which the installer starts when it finds one.
param([string]$Setup)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public static class Pages {
  delegate bool Each(IntPtr h, IntPtr l);
  [DllImport("user32")] static extern bool EnumWindows(Each f, IntPtr l);
  [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32")] static extern bool IsWindowEnabled(IntPtr h);
  [DllImport("user32")] static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  public static string Next() {
    string clicked = "";
    EnumWindows((h, l) => {
      var t = new StringBuilder(100); GetWindowText(h, t, 100);
      var b = GetDlgItem(h, 1);
      if (!t.ToString().StartsWith("HackNyang TAC ") || !IsWindowVisible(h) || b == IntPtr.Zero || !IsWindowEnabled(b)) return true;
      var s = new StringBuilder(100); GetWindowText(b, s, 100); clicked = s.ToString();
      PostMessage(h, 0x111, (IntPtr)1, b); // WM_COMMAND: BM_CLICK did nothing on the last page, in v1.6.0 too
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
  $b = [Pages]::Next()
  if ($b) { "clicked: $b" }
}
Start-Sleep 5
taskkill /T /F /IM tac.exe # the last page starts it
Start-Sleep 2
exit 0
