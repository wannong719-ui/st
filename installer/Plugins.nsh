; The estimates are for the published packages. Only ST may decide whether
; a package is compatible and show the sizes from the signed catalog.
Var PluginArgs
Var PluginDir
Var PluginBytes
Var TotalLabel
Var EngineList
Var EngineIndex

!macro Option NAME X Y W TITLE
  Var /GLOBAL Check${NAME}
  Var /GLOBAL Use${NAME}
  ${NSD_CreateCheckbox} ${X} ${Y} ${W} 13u "${TITLE}"
  Pop $Check${NAME}
  ${If} $Use${NAME} == ${BST_CHECKED}
    ${NSD_Check} $Check${NAME}
  ${EndIf}
  ${NSD_OnClick} $Check${NAME} OptionsChanged
!macroend

Function PluginPage
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    StrCpy $PluginArgs ""
    Abort
  ${EndIf}
  !insertmacro MUI_HEADER_TEXT "选择扩展功能（可选）" "不勾选也能截图、标注、贴图、取色和查看历史。"
  StrCpy $PluginDir "$INSTDIR\Data\plugins"
  !ifndef TEST_ID
    ${IfNot} ${FileExists} "$INSTDIR\Data"
      StrCpy $PluginDir "$LOCALAPPDATA\ST\plugins"
    ${EndIf}
  !endif
  !insertmacro Option Pick 0 0u 135u "截图取词  F6（推荐）"
  ${NSD_CreateDropList} 49% 0u 51% 72u ""
  Pop $EngineList
  ${NSD_CB_AddString} $EngineList "PaddleOCR 标准版"
  ${NSD_CB_AddString} $EngineList "PaddleOCR 极速版"
  ${NSD_CB_AddString} $EngineList "PaddleOCR 高精度版"
  ${If} $EngineIndex == ""
    StrCpy $EngineIndex 0
    ${IfNot} ${FileExists} "$PluginDir\st.paddleocr.stplugin"
      ${If} ${FileExists} "$PluginDir\st.paddleocr-tiny.stplugin"
        StrCpy $EngineIndex 1
      ${ElseIf} ${FileExists} "$PluginDir\st.paddleocr-medium.stplugin"
        StrCpy $EngineIndex 2
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${NSD_CB_SetSelectionIndex} $EngineList $EngineIndex
  ${NSD_OnChange} $EngineList OptionsChanged
  ${NSD_CreateLabel} 11u 18u 95% 12u "识别后直接在截图上选词、复制。仅下载所选的一款引擎。"
  Pop $0
  ${NSD_CreateHLine} 0 35u 100% 1u ""
  Pop $0
  !insertmacro Option Scroll 0 41u 48% "长截图  F8"
  !insertmacro Option Record 49% 41u 51% "屏幕录制  F9"
  !insertmacro Option QR 0 59u 48% "二维码识别"
  !insertmacro Option Translate 49% 59u 51% "AI 翻译（需配置服务）"
  !insertmacro Option Stamp 0 77u 48% "水印"
  ${NSD_CreateHLine} 0 95u 100% 1u ""
  Pop $0
  ${NSD_CreateLabel} 0 101u 100% 12u ""
  Pop $TotalLabel
  SetCtlColors $TotalLabel 0067B8 SYSCLR:15
  ${NSD_CreateLabel} 0 116u 100% 23u "下载前会确认实际大小，取消或下载失败不影响主程序。$\r$\n已有扩展和设置会保留，以后可在设置中管理扩展。"
  Pop $0
  Call ReadOptions
  !ifdef TEST_OPTIONS
    ${NSD_CreateTimer} TestOptions 100
  !endif
  nsDialogs::Show
FunctionEnd

Function OptionsChanged
  Pop $0
  Call ReadOptions
FunctionEnd

!macro AddPackage ID SIZE
  StrCpy $PluginArgs "$PluginArgs ${ID}"
  ${IfNot} ${FileExists} "$PluginDir\${ID}.stplugin"
    IntOp $PluginBytes $PluginBytes + ${SIZE}
  ${EndIf}
!macroend

!macro ReadOption NAME ID SIZE
  ${NSD_GetState} $Check${NAME} $Use${NAME}
  ${If} $Use${NAME} == ${BST_CHECKED}
    !insertmacro AddPackage ${ID} ${SIZE}
  ${EndIf}
!macroend

Function ReadOptions
  StrCpy $PluginArgs ""
  StrCpy $PluginBytes 0
  !insertmacro ReadOption Pick st.textpick 309480
  ${NSD_CB_GetSelectionIndex} $EngineList $EngineIndex
  EnableWindow $EngineList $UsePick
  ${If} $UsePick == ${BST_CHECKED}
    ${If} $EngineIndex == 1
      !insertmacro AddPackage st.paddleocr-tiny 12365951
    ${ElseIf} $EngineIndex == 2
      !insertmacro AddPackage st.paddleocr-medium 111745853
    ${Else}
      !insertmacro AddPackage st.paddleocr 33206421
    ${EndIf}
  ${EndIf}
  !insertmacro ReadOption Scroll st.scroll 370479
  !insertmacro ReadOption Record st.recording 343490
  !insertmacro ReadOption QR st.qrcode 408031
  !insertmacro ReadOption Translate st.translate 181349
  !insertmacro ReadOption Stamp st.watermark 331302
  ; Round the fractional MiB separately to stay within 32-bit NSIS integers.
  IntOp $0 $PluginBytes / 1048576
  IntOp $1 $PluginBytes % 1048576
  IntOp $1 $1 * 100
  IntOp $1 $1 + 524288
  IntOp $1 $1 / 1048576
  ${If} $1 == 100
    IntOp $0 $0 + 1
    StrCpy $1 0
  ${EndIf}
  IntFmt $1 "%02d" $1
  ${NSD_SetText} $TotalLabel "预计额外下载    $0.$1 MiB"
FunctionEnd

Function InstallOptions
  ${If} $PluginArgs == ""
  ${OrIf} ${Silent}
    Return
  ${EndIf}
  DetailPrint "正在核对已安装的扩展和官方插件目录…"
  ClearErrors
  ExecWait '"$INSTDIR\st.exe" --setup-plugins$PluginArgs' $0
  ${If} ${Errors}
  ${OrIf} $0 != 0
    MessageBox MB_OK|MB_ICONINFORMATION "ST 主程序已安装。未能安装可选扩展，请稍后在设置的「扩展管理」或「图文识别」中重试。"
  ${EndIf}
  ClearErrors
  SetErrorLevel 0
FunctionEnd
