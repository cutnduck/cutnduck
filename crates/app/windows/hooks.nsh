; Additions to Tauri's Windows installer (bundle.windows.nsis.installerHooks in tauri.conf.json).
;
; The product is named CutnDuck, without apostrophes, because the install folder and files take
; that name. Tauri names the shortcuts after it too; these steps give the shortcuts, and the
; entry in Windows' list of installed apps, the real name instead. The folders stay as they are.
;
; Tauri's template: crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi and
; includes/shortcuts.nsh. Shortcuts are made as "<folder>\${PRODUCTNAME}.lnk": in the Start menu
; ($SMPROGRAMS, no subfolder as no startMenuFolder is set) by the install section, and on the
; desktop by the finish page's checkbox (or by the install section when installing silently).
; This file is included before the template declares its variables, so everything that uses
; them is inside macros, which the template inserts later.

!define CUTNDUCK_NAME "Cut'n'Duck"

; "<DIR>\CutnDuck.lnk" becomes "<DIR>\Cut'n'Duck.lnk" (replacing one from an earlier install)
!macro CUTNDUCK_RENAME_SHORTCUT DIR
  IfFileExists "${DIR}\${PRODUCTNAME}.lnk" 0 +3
    Delete "${DIR}\${CUTNDUCK_NAME}.lnk"
    Rename "${DIR}\${PRODUCTNAME}.lnk" "${DIR}\${CUTNDUCK_NAME}.lnk"
!macroend

; end of the install section: shortcuts and registry are written
!macro NSIS_HOOK_POSTINSTALL
  !insertmacro CUTNDUCK_RENAME_SHORTCUT "$SMPROGRAMS"
  ; silent installs make the desktop shortcut in the section; an earlier version's is renamed too
  !insertmacro CUTNDUCK_RENAME_SHORTCUT "$DESKTOP"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "${CUTNDUCK_NAME}"
!macroend

; just before the finish page is defined: its desktop checkbox runs our function instead, which
; makes the shortcut as Tauri does and then renames it
!macro NSIS_HOOK_PREFINISHPAGE
  !undef MUI_FINISHPAGE_SHOWREADME_FUNCTION
  !define MUI_FINISHPAGE_SHOWREADME_FUNCTION CutnDuckDesktopShortcut
  Function CutnDuckDesktopShortcut
    Call CreateOrUpdateDesktopShortcut
    !insertmacro CUTNDUCK_RENAME_SHORTCUT "$DESKTOP"
  FunctionEnd
!macroend

; start of uninstalling: Tauri removes only shortcuts with its own name, so remove ours (not when
; an update uninstalls the old version: the new one keeps the shortcuts)
!macro NSIS_HOOK_PREUNINSTALL
  IntCmp $UpdateMode 1 +3
    Delete "$SMPROGRAMS\${CUTNDUCK_NAME}.lnk"
    Delete "$DESKTOP\${CUTNDUCK_NAME}.lnk"
!macroend
