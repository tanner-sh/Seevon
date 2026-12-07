Var SeevonRestartManagerSession
Var SeevonCloseError

!macro SeevonGetAppUsers
  System::Call 'RSTRTMGR::RmGetList(p $SeevonRestartManagerSession, *i .r1, *i .r2, p 0, *i .r3) i .r0'
!macroend

!macro SeevonCheckAppInUse executablePath productName pageCallback
  ${If} ${FileExists} "${executablePath}"
    !insertmacro RestartManager_StartSession $SeevonRestartManagerSession
    StrCmp $SeevonRestartManagerSession "" seevon_check_done
    !insertmacro RestartManager_RegisterFile $SeevonRestartManagerSession "${executablePath}"
    StrCmp $0 0 0 seevon_end_session
    !insertmacro SeevonGetAppUsers
    StrCmp $0 ${ERROR_MORE_DATA} 0 seevon_end_session

    IntOp $0 $3 & ${RmRebootReasonPermissionDenied}
    StrCmp $0 0 0 seevon_permission_denied
    IfSilent seevon_close_app
    ${If} $PassiveMode != 1
      nsis_tauri_utils::StrReplace "$(appRunningOkKill)" "{{product_name}}" "${productName}"
      Pop $SeevonCloseError
      MessageBox MB_OKCANCEL $SeevonCloseError IDCANCEL seevon_cancel

      ; The app may have exited while the prompt was open.
      !insertmacro SeevonGetAppUsers
      StrCmp $0 0 seevon_end_session
    ${EndIf}

    seevon_close_app:
      System::Call 'RSTRTMGR::RmShutdown(p $SeevonRestartManagerSession, i ${RmForceShutdown}, p 0) i .r0'
      StrCmp $0 0 seevon_end_session

      ; A failed shutdown can overlap a manual exit. Give Windows up to three
      ; seconds to release the executable and require a successful recheck.
      StrCpy $4 12
      ${Do}
        !insertmacro SeevonGetAppUsers
        StrCmp $0 0 seevon_end_session
        ${IfThen} $4 = 0 ${|} ${ExitDo} ${|}
        Sleep 250
        IntOp $4 $4 - 1
      ${Loop}
      nsis_tauri_utils::StrReplace "$(failedToKillApp)" "{{product_name}}" "${productName}"
      Pop $SeevonCloseError
      Goto seevon_close_failed

    seevon_permission_denied:
      nsis_tauri_utils::StrReplace "$(noPermissionToCloseApp)" "{{product_name}}" "${productName}"
      Pop $SeevonCloseError

    seevon_close_failed:
      !insertmacro RestartManager_EndSession $SeevonRestartManagerSession
      ${If} ${Silent}
        !insertmacro WriteErrorToConsole "$SeevonCloseError$\n"
        Abort
      ${EndIf}
      !if ${pageCallback} == 1
        MessageBox MB_OK|MB_ICONEXCLAMATION $SeevonCloseError
        Abort
      !else
        Abort $SeevonCloseError
      !endif

    seevon_cancel:
      !insertmacro RestartManager_EndSession $SeevonRestartManagerSession
      !if ${pageCallback} == 1
        Abort
      !else
        nsis_tauri_utils::StrReplace "$(appRunning)" "{{product_name}}" "${productName}"
        Pop $SeevonCloseError
        Abort $SeevonCloseError
      !endif

    seevon_end_session:
      !insertmacro RestartManager_EndSession $SeevonRestartManagerSession
    seevon_check_done:
  ${EndIf}
!macroend

; Use the same check in Tauri's install and uninstall sections.
!macroundef CheckIfAppIsRunning
!macro CheckIfAppIsRunning executablePath productName
  !insertmacro SeevonCheckAppInUse "${executablePath}" "${productName}" 0
!macroend

Function SeevonCheckPreviousInstall
  ${If} $UpdateMode != 1
    ReadRegStr $R0 SHCTX "${MANUPRODUCTKEY}" ""
    ${If} $R0 != ""
      ReadRegStr $R1 SHCTX "${UNINSTKEY}" "MainBinaryName"
      ${IfThen} $R1 == "" ${|} StrCpy $R1 "${MAINBINARYNAME}.exe" ${|}
      !insertmacro SeevonCheckAppInUse "$R0\$R1" "${PRODUCTNAME}" 1
    ${EndIf}
  ${EndIf}
FunctionEnd
