; What our installer does on top of Tauri's (bundle.windows.nsis.installerHooks). See docs/DECISIONS.md D57.
;
; A running taskbar keeps the picture of a pinned program after an update, even when tac.exe holds a new one. It only
; looks again when the shortcuts name another file for their icon. So the icon is in a file of its own (tac-2.ico, see
; `resources` in tauri.conf.json), and when the picture changes, the file gets a new name: tac-3.ico.
; Both have to name it, the shortcut of the Start menu and the pinned one: one alone changed nothing. And the pinned one
; has to change a few seconds after the installation: right after it, about every second taskbar kept the old picture.

Var TacShortcut
Var TacPins
Var TacFind
Var TacName
Var TacWait

; The functions are here because the names of Tauri (PRODUCTNAME, IsShortcutTarget) are not known yet at the top
!macro NSIS_HOOK_PREFINISHPAGE
  ; The finish page makes the shortcut on the desktop anew, after everything else
  !undef MUI_FINISHPAGE_SHOWREADME_FUNCTION
  !define MUI_FINISHPAGE_SHOWREADME_FUNCTION TacDesktopShortcut

  ; $TacShortcut: only if it starts our tac.exe, and only the place of its icon. An icon that the user chose stays.
  ; Changes $0 to $4
  Function TacIcon
    !insertmacro IsShortcutTarget "$TacShortcut" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 <> 1
      Return
    ${EndIf}
    !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
    ${If} $0 P<> 0
      ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1)'
      ${If} $1 P<> 0
        ${IPersistFile::Load} $1 '("$TacShortcut", ${STGM_READWRITE}).r2'
        ${If} $2 = 0
          ${IShellLink::GetIconLocation} $0 '(.r2, ${MAX_PATH}, .r3)'
          StrLen $4 "$INSTDIR\"
          StrCpy $4 $2 $4
          ${If} $2 == ""
          ${OrIf} $4 == "$INSTDIR\"
          ${AndIf} $2 != "$INSTDIR\tac-2.ico"
            Sleep $TacWait
            StrCpy $TacWait 0 ; once is enough, and never when there is nothing to change
            ${IShellLink::SetIconLocation} $0 '("$INSTDIR\tac-2.ico", 0)'
            ${IPersistFile::Save} $1 '("$TacShortcut",1)'
          ${EndIf}
        ${EndIf}
        ${IUnknown::Release} $1 ""
      ${EndIf}
      ${IUnknown::Release} $0 ""
    ${EndIf}
    System::Call 'shell32::SHChangeNotify(i 0x2000, i 0x1005, w "$TacShortcut", p 0)' ; SHCNE_UPDATEITEM, SHCNF_PATHW | SHCNF_FLUSH
  FunctionEnd

  Function TacDesktopShortcut
    Call CreateOrUpdateDesktopShortcut
    StrCpy $TacWait 0
    StrCpy $TacShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
    Call TacIcon
  FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  StrCpy $TacWait 0
  StrCpy $TacShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
  Call TacIcon
  StrCpy $TacShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  Call TacIcon
  StrCpy $TacWait 5000
  StrCpy $TacPins "$APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"
  FindFirst $TacFind $TacName "$TacPins\*.lnk"
  ${DoWhile} $TacName != ""
    StrCpy $TacShortcut "$TacPins\$TacName"
    Call TacIcon
    FindNext $TacFind $TacName
  ${Loop}
  FindClose $TacFind
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)' ; SHCNE_ASSOCCHANGED, SHCNF_FLUSH
!macroend
