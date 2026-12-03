- **cli:** the session factory now opens the experimental Codex app-server driver
  (`driver: codex-app-server`) on ORCA's own machine, instead of refusing it. It is still
  experimental and not qualified as a guard (#1165), is never the default, and logs that for
  every session; on an SSH host (#1166) and on any other host it stays refused (#1154).
