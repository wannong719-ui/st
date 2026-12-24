Unicode True
RequestExecutionLevel user
ManifestDPIAware true
SetFont "Microsoft YaHei UI" 9
SetCompressor /SOLID lzma
!include "MUI2.nsh"
!include "nsDialogs.nsh"
!include "LogicLib.nsh"
!include "WordFunc.nsh"
!include "x64.nsh"

; Keep tests separate from installed or running copies of ST.
!ifdef TEST_ID
  !define APP "ST Test ${TEST_ID}"
  !define ID "ST.Test.${TEST_ID}"
  !define MUTEX "Local\ST.Test.${TEST_ID}"
  !define HOST_CLASS "StTrayHost.Test.${TEST_ID}"
  !define RUN "Software\ST.Test.${TEST_ID}"
!else
  !define APP "ST 截图工具"
  !define ID "wannong719-ui.ST"
  !define MUTEX "Local\ST.Desktop.703eac2d-4fb0-4274-bd50-023f37f4b100"
  !define HOST_CLASS "StTrayHost"
  !define RUN "Software\Microsoft\Windows\CurrentVersion\Run"
!endif
!define ARP "Software\Microsoft\Windows\CurrentVersion\Uninstall\${ID}"
!define LINK "${APP}.lnk"
!define MUI_ICON "..\assets\st.ico"
!define MUI_UNICON "..\assets\st.ico"
Name "${APP}"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\ST"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${APP} 安装程序"
VIAddVersionKey "LegalCopyright" "ST contributors"
BrandingText "ST  ${VERSION}"
ShowInstDetails nevershow
!define MUI_ABORTWARNING
Page custom RunningPage RunningLeave
!define MUI_PAGE_CUSTOMFUNCTION_SHOW FirstPage
!define MUI_COMPONENTSPAGE_NODESC
!insertmacro MUI_PAGE_COMPONENTS
!define MUI_DIRECTORYPAGE_TEXT_TOP "请选择当前用户可写的独立目录。设置、截图历史、贴图、剪贴板历史和插件将保存在所选目录的 Data 文件夹中。首次安装扩展或启动时会复制旧数据，卸载时保留 Data。"
!define MUI_DIRECTORYPAGE_TEXT_DESTINATION "安装目录（请使用 NTFS 等支持文件权限的分区）"
!insertmacro MUI_PAGE_DIRECTORY
Page custom PluginPage ReadOptions
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\st.exe"
!define MUI_FINISHPAGE_RUN_TEXT "运行 ${APP}"
!insertmacro MUI_PAGE_FINISH
UninstPage custom un.RunningPage un.RunningLeave
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.FirstPage
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Var PreviousDir
!include "Running.nsh"
!include "Plugins.nsh"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "ST 需要 64 位 Windows。" /SD IDOK
    Abort
  ${EndIf}
  Call BeginSetup
FunctionEnd

Function CheckLocation
  ReadRegStr $PreviousDir HKCU "${ARP}" "InstallLocation"
  ${If} $PreviousDir != ""
    StrCpy $INSTDIR $PreviousDir
    ReadRegStr $0 HKCU "${ARP}" "DisplayVersion"
    ${VersionCompare} "$0" "${VERSION}" $1
    ${If} $1 == 1
      MessageBox MB_OK|MB_ICONSTOP "已安装更高版本的 ST。" /SD IDOK
      SetErrorLevel 1
      Quit
    ${EndIf}
  ${EndIf}
FunctionEnd

Function un.onInit
  Call un.BeginSetup
FunctionEnd

Function un.CheckLocation
  ReadRegStr $PreviousDir HKCU "${ARP}" "InstallLocation"
  ${If} $PreviousDir != $INSTDIR
    MessageBox MB_OK|MB_ICONSTOP "安装路径不匹配，已停止卸载。" /SD IDOK
    SetErrorLevel 1
    Quit
  ${EndIf}
FunctionEnd

