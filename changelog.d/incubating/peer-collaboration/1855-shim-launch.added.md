- **engine, daemon, agents:** The launch hook for the peers stdio shim (#1855): a local MCP
  server can name a stdio stand-in (`stdioFallback`) for an agent that cannot take it over ACP,
  and the step's `orrery-peers` server names `orrery mcp --toolset peers` with a session token
  for the participant at the generation its session will hold, in the shim's environment only.
  Calls through the shim run in the step's live turn and nowhere else. Off behind the
  `peer-collaboration` flag.
