- **agents:** the experimental Codex app-server driver works on a step's task as Codex's thread
  goal: Codex keeps taking turns on its own, inside the step, until the model marks the goal done,
  and ORCA then pauses and clears it, stopping the session when Codex does not confirm that. A
  step's `goal` setting turns it off or on; it is on by default, and off by default for agents
  in the `coordinator` or `orchestrator` role. A turn Codex starts outside the running step is
  interrupted and its asks declined (#1178).
