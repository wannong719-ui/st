; Only a user action may request a normal exit. Never terminate a process.
Var LockHandle
Var NextButton
Var RunStatus
Var WaitTicks

!macro RequireLock
  ${If} $LockHandle == 0
    SetErrorLevel 32 ; ERROR_SHARING_VIOLATION
    Quit
  ${EndIf}
!macroend

!macro RunningFunctions PREFIX ACTION
Function ${PREFIX}TryLock
  ; Match SingleInstance::enter_named, including an elevated ST instance.
  System::Call 'kernel32::CreateMutexExW(p0,w "${MUTEX}",i0,i0x100000)p.r0 ?e'
  Pop $1
  ${If} $0 != 0
    ${If} $1 == 183 ; ERROR_ALREADY_EXISTS
      System::Call 'kernel32::CloseHandle(p r0)'
    ${Else}
      StrCpy $LockHandle $0
    ${EndIf}
  ${EndIf}
FunctionEnd

Function ${PREFIX}BeginSetup
  SetRegView 64
  SetShellVarContext current
  StrCpy $LockHandle 0
  Call ${PREFIX}TryLock
  ${If} ${Silent}
    !insertmacro RequireLock
  ${EndIf}
  Call ${PREFIX}CheckLocation
FunctionEnd

Function ${PREFIX}FirstPage
  ; There is no way back to the waiting page once ST has exited.
  GetDlgItem $0 $HWNDPARENT 3
  EnableWindow $0 0
FunctionEnd

Function ${PREFIX}RunningPage
  ${If} $LockHandle != 0
    Abort ; Skip this page.
  ${EndIf}
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    SetErrorLevel 1
    Quit
  ${EndIf}
  !insertmacro MUI_HEADER_TEXT "ST 正在运行" "${ACTION}前需要先退出 ST。"
  ${NSD_CreateLabel} 0 8u 100% 16u "请先保存正在编辑的截图和需要保留的贴图。"
  Pop $0
  CreateFont $1 "Microsoft YaHei UI" 10 600
  SendMessage $0 ${WM_SETFONT} $1 1
  ${NSD_CreateLabel} 0 32u 100% 26u "点击「退出并继续」，让 ST 正常退出并进入下一步。"
  Pop $0
  ${NSD_CreateLabel} 0 67u 100% 12u "也可以手动退出"
  Pop $0
  SendMessage $0 ${WM_SETFONT} $1 1
  ${NSD_CreateLabel} 0 87u 100% 26u "右键点击任务栏右下角的 ST 图标，选择「退出」。$\r$\n找不到图标时，请先展开系统托盘。"
  Pop $0
  ${NSD_CreateLabel} 0 119u 100% 22u "ST 退出后，向导将自动继续。"
  Pop $RunStatus
  SetCtlColors $RunStatus 0067B8 SYSCLR:15
  GetDlgItem $NextButton $HWNDPARENT 1
  ${NSD_SetText} $NextButton "退出并继续"
  StrCpy $WaitTicks 0
  ${NSD_CreateTimer} ${PREFIX}PollExit 350
  nsDialogs::Show
FunctionEnd

Function ${PREFIX}PollExit
  ; Don't advance underneath the Cancel confirmation dialog.
  System::Call 'user32::IsWindowEnabled(p $HWNDPARENT)i.r0'
  ${If} $0 == 0
    Return
  ${EndIf}
  Call ${PREFIX}TryLock
  ${If} $LockHandle != 0
    ${NSD_KillTimer} ${PREFIX}PollExit
    EnableWindow $NextButton 1
    System::Call 'user32::PostMessageW(p $HWNDPARENT,i ${WM_COMMAND},p 1,p0)'
  ${ElseIf} $WaitTicks > 0
    IntOp $WaitTicks $WaitTicks - 1
    ${If} $WaitTicks == 0
      ${NSD_SetText} $RunStatus "ST 仍在运行。请先完成当前任务，再点击「退出并继续」或手动退出。"
      EnableWindow $NextButton 1
    ${EndIf}
  ${EndIf}
FunctionEnd

Function ${PREFIX}RunningLeave
  ${If} $LockHandle != 0
    ; Another installer may have changed the registered location while we waited.
    Call ${PREFIX}CheckLocation
    Return
  ${EndIf}
  ${If} $WaitTicks == 0
    FindWindow $0 "${HOST_CLASS}" "ST"
    ${If} $0 == 0
      ${NSD_SetText} $RunStatus "未找到 ST 窗口。请手动退出 ST，或等待其他安装程序完成。"
    ${Else}
      ; SETUP_CLOSE in main.rs. Older releases handle this as a regular WM_CLOSE.
      System::Call 'user32::PostMessageW(p r0,i ${WM_CLOSE},p 0x5354,p0)i.r1 ?e'
      Pop $2
      ${If} $1 != 0
        ${NSD_SetText} $RunStatus "已请求 ST 退出，请稍候…"
        StrCpy $WaitTicks 8
        EnableWindow $NextButton 0
      ${ElseIf} $2 == 5
        ${NSD_SetText} $RunStatus "权限不足，无法直接退出 ST。请按上方说明手动退出，向导将自动继续。"
      ${Else}
        ${NSD_SetText} $RunStatus "无法请求 ST 退出。请手动退出，向导将自动继续。"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  Abort ; Stay here until the instance lease is available.
FunctionEnd
!macroend

!insertmacro RunningFunctions "" "安装"
!insertmacro RunningFunctions "un." "卸载"
