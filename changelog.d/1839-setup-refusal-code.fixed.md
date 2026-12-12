- **app:** When project setup refuses for a reason it has no specific words for, its message now
  names the error's code (for example `FIRST_RUN_WINDOWS_UNAVAILABLE`, a general code from the
  Windows first-run boundary) so the failing layer can be told apart; the error's text and paths are
  still never shown (#1839). A failed **Bind reviewed saved configuration**, **Review saved
  configuration for reopening** or **Mark previous session ended** no longer suggests choosing a
  fresh workspace: it says what failed (for example Git, a full drive or a folder in use) or the
  code, and leaves the next step to that control's own instruction.
