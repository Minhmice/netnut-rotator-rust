!macro NSIS_HOOK_PREINSTALL
  ; Tauri's per-user default and old default overlap the application's data.
  ${If} $CmdLineInstallDir == ""
  ${AndIf} $INSTDIR == "$LOCALAPPDATA\Netnut Rotator"
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\Netnut Rotator"
  ${EndIf}
  GetFullPathName $0 "$INSTDIR"
  GetFullPathName $1 "$LOCALAPPDATA\Netnut Rotator"
  ${StrCase} $0 $0 "L"
  ${StrCase} $1 $1 "L"
  StrCpy $2 "$0\"
  StrCpy $3 "$1\"
  StrLen $4 $2
  StrLen $5 $3
  StrCpy $6 $3 $4
  StrCpy $7 $2 $5
  ${If} $6 == $2
  ${OrIf} $7 == $3
    MessageBox MB_ICONSTOP "The installation directory must not overlap Netnut Rotator's data directory."
    SetErrorLevel 1
    Abort
  ${EndIf}
  ; The template set the output directory before this hook changed INSTDIR.
  SetOutPath "$INSTDIR"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  SetRegView 64
  WriteRegStr HKCU "Software\Netnut Rotator\Updater" "InstallDir" "$INSTDIR"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  SetRegView 64
  DeleteRegKey HKCU "Software\Netnut Rotator\Updater"
!macroend
