- **app:** When project setup refuses for a reason it has no specific words for, its message now
  names the error code (for example `FIRST_RUN_WINDOWS_UNAVAILABLE`) so the refusing step can be
  told apart; the error's text and paths are still never shown (#1839). The workflow-invalid start
  message now says to run `orrery validate` from the app workspace (#1840).
