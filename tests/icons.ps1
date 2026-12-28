# What Windows shows for tac.exe and for each of its shortcuts: one line of JSON for each, and the picture as a file.
# Every call has to be a new process: a process keeps the pictures that it has seen.
#
#   powershell -File tests/icons.ps1 -Out pictures\before
#
# `shown` is what the shell gives (SHGetFileInfo: Explorer and the taskbar ask the same cache). `inside` is the picture
# that really is in the file the shortcut takes its icon from. When they differ, Windows shows an old one.
param([string]$Out)
$ErrorActionPreference = 'Stop'
Add-Type -ReferencedAssemblies System.Drawing @'
using System; using System.Drawing; using System.Drawing.Imaging; using System.Runtime.InteropServices; using System.Security.Cryptography;
public static class Icons {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct Info { public IntPtr icon; public int index; public uint attr; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string name; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 80)] public string type; }
  [DllImport("shell32", CharSet = CharSet.Unicode)] static extern IntPtr SHGetFileInfo(string path, uint attr, ref Info i, uint size, uint flags);
  [DllImport("user32", CharSet = CharSet.Unicode)] static extern uint PrivateExtractIcons(string file, int index, int w, int h, IntPtr[] icons, IntPtr ids, uint n, uint flags);
  static string Save(IntPtr icon, string file) {
    if (icon == IntPtr.Zero) return "none";
    using (var i = Icon.FromHandle(icon)) using (var b = i.ToBitmap()) {
      b.Save(file, ImageFormat.Png);
      var bytes = new byte[b.Width * b.Height * 4]; int n = 0;
      for (int y = 0; y < b.Height; y++) for (int x = 0; x < b.Width; x++) { var c = b.GetPixel(x, y); if (c.A > 0) { bytes[n] = c.B; bytes[n + 1] = c.G; bytes[n + 2] = c.R; bytes[n + 3] = c.A; } n += 4; }
      using (var h = SHA256.Create()) return BitConverter.ToString(h.ComputeHash(bytes)).Replace("-", "").Substring(0, 12);
    }
  }
  public static string Shown(string path, bool small, string file) { var i = new Info(); SHGetFileInfo(path, 0, ref i, (uint)Marshal.SizeOf(i), 0x100u | (small ? 1u : 0u)); return Save(i.icon, file); }
  public static string Inside(string path, int index, int size, string file) { var a = new IntPtr[1]; PrivateExtractIcons(path, index, size, size, a, IntPtr.Zero, 1, 0); return Save(a[0], file); }
}
'@
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$exe = "$env:LOCALAPPDATA\HackNyang TAC\tac.exe"
$shell = New-Object -ComObject WScript.Shell
$places = [ordered]@{
  exe     = $exe
  start   = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\HackNyang TAC.lnk"
  desktop = "$([Environment]::GetFolderPath('Desktop'))\HackNyang TAC.lnk"
}
Get-ChildItem "$env:APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\*.lnk" -ErrorAction SilentlyContinue | ForEach-Object { $places["pinned $($_.BaseName)"] = $_.FullName }
foreach ($k in $places.Keys) {
  $p = $places[$k]
  if (-not (Test-Path $p)) { continue }
  $r = [ordered]@{ what = $k }
  $from = $p; $index = 0
  if ($p -like '*.lnk') {
    $l = $shell.CreateShortcut($p)
    $r.target = $l.TargetPath; $r.arguments = $l.Arguments; $r.icon = $l.IconLocation
    $folder = (New-Object -ComObject Shell.Application).Namespace((Split-Path $p))
    $r.appId = "$($folder.ParseName((Split-Path $p -Leaf)).ExtendedProperty('System.AppUserModel.ID'))"
    $from, $index = $l.IconLocation -split ',(?=-?\d+$)'
    if (-not $from) { $from = $l.TargetPath }
    $from = [Environment]::ExpandEnvironmentVariables($from)
  }
  foreach ($s in 16, 32) {
    $r["shown$s"] = [Icons]::Shown($p, $s -eq 16, "$Out\$k-shown$s.png")
    $r["inside$s"] = [Icons]::Inside($from, [int]$index, $s, "$Out\$k-inside$s.png")
  }
  [Console]::WriteLine(($r | ConvertTo-Json -Compress))
}
