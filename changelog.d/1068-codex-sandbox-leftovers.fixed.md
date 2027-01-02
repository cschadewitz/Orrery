- **agents:** Cancelling a sandboxed Codex command no longer leaves empty `.agents`, `.aws`, `.codex` and `.git` directories in
  the workspace once the session closes (#1068). This is best effort, on Linux only. Orrery removes such a
  directory only if it is empty, yours, and matches Codex's own record of having made it; one with anything in it is
  never removed. In rare cases, such as a clock set back or a directory swapped at the last moment, an unrelated
  empty directory can be removed instead.
