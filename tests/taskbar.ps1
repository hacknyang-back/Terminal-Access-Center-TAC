# TAC is pinned to a taskbar that runs, and is updated: does the taskbar show the new picture without a restart?
# The files alone do not tell (tests/icons.ps1 gave the new picture while the taskbar showed the old one), so this looks
# at the screen. Only on a machine that GitHub throws away: it changes policies and restarts Explorer.
#
#   powershell -File tests/taskbar.ps1 -Old v1.4.0\setup.exe -New new\setup.exe -Out pictures
param([string]$Old, [string]$New, [string]$Out)
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'Only on a machine of GitHub Actions.' }
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path

function Explorer {
  Stop-Process -Name explorer -Force -ErrorAction SilentlyContinue; Start-Sleep 5
  if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer }
  Start-Sleep 15
}
# how much of the bright ring around the new picture (#17cfe0) is on the taskbar. The old picture has none of it
function Ring($name) {
  $s = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $b = New-Object System.Drawing.Bitmap $s.Width, 48
  [System.Drawing.Graphics]::FromImage($b).CopyFromScreen(0, ($s.Height - 48), 0, 0, $b.Size)
  $b.Save("$Out\taskbar-$name.png")
  $n = 0
  for ($x = 0; $x -lt $b.Width; $x++) { for ($y = 0; $y -lt 48; $y++) { $c = $b.GetPixel($x, $y); if ([Math]::Abs($c.R - 0x17) + [Math]::Abs($c.G - 0xcf) + [Math]::Abs($c.B - 0xe0) -lt 40) { $n++ } } }
  [Console]::WriteLine("$name`: $n")
  $n
}

Start-Process -Wait $Old /S
# a real pin, the way an administrator does it: a program may not click "Pin to taskbar"
$pin = Join-Path $Out 'pin.xml'
@'
<?xml version="1.0" encoding="utf-8"?>
<LayoutModificationTemplate xmlns="http://schemas.microsoft.com/Start/2014/LayoutModification" xmlns:defaultlayout="http://schemas.microsoft.com/Start/2014/FullDefaultLayout" xmlns:start="http://schemas.microsoft.com/Start/2014/StartLayout" xmlns:taskbar="http://schemas.microsoft.com/Start/2014/TaskbarLayout" Version="1">
  <CustomTaskbarLayoutCollection PinListPlacement="Replace"><defaultlayout:TaskbarLayout><taskbar:TaskbarPinList>
    <taskbar:DesktopApp DesktopApplicationLinkPath="%APPDATA%\Microsoft\Windows\Start Menu\Programs\HackNyang TAC.lnk"/>
  </taskbar:TaskbarPinList></defaultlayout:TaskbarLayout></CustomTaskbarLayoutCollection>
</LayoutModificationTemplate>
'@ | Set-Content -Encoding utf8 $pin
foreach ($hive in 'HKCU', 'HKLM') {
  $k = "${hive}:\Software\Policies\Microsoft\Windows\Explorer"
  New-Item -Force $k | Out-Null
  Set-ItemProperty $k StartLayoutFile $pin -Type ExpandString
  Set-ItemProperty $k LockedStartLayout 1 -Type DWord
}
Explorer
$link = "$env:APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\HackNyang TAC.lnk"
if (-not (Test-Path $link)) { throw 'TAC is not on the taskbar: this would test nothing' }
$before = Ring 'old'
Start-Process -Wait $New /S
Start-Sleep 8
$after = Ring 'new'
Explorer
$later = Ring 'new-explorer-restarted'
Start-Process -Wait "$env:LOCALAPPDATA\HackNyang TAC\uninstall.exe" /S
Start-Sleep 10
if ($before -ne 0) { throw "the old picture was not there before the update ($before)" }
if ($after -lt 20 -or $later -lt 20) { throw "the taskbar still shows the old picture ($after, after a restart of Explorer $later)" }
'the taskbar shows the new picture'
exit 0
