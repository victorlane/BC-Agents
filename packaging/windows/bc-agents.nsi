; BC Agents (native app) installer for Windows. Built by scripts/package-native-windows.sh:
;   makensis /DVERSION=0.4.16 /DSRC=<folder with bc-agents.exe and bca.exe> /DOUT=<setup.exe> bc-agents.nsi
;
; Per-user install into %LOCALAPPDATA%\BC Agents (no admin prompt), the same folder and uninstall entry the Tauri
; app used, so installing this replaces it in Start and in Settings → Apps. `bca` prefers bc-agents.exe there.
;
; Update mode (the in-app updater, bca_app_core::update::install):  setup.exe /S /UPDATE /PID=<app pid>
;   waits for that process to end, installs silently, then starts the app again.
; Files in use (a running bca.exe or app) are renamed aside first: Windows allows renaming a running executable.

Unicode true
ManifestDPIAware true
SetCompressor /SOLID lzma
RequestExecutionLevel user

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!ifndef VERSION
  !error "pass /DVERSION=x.y.z"
!endif
!ifndef SRC
  !error "pass /DSRC=<folder with bc-agents.exe and bca.exe>"
!endif
!ifndef OUT
  !define OUT "BC-Agents_${VERSION}_x64-setup.exe"
!endif

!define NAME "BC Agents"
!define EXE "bc-agents.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\BC Agents"
!define ICON "${SRC}\icon.ico"

Name "${NAME}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\${NAME}"
BrandingText "BmLabs · Brinkhorst Consulting"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${NAME}"
VIAddVersionKey "FileDescription" "${NAME} Setup"
VIAddVersionKey "CompanyName" "BmLabs"
VIAddVersionKey "LegalCopyright" "MIT"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Open BC Agents"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Var Update

; Put a file in place even while the old one runs: move the old one aside, then copy.
!macro ReplaceFrom FROM NAME
  Delete "$OUTDIR\${NAME}.old"
  ${If} ${FileExists} "$OUTDIR\${NAME}"
    Rename "$OUTDIR\${NAME}" "$OUTDIR\${NAME}.old"
  ${EndIf}
  File "${FROM}\${NAME}"
!macroend
!macro Replace NAME
  !insertmacro ReplaceFrom "${SRC}" "${NAME}"
!macroend

Function .onInit
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  ${IfNot} ${Errors}
    StrCpy $Update 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/PID=" $R1
  ${IfNot} ${Errors}
    ; SYNCHRONIZE; wait up to 30 s for the app that started this update to quit.
    System::Call 'kernel32::OpenProcess(i 0x00100000, i 0, i $R1) p .r2'
    ${If} $2 P<> 0
      System::Call 'kernel32::WaitForSingleObject(p r2, i 30000)'
      System::Call 'kernel32::CloseHandle(p r2)'
    ${EndIf}
  ${EndIf}
FunctionEnd

Section "Install"
  SetOutPath "$INSTDIR"
  !insertmacro Replace "${EXE}"
  File "${SRC}\icon.ico"
  SetOutPath "$INSTDIR\bin"
  !insertmacro Replace "bca.exe"
  ; The remote gateway (Machines, phone access): <install dir>\remote\bca-remote.exe and its web pages beside it,
  ; where bca_app_core::remote::runtime and `bca remote` look. The old pages go, so none outlive their gateway.
  SetOutPath "$INSTDIR\remote"
  ; A running gateway would keep serving the old build after its file is replaced: stop it here and start the new
  ; one below, so tailnet access stays up even while the app is closed. Sessions keep running.
  StrCpy $R9 0
  IfFileExists "$INSTDIR\remote\bca-remote.exe" 0 +6
    nsExec::Exec '"$INSTDIR\remote\bca-remote.exe" status'
    Pop $0
    StrCmp $0 0 0 +3
      StrCpy $R9 1
      nsExec::Exec '"$INSTDIR\remote\bca-remote.exe" stop'
  !insertmacro ReplaceFrom "${SRC}\remote" "bca-remote.exe"
  RMDir /r "$INSTDIR\remote\web"
  SetOutPath "$INSTDIR\remote\web"
  File /r "${SRC}\remote\web\*.*"
  SetOutPath "$INSTDIR"
  ${If} $R9 == 1
    nsExec::Exec '"$INSTDIR\remote\bca-remote.exe" start --web-root "$INSTDIR\remote\web"'
    Pop $0
  ${EndIf}

  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\icon.ico" 0 SW_SHOWNORMAL "" "BC Agents"

  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "BmLabs"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" '"$INSTDIR\icon.ico"'
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" '"$INSTDIR"'
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" $0

  ; `bca` in new terminals: <install dir>\bin on the user's PATH, once. Never read or write PATH with NSIS
  ; strings: they stop at 1024 characters, and a longer PATH would come back empty and be overwritten.
  InitPluginsDir
  File "/oname=$PLUGINSDIR\userpath.ps1" "userpath.ps1"
  nsExec::Exec '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\userpath.ps1" -Add "$INSTDIR\bin"'
  Pop $0
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=500

  ${If} $Update == 1
    Exec '"$INSTDIR\${EXE}"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  ; Agents keep running in psmux; only the app and its CLI go.
  Delete "$SMPROGRAMS\${NAME}.lnk"
  DeleteRegKey HKCU "${UNINST_KEY}"
  ; The notification app id the app registers for itself (bca::platform::register_app_id).
  DeleteRegKey HKCU "Software\Classes\AppUserModelId\eu.bmlabs.bcagents"
  ; The lid-mode recovery task, if lid mode was on (bca_app_core::lid, Windows).
  nsExec::Exec 'schtasks.exe /Delete /TN "BC Agents lid recovery" /F'
  Pop $0
  InitPluginsDir
  File "/oname=$PLUGINSDIR\userpath.ps1" "userpath.ps1"
  nsExec::Exec '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\userpath.ps1" -Remove "$INSTDIR\bin"'
  Pop $0
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=500
  RMDir /r /REBOOTOK "$INSTDIR"
SectionEnd
