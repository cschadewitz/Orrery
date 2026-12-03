- **agents:** experimental, off by default: a Codex app-server agent step with `goal: true` works
  on its task as Codex's thread goal. Codex keeps taking turns on its own, inside the step, until
  the model marks the goal done, and ORCA then pauses and clears it, stopping the session when
  Codex does not confirm that. Without it Codex runs with thread goals off, and a turn Codex starts
  outside the running step is interrupted and its asks declined (#1178).
