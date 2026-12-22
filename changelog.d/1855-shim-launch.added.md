- **engine, daemon, agents:** The launch hook for the peers stdio shim (#1855): a local MCP
  server can name a stdio stand-in (`stdioFallback`) for an agent that cannot take it over ACP,
  and the step's `orrery-peers` server names `orrery mcp --toolset peers` with a provisional
  session token in the shim's environment only. The token works only once the session opens and
  is bound to the generation that open reserved, and it is revoked if the open fails. A listing
  made with the token is taken as readiness only: it shows the bearer reached the daemon, not
  which process held it. Calls
  through the shim run in the turn the step's session is running when they arrive (the session's
  own turn id, cleared when the turn ends), and an answer is never given to a later turn. Off
  behind the `peer-collaboration` flag.
