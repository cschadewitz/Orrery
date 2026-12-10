- **app:** When project setup refuses for a reason it has no specific words for, its message now
  names the error's code (for example `FIRST_RUN_WINDOWS_UNAVAILABLE`, a general code from the
  Windows first-run boundary) so the failing layer can be told apart; the error's text and paths are
  still never shown (#1839). A failed **Bind reviewed saved configuration** no longer suggests
  choosing a fresh workspace: it names the code and keeps Bind's own instruction to keep the
  workspace and its evidence, read setup again and review before retrying. The workflow-invalid
  start message now says to run `orrery validate` from the app workspace (#1840).
