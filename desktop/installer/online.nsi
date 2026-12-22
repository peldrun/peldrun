; desktop/installer/online.nsi
; Lightweight (online) installer for PELDRUN on Windows.
;
; The installer carries the launcher, backend, frontend and configuration.
; The large runtime layer (pinned Python, Node and Chromium) is downloaded from
; GitHub Releases at install time, verified against a SHA-256 digest that is
; baked in at build time, and only then extracted. A digest mismatch aborts the
; installation before anything is written to the install directory.
;
; Built by desktop/scripts/build-lite-installer.mjs, which passes these defines:
;   APP_VERSION      version from VERSION.json (e.g. 1.2.3 or 1.2.3-rc1)
;   APP_VERSION_NUM  numeric four-part version for the file properties
;   PAYLOAD_DIR      staged tree: launcher exe, icon.ico, resources/ (no env)
;   OUT_FILE         absolute path of the installer to produce
;   ENV_URL          https URL of the environment archive (.tar.gz)
;   ENV_FILE         archive file name
;   ENV_SHA256       expected lowercase SHA-256 of the archive
;   ENV_SIZE_MB      archive size in MiB (informational)
;   ENV_PYTHON_REL   python executable relative to resources\env (backslashes)
;   ENV_NODE_REL     node executable relative to resources\env (backslashes)
;
; Runtime requirements: Windows 10 1803 or later (curl.exe and tar.exe ship
; with the OS) and PowerShell (used only to compute the SHA-256 digest).

Unicode True
SetCompressor zlib

!include "MUI2.nsh"
!include "LogicLib.nsh"

; --- Build-time contract ---------------------------------------------------
!macro RequireDefine NAME
  !ifndef ${NAME}
    !error "Missing required define: ${NAME} (build with desktop/scripts/build-lite-installer.mjs)"
  !endif
!macroend
!insertmacro RequireDefine APP_VERSION
!insertmacro RequireDefine APP_VERSION_NUM
!insertmacro RequireDefine PAYLOAD_DIR
!insertmacro RequireDefine OUT_FILE
!insertmacro RequireDefine ENV_URL
!insertmacro RequireDefine ENV_FILE
!insertmacro RequireDefine ENV_SHA256
!insertmacro RequireDefine ENV_SIZE_MB
!insertmacro RequireDefine ENV_PYTHON_REL
!insertmacro RequireDefine ENV_NODE_REL
!insertmacro RequireDefine LICENSE_FILE

; --- Application metadata -------------------------------------------------
!define APP_NAME        "PELDRUN"
!define APP_PUBLISHER   "PELDRUN"
!define LAUNCHER_EXE    "peldrun-launcher.exe"
!define UNINST_KEY      "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_NAME}"

VIProductVersion "${APP_VERSION_NUM}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "FileDescription" "${APP_NAME} online installer"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "LegalCopyright" "Apache-2.0"

