; Keep Tauri's launch action on the Finish button.
Function SecparThemeWelcome
  SetCtlColors $mui.WelcomePage.Title "0AFFB6" "11151C"
FunctionEnd

Function SecparThemeFinish
  SetCtlColors $mui.FinishPage.Title "0AFFB6" "11151C"
  SetCtlColors $mui.FinishPage.ShowReadme "000000" "F0F0F0"
  SendMessage $mui.FinishPage.Run ${BM_SETCHECK} ${BST_CHECKED} 0
  ShowWindow $mui.FinishPage.Run ${SW_HIDE}
FunctionEnd
