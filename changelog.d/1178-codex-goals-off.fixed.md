- **agents:** the experimental Codex app-server driver runs Codex with thread goals turned off
  (`features.goals = false`, checked against what Codex reports): with an active goal Codex starts
  turns of its own outside any step. A turn Codex starts on its own is interrupted and its asks
  declined (#1178).
