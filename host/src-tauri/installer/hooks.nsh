; Secpar Host installer hooks (Tauri NSIS). The installer runs elevated (perMachine), or as
; SYSTEM with /S when the service installs an update.
; Side-by-side install: no shared drivers or legacy applications are modified.

!define PCR_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define PCR_FW_RULE "Secpar Host"
!define PCR_SVC "Secpar"
Var SecparStartAfterClose

!include "${__FILEDIR__}\icon-resource.nsh"

; Explicit icon paths avoid cached legacy executable icons. Preserve the user's
; choice not to have a desktop shortcut: repair it only when it exists.
!macro SecparSetShortcutIcon shortcut
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  ${If} $0 P<> 0
    ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1)'
    ${If} $1 P<> 0
      ${IPersistFile::Load} $1 '("${shortcut}", ${STGM_READWRITE})'
      ${IShellLink::SetIconLocation} $0 '(w "$INSTDIR\${SECPAR_ICON_FILE}", i 0)'
      ${IPersistFile::Save} $1 '("${shortcut}",1)'
      ${IUnknown::Release} $1 ""
    ${EndIf}
    ${IUnknown::Release} $0 ""
  ${EndIf}
!macroend

Function SecparRepairShortcuts
  IfFileExists "$INSTDIR\${SECPAR_ICON_FILE}" 0 secpar_icons_done
  IfFileExists "$SMPROGRAMS\Secpar.lnk" 0 secpar_icons_desktop
    !insertmacro SecparSetShortcutIcon "$SMPROGRAMS\Secpar.lnk"
  secpar_icons_desktop:
  IfFileExists "$DESKTOP\Secpar.lnk" 0 secpar_icons_notify
    !insertmacro SecparSetShortcutIcon "$DESKTOP\Secpar.lnk"
  secpar_icons_notify:
    System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  secpar_icons_done:
FunctionEnd

Function SecparStartService
  nsExec::Exec 'sc.exe start "${PCR_SVC}"'
FunctionEnd

; The interactive finish page may create its desktop link after POSTINSTALL.
Function .onGUIEnd
  Call SecparRepairShortcuts
  ${If} $SecparStartAfterClose == 1
    Call SecparStartService
  ${EndIf}
FunctionEnd

