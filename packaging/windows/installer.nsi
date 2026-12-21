Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "StrFunc.nsh"
${Using:StrFunc} StrStr

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef OUTFILE
  !define OUTFILE "dist\apatracode-setup.exe"
!endif
!ifndef BINDIR
  !define BINDIR "target\release"
!endif
!ifndef REPO
  !define REPO "."
!endif

!ifndef HWND_BROADCAST
  !define HWND_BROADCAST 0xffff
!endif
!ifndef WM_WININICHANGE
  !define WM_WININICHANGE 0x001A
!endif

Name "Apatracode ${VERSION}"
BrandingText "Apatracode ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Apatracode"
InstallDirRegKey HKCU "Software\Apatracode" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Apatracode" SecMain
  SetOutPath "$INSTDIR"
  File "${BINDIR}\apatra.exe"
  File "${REPO}\README.md"
  File "${REPO}\LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Add the install directory to the user PATH when it is missing.
  ReadRegStr $0 HKCU "Environment" "Path"
  ${If} $0 == ""
    StrCpy $0 "$INSTDIR"
  ${Else}
    ${StrStr} $1 $0 "$INSTDIR"
    ${If} $1 == 0
      StrCpy $0 "$0;$INSTDIR"
    ${EndIf}
  ${EndIf}
  WriteRegExpandStr HKCU "Environment" "Path" "$0"
  SendMessage ${HWND_BROADCAST} ${WM_WININICHANGE} 0 "STR:Environment" /TIMEOUT=5000

  WriteRegStr HKCU "Software\Apatracode" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode" "DisplayName" "Apatracode"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode" "Publisher" "Apatracode contributors"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode" "NoRepair" 1

  CreateDirectory "$SMPROGRAMS\Apatracode"
  CreateShortCut "$SMPROGRAMS\Apatracode\Apatracode.lnk" "$INSTDIR\apatra.exe"
  CreateShortCut "$SMPROGRAMS\Apatracode\Uninstall.lnk" "$INSTDIR\uninstall.exe"
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\apatra.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Apatracode\Apatracode.lnk"
  Delete "$SMPROGRAMS\Apatracode\Uninstall.lnk"
  RMDir "$SMPROGRAMS\Apatracode"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode"
  DeleteRegKey HKCU "Software\Apatracode"
SectionEnd
