; The maintenance page can run the existing uninstaller, so check for a
; running app when the user advances from the welcome page.
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE SeevonCheckPreviousInstall

!macro NSIS_HOOK_PREFINISHPAGE
  ; By this point Tauri has declared the helpers and process check we need.
  !include "${TAURIDIR}\nsis\process.nsh"
!macroend
