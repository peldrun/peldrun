; desktop/installer/online.nsi
; Lightweight online installer for PELDRUN.
; Downloads the runtime bundle from GitHub Releases and extracts it.
; UI: Modern UI 2 with a dark theme matching the launcher splash.

Unicode True

!include "MUI2.nsh"
!include "LogicLib.nsh"

; --- Application metadata -------------------------------------------------
!define APP_NAME        "PELDRUN"
!define APP_VERSION     "0.1.0"
!define LAUNCHER_EXE    "peldrun-launcher.exe"
!define RUNTIME_URL     "https://github.com/peldrun/peldrun/releases/download/v${APP_VERSION}/peldrun-runtime-${APP_VERSION}.zip"

; --- UI theme (colors follow the launcher palette: #1B1916 / #F7F5F2) ----
!define MUI_BGCOLOR     "1B1916"
!define MUI_TEXTCOLOR   "F7F5F2"
!define MUI_ICON        "icon.ico"
!define MUI_UNICON      "icon.ico"

; --- Header image (150x57) and welcome/finish bitmap (164x314) -----------
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "header.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP "welcome.bmp"

; --- Welcome page text ----------------------------------------------------
!define MUI_WELCOMEPAGE_TITLE "Welcome to PELDRUN"
!define MUI_WELCOMEPAGE_TEXT "This wizard will install PELDRUN on your computer.$\r$\n$\r$\nPELDRUN is a local desktop environment that bundles a Python backend and a Next.js frontend. The installer will download the runtime bundle from GitHub Releases and extract it into the destination folder.$\r$\n$\r$\nClick Next to continue."

; --- Finish page ----------------------------------------------------------
!define MUI_FINISHPAGE_TITLE "PELDRUN is installed"
!define MUI_FINISHPAGE_TEXT "PELDRUN has been installed successfully.$\r$\n$\r$\nClick Finish to launch the application."
!define MUI_FINISHPAGE_RUN "$INSTDIR\${LAUNCHER_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch PELDRUN now"

; --- Page order -----------------------------------------------------------
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

; --- Installer identity ---------------------------------------------------
Name "${APP_NAME} ${APP_VERSION}"
OutFile "PELDRUN-Setup-Online.exe"
InstallDir "$LOCALAPPDATA\${APP_NAME}"
RequestExecutionLevel user

; --- Install section ------------------------------------------------------
Section "Install"
    SetOutPath "$INSTDIR"

    ; Launcher executable embedded in the installer.
    File "${LAUNCHER_EXE}"

    ; Download the runtime bundle from GitHub Releases.
    DetailPrint "Downloading PELDRUN runtime..."
    NSISdl::download /TIMEOUT=30000 "${RUNTIME_URL}" "$TEMP\peldrun-runtime.zip"
    Pop $0
    ${If} $0 != "success"
        MessageBox MB_OK|MB_ICONSTOP "Download failed: $0"
        Abort
    ${EndIf}

    ; Extract the runtime bundle into the install directory.
    DetailPrint "Extracting runtime..."
    nsisunz::UnzipToLog "$TEMP\peldrun-runtime.zip" "$INSTDIR"
    Pop $0
    ${If} $0 != "success"
        MessageBox MB_OK|MB_ICONSTOP "Extraction failed: $0"
        Abort
    ${EndIf}

    Delete "$TEMP\peldrun-runtime.zip"

    ; Shortcuts.
    CreateShortCut "$SMPROGRAMS\${APP_NAME}.lnk" "$INSTDIR\${LAUNCHER_EXE}"
    CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${LAUNCHER_EXE}"

    WriteUninstaller "$INSTDIR\Uninstall.exe"
SectionEnd

; --- Uninstall section ----------------------------------------------------
Section "Uninstall"
    Delete "$INSTDIR\${LAUNCHER_EXE}"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir /r "$INSTDIR"
    Delete "$SMPROGRAMS\${APP_NAME}.lnk"
    Delete "$DESKTOP\${APP_NAME}.lnk"
SectionEnd
