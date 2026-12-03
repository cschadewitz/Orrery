- **agents:** with the experimental Codex app-server driver, every ask Codex sends (a command,
  network access, a file change, an MCP tool call, a write to a running terminal, a grant for
  the turn) is mapped into the same neutral call ORCA's policy decides for the ACP and Claude
  Agent SDK routes, so one policy decides all three. What Codex says beyond the call (the
  command's directory and parsed actions, its reason, the MCP tool it names) is kept with it,
  unverified, and never decides. No decision changes (#1155).
