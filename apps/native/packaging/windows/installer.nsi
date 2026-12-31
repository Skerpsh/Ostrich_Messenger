; The Windows installer (NSIS 3), per user and without questions, like the
; Electron app's (electron-builder, oneClick, perMachine false). It installs
; over that app: the same folder (where its installer wrote it down, read
; below; %LOCALAPPDATA%\Programs\Ostrich on a new install), program
; name (Ostrich.exe), shortcuts, uninstall entry and ostrich:// handler, so
; pinned shortcuts keep working. The Electron app's data in %APPDATA%\Ostrich
; is left for the new app to move in from (src/legacy.rs).
;
;   makensis /DVERSION=1.6.0 /DPROGRAM=path\to\ostrich-desktop.exe \
;            /DOUTFILE=path\to\Ostrich-Windows-Setup-1.6.0.exe installer.nsi
;
; The Electron app's updater runs it with /S --updated, and --force-run
; to start the app afterwards; so does the new app (src/update.rs).

Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "FileFunc.nsh"
!include "LogicLib.nsh"

!ifndef VERSION
  !error "VERSION is not set"
!endif
!ifndef PROGRAM
  !error "PROGRAM is not set"
!endif
!ifndef OUTFILE
  !define OUTFILE "Ostrich-Windows-Setup-${VERSION}.exe"
!endif

; electron-builder's GUID for the app id com.ostrich.messenger (UUID v5 in
; its namespace 50e065bc-3134-11e6-9bab-38c9862bdaf3): the registry keys the
; Electron app's installer wrote, taken over here.
!define APP_GUID "428914a3-43b0-58b2-9d5a-0b4ed496ffdc"
!define INSTALL_KEY "Software\${APP_GUID}"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_GUID}"
!define EXE "Ostrich.exe"
!define UNINSTALLER "Uninstall Ostrich.exe"

Name "Ostrich"
BrandingText "Ostrich ${VERSION}"
OutFile "${OUTFILE}"
Icon "..\..\crates\ostrich-desktop\assets\icon.ico"
UninstallIcon "..\..\crates\ostrich-desktop\assets\icon.ico"
InstallDir "$LOCALAPPDATA\Programs\Ostrich"
InstallDirRegKey HKCU "${INSTALL_KEY}" "InstallLocation"
ShowInstDetails nevershow
ShowUninstDetails nevershow
AutoCloseWindow true

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Ostrich"
VIAddVersionKey "FileDescription" "Ostrich installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "CompanyName" "Ostrich"
VIAddVersionKey "LegalCopyright" "MIT licence"

Page instfiles
UninstPage instfiles

Var updated
Var forceRun

Function .onInit
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "--updated" $1
  ${IfNot} ${Errors}
    StrCpy $updated "1"
  ${EndIf}
  ClearErrors
  ${GetOptions} $0 "--force-run" $1
  ${IfNot} ${Errors}
    StrCpy $forceRun "1"
  ${EndIf}
FunctionEnd

; The running app (the one that started this update) has to be gone before
; its file can be replaced: wait for it, then end it.
!macro WaitForApp
  StrCpy $R0 0
  ${Do}
    ${IfNot} ${FileExists} "$INSTDIR\${EXE}"
      ${Break}
    ${EndIf}
    ; A running program cannot be opened for writing.
    ClearErrors
    FileOpen $R1 "$INSTDIR\${EXE}" a
    ${IfNot} ${Errors}
      FileClose $R1
      ${Break}
    ${EndIf}
    IntOp $R0 $R0 + 1
    ${If} $R0 = 20
      nsExec::Exec 'taskkill /f /im "${EXE}"'
      Pop $R1
    ${EndIf}
    ${If} $R0 > 40
      ${Break}
    ${EndIf}
    Sleep 250
  ${Loop}
!macroend

Section "Install"
  SetShellVarContext current
  !insertmacro WaitForApp

  ; The Electron app's files: everything in its folder is the program (its
  ; data is in %APPDATA%\Ostrich, not here).
  ${If} ${FileExists} "$INSTDIR\resources\app.asar"
    RMDir /r "$INSTDIR\resources"
    RMDir /r "$INSTDIR\locales"
    Delete "$INSTDIR\*.dll"
    Delete "$INSTDIR\*.pak"
    Delete "$INSTDIR\*.bin"
    Delete "$INSTDIR\*.dat"
    Delete "$INSTDIR\*.json"
    Delete "$INSTDIR\LICENSE*"
    Delete "$INSTDIR\${EXE}"
  ${EndIf}

  SetOutPath "$INSTDIR"
  File "/oname=${EXE}" "${PROGRAM}"
  ; Tells the app that this installer updates it (src/update.rs).
  FileOpen $0 "$INSTDIR\package-type" w
  FileWrite $0 "windows"
  FileClose $0
  WriteUninstaller "$INSTDIR\${UNINSTALLER}"

  WriteRegStr HKCU "${INSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${INSTALL_KEY}" "KeepShortcuts" "true"
  WriteRegStr HKCU "${INSTALL_KEY}" "ShortcutName" "Ostrich"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Ostrich ${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${EXE},0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Ostrich"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://ostrich-messenger.online"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\${UNINSTALLER}" /currentuser'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\${UNINSTALLER}" /currentuser /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0

  ; ostrich:// links, as the Electron app registered them at each start.
  WriteRegStr HKCU "Software\Classes\ostrich" "" "URL:Ostrich"
  WriteRegStr HKCU "Software\Classes\ostrich" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\ostrich\DefaultIcon" "" "$INSTDIR\${EXE},0"
  WriteRegStr HKCU "Software\Classes\ostrich\shell\open\command" "" '"$INSTDIR\${EXE}" "%1"'

  ; Shortcuts: made on a first install; an update keeps the person's own
  ; (they point to the same program), and only puts back a missing Start
  ; menu one.
  ${If} $updated != "1"
  ${OrIfNot} ${FileExists} "$SMPROGRAMS\Ostrich.lnk"
    CreateShortCut "$SMPROGRAMS\Ostrich.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\${EXE}" 0
  ${EndIf}
  ${If} $updated != "1"
    CreateShortCut "$DESKTOP\Ostrich.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\${EXE}" 0
  ${EndIf}

  ; A manual install opens the app; a silent update only when asked.
  ${If} $forceRun == "1"
  ${OrIfNot} ${Silent}
    Exec '"$INSTDIR\${EXE}"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  nsExec::Exec 'taskkill /f /im "${EXE}"'
  Pop $0
  Sleep 500
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\package-type"
  Delete "$INSTDIR\${UNINSTALLER}"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Ostrich.lnk"
  Delete "$DESKTOP\Ostrich.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${INSTALL_KEY}"
  DeleteRegKey HKCU "Software\Classes\ostrich"
  ; The account's data stays (as with the Electron app): "Wipe this
  ; device" in the app removes it.
SectionEnd
