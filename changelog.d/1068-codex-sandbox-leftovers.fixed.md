- **agents:** Cancelling a sandboxed Codex command no longer leaves empty `.agents`, `.aws`, `.codex` and `.git` directories in
  the workspace once the session closes (#1068). Orrery removes only the ones Codex's own records show it made, on Linux.
