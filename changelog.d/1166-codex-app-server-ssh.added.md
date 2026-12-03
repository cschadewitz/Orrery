- **agents:** the experimental Codex app-server driver runs Codex on an SSH host. The host checks
  its Codex against ORCA's pins and binds the started process to it, and ORCA confirms nothing of
  the launch is left running there when the session ends (#1166).
