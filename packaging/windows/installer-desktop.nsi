Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef OUTFILE
  !define OUTFILE "dist\apatracode-desktop-setup.exe"
!endif
!ifndef BINDIR
  !define BINDIR "target\release"
!endif
!ifndef REPO
  !define REPO "."
!endif

Name "Apatracode Desktop ${VERSION}"
BrandingText "Apatracode Desktop ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Apatracode Desktop"
InstallDirRegKey HKCU "Software\Apatracode Desktop" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Apatracode Desktop" SecMain
  SetOutPath "$INSTDIR"
  File "${BINDIR}\apatra-desktop.exe"
  File "${REPO}\README.md"
  File "${REPO}\LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "Software\Apatracode Desktop" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode Desktop" "DisplayName" "Apatracode Desktop"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode Desktop" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode Desktop" "Publisher" "Apatracode contributors"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode Desktop" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode Desktop" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode Desktop" "NoRepair" 1

  CreateDirectory "$SMPROGRAMS\Apatracode Desktop"
  CreateShortCut "$SMPROGRAMS\Apatracode Desktop\Apatracode Desktop.lnk" "$INSTDIR\apatra-desktop.exe"
  CreateShortCut "$SMPROGRAMS\Apatracode Desktop\Uninstall.lnk" "$INSTDIR\uninstall.exe"
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\apatra-desktop.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Apatracode Desktop\Apatracode Desktop.lnk"
  Delete "$SMPROGRAMS\Apatracode Desktop\Uninstall.lnk"
  RMDir "$SMPROGRAMS\Apatracode Desktop"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Apatracode Desktop"
  DeleteRegKey HKCU "Software\Apatracode Desktop"
SectionEnd
