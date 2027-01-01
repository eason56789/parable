; Parable Windows NSIS 安装脚本
; 约束：安装引导仅简体中文（SimpChinese，单一 MUI_LANGUAGE → 不生成语言选择对话框）。
; 用法（makensis）：
;   makensis /DSTAGE=<stage 目录> /DOUTFILE=<输出 exe> scripts\installer.nsi
; 静默安装：Parable_<ver>_x64-setup.exe /S   （静默模式不自动启动应用）

Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"

!define PRODUCT_NAME "Parable"
!define PRODUCT_VERSION "0.5.58"
!define PRODUCT_PUBLISHER "eason56789"
!define MAIN_BINARY "parable-app.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Parable"
!define APP_REG_KEY "Software\eason56789\Parable"

!ifndef STAGE
  !define STAGE "..\dist\installer\stage"
!endif
!ifndef OUTFILE
  !define OUTFILE "..\dist\Parable_${PRODUCT_VERSION}_x64-setup.exe"
!endif

Name "${PRODUCT_NAME} ${PRODUCT_VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\${PRODUCT_NAME}"
InstallDirRegKey HKCU "${APP_REG_KEY}" ""
RequestExecutionLevel user
BrandingText "${PRODUCT_NAME} ${PRODUCT_VERSION}"
ShowInstDetails show
ShowUninstDetails show

VIProductVersion "0.5.58.0"
VIAddVersionKey /LANG=2052 "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=2052 "CompanyName" "${PRODUCT_PUBLISHER}"
VIAddVersionKey /LANG=2052 "FileDescription" "${PRODUCT_NAME} 安装程序"
VIAddVersionKey /LANG=2052 "FileVersion" "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "MIT License"

!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "欢迎安装 ${PRODUCT_NAME} ${PRODUCT_VERSION}"
!define MUI_WELCOMEPAGE_TEXT "本向导将引导你完成 ${PRODUCT_NAME} ${PRODUCT_VERSION} 的安装。$\r$\n$\r$\n${PRODUCT_NAME} 是一款本地优先的 AI 编程助手桌面应用：Rust 原生桌面外壳内嵌本地 harness 服务，界面由 Rust/WASM 前端渲染。$\r$\n$\r$\n默认安装到当前用户目录（%LOCALAPPDATA%\Parable），无需管理员权限。$\r$\n$\r$\n点击“下一步”继续。"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

; 单一语言：简体中文。MUI2 在仅有一个 MUI_LANGUAGE 时不会插入语言选择对话框。
!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInstSuccess
  IfSilent done
  ExecShell "open" "$INSTDIR\${MAIN_BINARY}"
  done:
FunctionEnd

Section "安装 ${PRODUCT_NAME}" SecMain
  SectionIn RO
  ; 结束正在运行的旧实例，避免 exe 被占用而无法覆盖
  nsExec::Exec 'taskkill /F /IM ${MAIN_BINARY}'
  Pop $0
  Sleep 600

  SetOutPath "$INSTDIR"
  SetOverwrite on
  File "${STAGE}\${MAIN_BINARY}"
  File "${STAGE}\libgcc_s_seh-1.dll"
  File "${STAGE}\libstdc++-6.dll"
  File "${STAGE}\libwinpthread-1.dll"
  File "${STAGE}\WebView2Loader.dll"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; 卸载信息：沿用既有安装的注册表键 HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Parable
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${PRODUCT_VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${PRODUCT_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$\"$INSTDIR\${MAIN_BINARY}$\""
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegStr HKCU "${UNINST_KEY}" "MainBinaryName" "${MAIN_BINARY}"
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  SectionGetSize 0 $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" $0

  WriteRegStr HKCU "${APP_REG_KEY}" "" "$INSTDIR"
  WriteRegStr HKCU "${APP_REG_KEY}" "Installer Language" "2052"
SectionEnd

Section "Uninstall"
  nsExec::Exec 'taskkill /F /IM ${MAIN_BINARY}'
  Pop $0
  Sleep 600

  Delete "$INSTDIR\${MAIN_BINARY}"
  Delete "$INSTDIR\libgcc_s_seh-1.dll"
  Delete "$INSTDIR\libstdc++-6.dll"
  Delete "$INSTDIR\libwinpthread-1.dll"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "${APP_REG_KEY}"
SectionEnd
