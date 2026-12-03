- **agents:** on the experimental Codex app-server driver, each step's task becomes Codex's
  thread goal, set paused before the step's first turn and cleared when the step ends, and every
  goal change shows in the step's output. A goal the model sets active is kept paused, and a turn
  Codex starts on its own is stopped, so only ORCA's steps start turns (#1178).