; --- UI theme (colors follow the launcher palette: #1B1916 / #F7F5F2) ----
!define MUI_BGCOLOR     "1B1916"
!define MUI_TEXTCOLOR   "F7F5F2"
!define MUI_ICON        "${PAYLOAD_DIR}\icon.ico"
!define MUI_UNICON      "${PAYLOAD_DIR}\icon.ico"
!define MUI_ABORTWARNING

; --- Header image (150x57) and welcome/finish bitmap (164x314) -----------
; Paths are relative to this script; makensis runs in the script directory.
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "header.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP "welcome.bmp"

; --- Welcome page text ----------------------------------------------------
!define MUI_WELCOMEPAGE_TITLE "Welcome to PELDRUN"
!define MUI_WELCOMEPAGE_TEXT "This wizard will install PELDRUN on your computer.$\r$\n$\r$\nThe installer downloads the runtime (about ${ENV_SIZE_MB} MB) from GitHub Releases, verifies its SHA-256 digest, and then extracts it. An internet connection is required.$\r$\n$\r$\nClick Next to continue."

; --- Finish page ----------------------------------------------------------
!define MUI_FINISHPAGE_TITLE "PELDRUN is installed"
!define MUI_FINISHPAGE_TEXT "PELDRUN has been installed successfully.$\r$\n$\r$\nClick Finish to launch the application."
!define MUI_FINISHPAGE_RUN "$INSTDIR\${LAUNCHER_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch PELDRUN now"
; Optional desktop shortcut (plan 2): a finish-page checkbox, like the full
; installer, instead of always creating one.
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Create a desktop shortcut"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut

; --- Page order -----------------------------------------------------------
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${LICENSE_FILE}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Arabic"

; --- Installer identity ---------------------------------------------------
Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\${APP_NAME}"
RequestExecutionLevel user

Var ArchivePath

; --- Failure helpers ------------------------------------------------------
; Silent installs (/S) never show the message box and exit with code 2.
!macro FailInstall MESSAGE
  DetailPrint "ERROR: ${MESSAGE}"
  MessageBox MB_OK|MB_ICONSTOP "${MESSAGE}" /SD IDOK
  SetErrorLevel 2
  Abort
!macroend

; Same as FailInstall, but also removes the files this installer already wrote.
!macro FailInstallCleanup MESSAGE
  Call RemoveInstalledFiles
  !insertmacro FailInstall "${MESSAGE}"
!macroend

Function RemoveInstalledFiles
  RMDir /r "$INSTDIR\resources"
  Delete "$INSTDIR\${LAUNCHER_EXE}"
  Delete "$INSTDIR\icon.ico"
  RMDir "$INSTDIR"
FunctionEnd

; Called by the finish-page checkbox when the user opts in (plan 2).
Function CreateDesktopShortcut
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${LAUNCHER_EXE}" "" "$INSTDIR\icon.ico"
FunctionEnd

; --- Pre-flight: the OS tools used below must exist ----------------------
Function .onInit
  !insertmacro MUI_LANGDLL_DISPLAY
  ${IfNot} ${FileExists} "$SYSDIR\curl.exe"
    MessageBox MB_OK|MB_ICONSTOP "This installer needs Windows 10 version 1803 or later (curl.exe was not found)." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
  ${IfNot} ${FileExists} "$SYSDIR\tar.exe"
    MessageBox MB_OK|MB_ICONSTOP "This installer needs Windows 10 version 1803 or later (tar.exe was not found)." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
FunctionEnd

; --- Install section ------------------------------------------------------
Section "Install"
    ; 1. Download the runtime first, so a network failure leaves the install
    ;    directory (and any previous installation in it) untouched.
    InitPluginsDir
    StrCpy $ArchivePath "$PLUGINSDIR\${ENV_FILE}"

    DetailPrint "Downloading the PELDRUN runtime (about ${ENV_SIZE_MB} MB)..."
    DetailPrint "This can take several minutes; the window may not respond until it finishes."
    nsExec::ExecToStack '"$SYSDIR\curl.exe" --fail --location --silent --show-error --retry 3 --retry-delay 2 --connect-timeout 30 --speed-limit 1024 --speed-time 60 --proto "=https" --proto-redir "=https" --output "$ArchivePath" "${ENV_URL}"'
    Pop $0
    Pop $1
    ${If} $0 != 0
        Delete "$ArchivePath"
        !insertmacro FailInstall "Downloading the runtime failed (exit code $0).$\r$\n$1"
    ${EndIf}

    ; 2. Verify the SHA-256 digest before the archive is used for anything.
    ;    The path goes through the environment so a quote or apostrophe in the
    ;    user profile path cannot break the PowerShell command line.
    DetailPrint "Verifying the download (SHA-256)..."
    System::Call 'Kernel32::SetEnvironmentVariable(t "PELDRUN_ENV_ARCHIVE", t "$ArchivePath")i'
    nsExec::ExecToStack '"$WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "(Get-FileHash -Algorithm SHA256 -LiteralPath $$env:PELDRUN_ENV_ARCHIVE).Hash"'
    Pop $0
    Pop $1
    ${If} $0 != 0
        Delete "$ArchivePath"
        !insertmacro FailInstall "Could not compute the SHA-256 digest of the download (exit code $0)."
    ${EndIf}
    ; Keep the first 64 characters: drops the trailing line break. The compare
    ; is case-insensitive, which is fine for hexadecimal digests.
    StrCpy $1 $1 64
    ${If} $1 != "${ENV_SHA256}"
        Delete "$ArchivePath"
        !insertmacro FailInstall "The downloaded runtime failed the integrity check (SHA-256 mismatch). Nothing was installed.$\r$\n$\r$\nExpected: ${ENV_SHA256}$\r$\nActual:   $1"
    ${EndIf}
    DetailPrint "SHA-256 verified: ${ENV_SHA256}"

    ; 3. Application files carried inside this installer.
    DetailPrint "Installing application files..."
    SetOutPath "$INSTDIR"
    File /r "${PAYLOAD_DIR}\*.*"

    ; 4. Extract the verified runtime. A previous environment is removed first
    ;    so stale files from an older runtime cannot survive an upgrade.
    DetailPrint "Extracting the runtime..."
    RMDir /r "$INSTDIR\resources\env"
    CreateDirectory "$INSTDIR\resources\env"
    nsExec::ExecToStack '"$SYSDIR\tar.exe" -xzf "$ArchivePath" -C "$INSTDIR\resources\env"'
    Pop $0
    Pop $1
    Delete "$ArchivePath"
    ${If} $0 != 0
        !insertmacro FailInstallCleanup "Extracting the runtime failed (exit code $0).$\r$\n$1"
    ${EndIf}

    ; 5. Sanity check: the executables the launcher needs must be present.
    ${IfNot} ${FileExists} "$INSTDIR\resources\env\${ENV_PYTHON_REL}"
        !insertmacro FailInstallCleanup "The runtime is incomplete (python is missing)."
    ${EndIf}
    ${IfNot} ${FileExists} "$INSTDIR\resources\env\${ENV_NODE_REL}"
        !insertmacro FailInstallCleanup "The runtime is incomplete (node is missing)."
    ${EndIf}

    ; 6. Shortcuts, uninstaller and the Add/Remove Programs entry.
    CreateShortCut "$SMPROGRAMS\${APP_NAME}.lnk" "$INSTDIR\${LAUNCHER_EXE}" "" "$INSTDIR\icon.ico"

    WriteUninstaller "$INSTDIR\Uninstall.exe"
    WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
    WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${APP_VERSION}"
    WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
    WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\icon.ico"
    WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
SectionEnd

; --- Uninstall section ----------------------------------------------------
; Removes only what the installer created. The install directory itself is
; removed only when it ends up empty, so a folder chosen by the user (for
; example one that also holds other files) is never wiped recursively.
; User data lives under %APPDATA%\PELDRUN and is kept.
Section "Uninstall"
    RMDir /r "$INSTDIR\resources"
    Delete "$INSTDIR\${LAUNCHER_EXE}"
    Delete "$INSTDIR\icon.ico"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
    Delete "$SMPROGRAMS\${APP_NAME}.lnk"
    Delete "$DESKTOP\${APP_NAME}.lnk"
    DeleteRegKey HKCU "${UNINST_KEY}"
SectionEnd