; Stop the service (it ends its server) and the tray before the files are replaced. Runs before
; Tauri's own "app is running" check, so that check finds nothing to kill.
!macro NSIS_HOOK_PREINSTALL
  !if "${PRODUCTNAME}" == "Secpar"
    ; Reuse the previous Secpar Host location; its data/service identity is retained.
    ReadRegStr $0 HKLM "Software\modnite\Secpar Host" ""
    ${If} $0 != ""
    ${AndIf} ${FileExists} "$0\secpar-desktop.exe"
      StrCpy $INSTDIR $0
      SetOutPath $INSTDIR
    ${ElseIf} $0 != ""
    ${AndIf} ${FileExists} "$0\secpar-host.exe"
      StrCpy $INSTDIR $0
      SetOutPath $INSTDIR
    ${EndIf}
  !endif
  nsExec::Exec 'sc.exe stop "${PCR_SVC}"'
  ; up to ~10 s for the service to reach STOPPED (skipped when it isn't installed yet)
  StrCpy $1 0
  pcr_wait_stop:
    nsExec::Exec 'cmd.exe /c sc.exe query "${PCR_SVC}" | findstr /c:"RUNNING" /c:"PENDING"'
    Pop $0
    ${If} $0 == 0
    ${AndIf} $1 < 20
      IntOp $1 $1 + 1
      Sleep 500
      Goto pcr_wait_stop
    ${EndIf}
  pcr_stopped:
  ; Stop current host roles and executables from earlier installations.
  nsExec::Exec 'taskkill.exe /F /IM secpar-desktop.exe'
  nsExec::Exec 'taskkill.exe /F /IM secpar-host-worker.exe'
  nsExec::Exec 'taskkill.exe /F /IM secpar-host-service.exe'
  nsExec::Exec 'taskkill.exe /F /IM secpar-host.exe'
  ; 2.x: the elevated start task and the per-user autostart are replaced by the service
  nsExec::Exec 'schtasks.exe /Delete /TN "Secpar" /F'
  DeleteRegValue HKCU "${PCR_RUN_KEY}" "Secpar"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !if "${PRODUCTNAME}" == "Secpar"
    ; The replacement is installed before removing the superseded app listing.
    DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Secpar Host"
    DeleteRegKey HKLM "Software\modnite\Secpar Host"
    Delete "$DESKTOP\Secpar Host.lnk"
    Delete "$SMPROGRAMS\Secpar Host.lnk"
  !endif
  ; Reuse an existing gamepad driver. Side-by-side setup never installs shared drivers.

  ; Phones reach the agent on TCP 48999, or 48997 from outside this network (TLS, token-authenticated) and stream over UDP (48998 when free).
  nsExec::Exec 'netsh advfirewall firewall delete rule name="${PCR_FW_RULE}"'
  !if "${PRODUCTNAME}" == "Secpar"
    StrCpy $2 "secpar-host-worker.exe"
  !else
    StrCpy $2 "secpar-desktop.exe"
  !endif
  nsExec::Exec 'netsh advfirewall firewall add rule name="${PCR_FW_RULE}" dir=in action=allow protocol=TCP localport=48997,48999 program="$INSTDIR\$2" profile=any'
  nsExec::Exec 'netsh advfirewall firewall add rule name="${PCR_FW_RULE}" dir=in action=allow protocol=UDP program="$INSTDIR\$2" profile=any'

  ; The service: starts at boot (before sign-in), restarts after a crash.
  DetailPrint "Registering the Secpar service…"
  nsExec::Exec 'sc.exe query "${PCR_SVC}"'
  Pop $0
  ${If} $0 == 0
    !if "${PRODUCTNAME}" == "Secpar"
      nsExec::Exec 'sc.exe config "${PCR_SVC}" binPath= "\"$INSTDIR\secpar-host-service.exe\"" start= auto obj= LocalSystem'
    !else
      nsExec::Exec 'sc.exe config "${PCR_SVC}" binPath= "\"$INSTDIR\secpar-desktop.exe\" --service" start= auto obj= LocalSystem'
    !endif
  ${Else}
    !if "${PRODUCTNAME}" == "Secpar"
      nsExec::Exec 'sc.exe create "${PCR_SVC}" binPath= "\"$INSTDIR\secpar-host-service.exe\"" start= auto obj= LocalSystem DisplayName= "Secpar"'
    !else
      nsExec::Exec 'sc.exe create "${PCR_SVC}" binPath= "\"$INSTDIR\secpar-desktop.exe\" --service" start= auto obj= LocalSystem DisplayName= "Secpar"'
    !endif
  ${EndIf}
  nsExec::Exec 'sc.exe description "${PCR_SVC}" "Lets your paired devices see and control this computer, including the sign-in screen."'
  ; Signed-in users may start and stop it, so the tray can Quit and Restart Secpar as one program.
  nsExec::Exec 'sc.exe sdset "${PCR_SVC}" "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;LCRPWP;;;IU)(A;;CCLCSWLOCRRC;;;SU)"'
  nsExec::Exec 'sc.exe failure "${PCR_SVC}" reset= 86400 actions= restart/5000/restart/5000/restart/30000'

  ; Only Secpar is started. Other remote desktop apps, power and adapter settings are not changed.
  ; the superseded second executable
  Delete "$INSTDIR\secpar-host.exe"
  ; Folders older versions installed and nothing uses now: the Qt stream component and the
  ; earlier stream engine, with the copy the host made of it.
  RMDir /r "$INSTDIR\stream"
  RMDir /r "$INSTDIR\engine"
  RMDir /r "$%PROGRAMDATA%\Secpar\engine"
  Call SecparRepairShortcuts
  ; A GUI setup leaves launch to Finish. If the user declines the UI, start the
  ; service after its window closes. Silent setup has no .onGUIEnd callback.
  ${If} ${Silent}
    Call SecparStartService
  ${Else}
    StrCpy $SecparStartAfterClose 1
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'sc.exe stop "${PCR_SVC}"'
  Sleep 2000
  !if "${PRODUCTNAME}" == "Secpar"
    nsExec::Exec 'taskkill.exe /F /IM secpar-desktop.exe'
  !endif
  nsExec::Exec 'sc.exe delete "${PCR_SVC}"'
  nsExec::Exec 'taskkill.exe /F /IM secpar-host-worker.exe'
  nsExec::Exec 'taskkill.exe /F /IM secpar-host-service.exe'
  nsExec::Exec 'taskkill.exe /F /IM secpar-host.exe'
  nsExec::Exec 'netsh advfirewall firewall delete rule name="${PCR_FW_RULE}"'
  nsExec::Exec 'schtasks.exe /Delete /TN "Secpar" /F'
  DeleteRegValue HKCU "${PCR_RUN_KEY}" "Secpar"
  DeleteRegKey HKCU "Software\Classes\*\shell\Secpar.Send"
  ; The virtual controller driver, only when Secpar installed it (not a separate usbip-win2).
  ReadRegDWORD $0 HKLM "SOFTWARE\Secpar" "ControllerDriver"
  ${If} $0 == 1
    nsExec::Exec 'pnputil.exe /remove-device /deviceid "ROOT\USBIP_WIN2\UDE"'
    DeleteRegValue HKLM "SOFTWARE\Secpar" "ControllerDriver"
  ${EndIf}
!macroend