Section "ST 主程序（仅当前用户）" Main
  SectionIn RO
  !insertmacro RequireLock
  ${If} $PreviousDir != ""
  ${AndIf} $PreviousDir != $INSTDIR
    MessageBox MB_OK|MB_ICONSTOP "如需更改目录，请先卸载已安装的 ST。卸载会保留用户数据。" /SD IDOK
    Abort
  ${EndIf}
  ${If} $PreviousDir == ""
    ${If} ${FileExists} "$INSTDIR\st.exe"
    ${OrIf} ${FileExists} "$INSTDIR\Uninstall-ST.exe"
      MessageBox MB_OK|MB_ICONSTOP "目标文件已存在，请选择单独的安装目录。" /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\Data"
  ${AndIfNot} ${FileExists} "$INSTDIR\Data\.st-data-v1"
    MessageBox MB_OK|MB_ICONSTOP "所选目录的 Data 已被其他文件占用。请使用独立的安装目录。" /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  SetOutPath "$INSTDIR"
  SetOverwrite on
  ClearErrors
  File "/oname=st.exe" "${SOURCE}"
  IfErrors 0 +3
    MessageBox MB_OK|MB_ICONSTOP "无法写入 ST 主程序，请检查目录权限并重试。" /SD IDOK
    Abort
  ClearErrors
  WriteUninstaller "$INSTDIR\Uninstall-ST.exe"
  IfErrors 0 +3
    MessageBox MB_OK|MB_ICONSTOP "无法写入卸载程序，请选择可写的安装目录。" /SD IDOK
    Abort
  ${IfNot} ${FileExists} "$SMPROGRAMS\${LINK}"
    CreateShortCut "$SMPROGRAMS\${LINK}" "$INSTDIR\st.exe"
    WriteRegDWORD HKCU "${ARP}" "StartMenuShortcut" 1
  ${EndIf}
  WriteRegStr HKCU "${ARP}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${ARP}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${ARP}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${ARP}" "DisplayIcon" "$INSTDIR\st.exe,0"
  WriteRegStr HKCU "${ARP}" "UninstallString" '"$INSTDIR\Uninstall-ST.exe"'
  WriteRegStr HKCU "${ARP}" "QuietUninstallString" '"$INSTDIR\Uninstall-ST.exe" /S'
  WriteRegStr HKCU "${ARP}" "URLInfoAbout" "https://github.com/wannong719-ui/st"
  WriteRegDWORD HKCU "${ARP}" "NoModify" 1
  WriteRegDWORD HKCU "${ARP}" "NoRepair" 1
  ; Migrate only the autostart command format ST writes. Never enable it by default.
  ReadRegStr $0 HKCU "${RUN}" "${APP}"
  StrCpy $1 $0 1
  StrCpy $2 $0 13 -13
  ${If} $1 == '"'
  ${AndIf} $2 == '" --autostart'
    WriteRegStr HKCU "${RUN}" "${APP}" '"$INSTDIR\st.exe" --autostart'
  ${EndIf}
SectionEnd

Section "创建桌面快捷方式" Desktop
  ${IfNot} ${FileExists} "$DESKTOP\${LINK}"
    CreateShortCut "$DESKTOP\${LINK}" "$INSTDIR\st.exe"
    WriteRegDWORD HKCU "${ARP}" "DesktopShortcut" 1
  ${EndIf}
SectionEnd

Section -Finish
  ; Release the lease before the Finish page offers to launch ST.
  System::Call 'kernel32::CloseHandle(p $LockHandle)'
  Call InstallOptions
SectionEnd

Section "Uninstall"
  !insertmacro RequireLock
  ClearErrors
  Delete "$INSTDIR\st.exe"
  IfErrors 0 +3
    MessageBox MB_OK|MB_ICONSTOP "无法移除主程序，请退出 ST 后重试。" /SD IDOK
    Abort
  ReadRegStr $0 HKCU "${RUN}" "${APP}"
  ${If} $0 == '"$INSTDIR\st.exe" --autostart'
    DeleteRegValue HKCU "${RUN}" "${APP}"
  ${EndIf}
  ReadRegDWORD $0 HKCU "${ARP}" "DesktopShortcut"
  ${If} $0 == 1
    Delete "$DESKTOP\${LINK}"
  ${EndIf}
  ReadRegDWORD $0 HKCU "${ARP}" "StartMenuShortcut"
  ${If} $0 == 1
    Delete "$SMPROGRAMS\${LINK}"
  ${EndIf}
  Delete "$INSTDIR\Uninstall-ST.exe"
  DeleteRegKey HKCU "${ARP}"
  RMDir "$INSTDIR"
SectionEnd
