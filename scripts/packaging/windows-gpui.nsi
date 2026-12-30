; GPUI 版 Windows NSIS 安装器（与 Tauri 0.6.0 updater 静默契约兼容）
;
; 编译：
;   makensis /DVERSION=<semver> /DBIN=<release exe> /DOUTFILE=<setup.exe> \
;            /DICON=<icon.ico> scripts/packaging/windows-gpui.nsi
;
; 静默更新参数（由 watt_service::update::install::windows_impl 发起）：
;   /S /UPDATE /R /ARGS <当前进程启动参数>
;   - /S      NSIS 内置静默安装
;   - /UPDATE 更新安装：覆盖同目录 exe、重建快捷方式
;   - /R      安装成功后重启应用（透传 /ARGS）
;   - /ARGS   透传启动参数
;
; 安装目录/主程序名/卸载键严格对齐已发布的 Tauri 0.6.0 NSIS 安装器：
;   InstallDir    : $LOCALAPPDATA\Watt Toolkit
;   MainBinaryName: watt-toolkit-app.exe
;   UninstallKey  : HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Watt Toolkit
;   Uninstaller   : uninstall.exe
; 这样存量 Tauri 0.6.0 用户经 latest.json 静默升级后，桌面快捷方式、卸载入口与
; %APPDATA%\net.steampp.watttoolkit 数据目录全部无缝延续。

Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!ifndef VERSION
  !error "缺少 /DVERSION=<semver>"
!endif
!ifndef BIN
  !error "缺少 /DBIN=<path to watt-toolkit-gpui.exe>"
!endif
!ifndef OUTFILE
  !error "缺少 /DOUTFILE=<path to setup.exe>"
!endif
!ifndef ICON
  !define ICON "..\..\src-tauri\icons\icon.ico"
!endif

!define APPNAME "Watt Toolkit"
!define MAIN_BIN "watt-toolkit-app.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Watt Toolkit"

Name "${APPNAME}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\${APPNAME}"
InstallDirRegKey HKCU "${UNINST_KEY}" "InstallLocation"
; per-user 安装只写 HKCU 与 LOCALAPPDATA，无需提升安装器；
; 应用 exe 内嵌 requireAdministrator 清单，启动时由 UAC 提权（与 Tauri 版一致）。
RequestExecutionLevel user
BrandingText "${APPNAME} ${VERSION}"
ShowInstDetails hide
ShowUninstDetails hide
SetCompressor /SOLID lzma

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Var /GLOBAL IS_UPDATE
Var /GLOBAL DO_RELAUNCH
Var /GLOBAL LAUNCH_ARGS

Function ParseCmdLine
  StrCpy $IS_UPDATE "0"
  StrCpy $DO_RELAUNCH "0"
  StrCpy $LAUNCH_ARGS ""

  ${GetParameters} $0

  ClearErrors
  ${GetOptions} $0 "/UPDATE" $1
  IfErrors 0 +3
    StrCpy $IS_UPDATE "0"
    goto +2
  StrCpy $IS_UPDATE "1"

  ClearErrors
  ${GetOptions} $0 "/R" $1
  IfErrors 0 +3
    StrCpy $DO_RELAUNCH "0"
    goto +2
  StrCpy $DO_RELAUNCH "1"

  ClearErrors
  ${GetOptions} $0 "/ARGS" $LAUNCH_ARGS
  IfErrors 0 +2
  StrCpy $LAUNCH_ARGS ""
  ClearErrors
FunctionEnd

Section "Install" SecInstall
  Call ParseCmdLine

  SetOutPath "$INSTDIR"
  CreateDirectory "$INSTDIR"

  ; 给旧进程留出退出时间（宿主启动安装器后会立即调用 ExitForInstaller）
  ${If} $IS_UPDATE == "1"
    Sleep 800
  ${EndIf}

  ; Windows 不允许覆盖正在运行的 exe，但允许重命名：
  ; 先把旧 exe 改名（释放目标路径），再写入新 exe，最后删掉旧文件。
  Delete "$INSTDIR\${MAIN_BIN}.old"
  ${If} ${FileExists} "$INSTDIR\${MAIN_BIN}"
    Rename "$INSTDIR\${MAIN_BIN}" "$INSTDIR\${MAIN_BIN}.old"
  ${EndIf}

  File "/oname=${MAIN_BIN}" "${BIN}"
  Delete "$INSTDIR\${MAIN_BIN}.old"

  ; 卸载/版本元数据（覆盖 Tauri 版同键，避免留下两个卸载入口）
  WriteRegStr HKCU "${UNINST_KEY}" "MainBinaryName" "${MAIN_BIN}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APPNAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "steampp"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" '"$INSTDIR"'
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" '"$INSTDIR\${MAIN_BIN}"'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; 桌面快捷方式：更新安装时覆盖，确保指向新 exe（路径与 Tauri 版一致）
  CreateShortcut "$DESKTOP\${APPNAME}.lnk" "$INSTDIR\${MAIN_BIN}" "" "$INSTDIR\${MAIN_BIN}" 0
  CreateDirectory "$SMPROGRAMS\${APPNAME}"
  CreateShortcut "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk" "$INSTDIR\${MAIN_BIN}" "" "$INSTDIR\${MAIN_BIN}" 0

  ; /R：重启应用并透传 /ARGS（ShellExecute 才能触发 exe 的 requireAdministrator 清单）
  ${If} $DO_RELAUNCH == "1"
    ExecShell "" "$INSTDIR\${MAIN_BIN}" "$LAUNCH_ARGS"
  ${EndIf}
SectionEnd

Section "Uninstall"
  ReadRegStr $0 HKCU "${UNINST_KEY}" "InstallLocation"
  ${If} $0 == ""
    StrCpy $0 "$INSTDIR"
  ${EndIf}
  ; 兼容带引号的 InstallLocation 值（与 Tauri 版一致）
  StrCpy $1 $0 1
  ${If} $1 == '"'
    StrCpy $0 $0 -1 1
  ${EndIf}

  Delete "$DESKTOP\${APPNAME}.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk"
  RMDir "$SMPROGRAMS\${APPNAME}"
  Delete "$INSTDIR\${MAIN_BIN}.old"
  Delete "$INSTDIR\${MAIN_BIN}"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINST_KEY}"
  ; 用户数据目录 %APPDATA%\net.steampp.watttoolkit 保留（设置 / 证书 / IP 池缓存）
SectionEnd
