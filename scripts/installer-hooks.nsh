!macro NSIS_HOOK_POSTUNINSTALL
  ; Keep updates and other copies (including a portable light-rocket) intact.
  ${If} $UpdateMode <> 1
    Push $0
    ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Rill Desktop"
    StrCmp $0 '"$INSTDIR\${MAINBINARYNAME}.exe" --startup' 0 +2
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Rill Desktop"
    Pop $0
    ClearErrors
  ${EndIf}
!macroend
