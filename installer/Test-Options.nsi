; Use the real page and its callbacks without installing or starting ST.
Unicode True
RequestExecutionLevel user
ManifestDPIAware true
SetFont "Microsoft YaHei UI" 9
!include MUI2.nsh
!include nsDialogs.nsh
!include LogicLib.nsh
!define TEST_ID "options"
!define TEST_OPTIONS
Name "ST · 安装选项测试"
OutFile "${OUTPUT}"
Page custom PluginPage CheckResult
Page custom PluginPage CheckResult
Page custom PluginPage CheckResult
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"
!include Plugins.nsh

Var Pass
Var TestResult
Function .onInit
  StrCpy $INSTDIR "$EXEDIR\empty"
  StrCpy $Pass 0
  StrCpy $TestResult 99
FunctionEnd

; Stop on a failed assertion. Let a successful final page reach the section
; normally so starting the install thread cannot race a pending Quit.
Function CheckResult
  Call ReadOptions
  ${If} $Pass == 2
    StrCpy $EngineIndex ""
  ${EndIf}
  ${If} $TestResult != 99
  ${AndIf} $TestResult != 0
    SetErrorLevel $TestResult
    Quit
  ${EndIf}
FunctionEnd

!macro FinishCheck CODE
  StrCpy $TestResult ${CODE}
  System::Call 'user32::PostMessageW(p $HWNDPARENT,i ${WM_COMMAND},p 1,p0)'
  Return
!macroend

!macro Expect CODE ARGS SIZE
  ${NSD_GetText} $TotalLabel $R0
  ${If} $PluginArgs != "${ARGS}"
  ${OrIf} $R0 != "预计额外下载    ${SIZE} MiB"
    !insertmacro FinishCheck ${CODE}
  ${EndIf}
!macroend

!macro Choose INDEX
  ${NSD_CB_SetSelectionIndex} $EngineList ${INDEX}
  System::Call 'user32::GetParent(p $EngineList)p.r1'
  System::Call 'user32::GetDlgCtrlID(p $EngineList)i.r2'
  IntOp $2 $2 | 0x10000 ; CBN_SELCHANGE
  SendMessage $1 ${WM_COMMAND} $2 $EngineList
!macroend

Function TestOptions
  ${NSD_KillTimer} TestOptions
  ${If} $Pass == 0
    !insertmacro Expect 10 "" "0.00"
    System::Call 'user32::IsWindowEnabled(p $EngineList)i.r1'
    ${NSD_GetText} $EngineList $R0
    ${If} $1 != 0
    ${OrIf} $R0 != "PaddleOCR 标准版"
      !insertmacro FinishCheck 11
    ${EndIf}
    SendMessage $CheckPick ${BM_CLICK} 0 0
    !insertmacro Expect 12 " st.textpick st.paddleocr" "31.96"
    !insertmacro Choose 1
    !insertmacro Expect 13 " st.textpick st.paddleocr-tiny" "12.09"
    !insertmacro Choose 2
    !insertmacro Expect 14 " st.textpick st.paddleocr-medium" "106.86"
    SendMessage $CheckScroll ${BM_CLICK} 0 0
    SendMessage $CheckRecord ${BM_CLICK} 0 0
    SendMessage $CheckQR ${BM_CLICK} 0 0
    SendMessage $CheckTranslate ${BM_CLICK} 0 0
    SendMessage $CheckStamp ${BM_CLICK} 0 0
    !insertmacro Expect 15 " st.textpick st.paddleocr-medium st.scroll st.recording st.qrcode st.translate st.watermark" "108.42"
    StrCpy $Pass 1
  ${ElseIf} $Pass == 1
    !insertmacro Expect 16 " st.textpick st.paddleocr-medium st.scroll st.recording st.qrcode st.translate st.watermark" "108.42"
    SendMessage $CheckPick ${BM_CLICK} 0 0
    !insertmacro Expect 17 " st.scroll st.recording st.qrcode st.translate st.watermark" "1.56"
    ; Simulate a fresh visit with a locally installed engine.
    InitPluginsDir
    StrCpy $INSTDIR "$PLUGINSDIR"
    CreateDirectory "$INSTDIR\Data\plugins"
    FileOpen $0 "$INSTDIR\Data\plugins\st.paddleocr-tiny.stplugin" w
    FileClose $0
    StrCpy $Pass 2
  ${Else}
    SendMessage $CheckPick ${BM_CLICK} 0 0
    !insertmacro Expect 18 " st.textpick st.paddleocr-tiny st.scroll st.recording st.qrcode st.translate st.watermark" "1.85"
    !insertmacro FinishCheck 0
  ${EndIf}
  System::Call 'user32::PostMessageW(p $HWNDPARENT,i ${WM_COMMAND},p 1,p0)'
FunctionEnd

Section
  ; Never start the host. Only the last assertion can set TestResult to 0.
  StrCpy $PluginArgs ""
  Call InstallOptions
  ${If} $Pass != 2
  ${OrIf} $TestResult == 99
    SetErrorLevel 98
  ${Else}
    SetErrorLevel $TestResult
  ${EndIf}
  Quit
SectionEnd
