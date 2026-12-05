- **agents:** with the experimental Codex app-server driver, Codex subagents show under the step
  and their asks go through the same policy, with the subagent named on the ask. A subagent's
  turn is interrupted when its step is cancelled or ends. If one of its commands runs on after
  that, Orrery takes no further prompt on the session (#1183).
