- **agents:** with the experimental Codex app-server driver, every ask Codex sends (a command,
  network access, a file change, an MCP tool call, a write to a running terminal, a grant for
  the turn) is mapped into the same neutral call Orrery's policy decides for the ACP and Claude
  Agent SDK routes, so one policy decides all three. What Codex says beyond the call (the
  command's directory and parsed actions, its reason) is kept with it, unverified, and never
  decides. An MCP tool call Codex asks about is now decided as an unverified claim, as Gemini
  CLI's are (#1021): a deny or ask for `server: tool` applies, but no allow or remembered grant
  does, so a person is asked each time (#1155).
