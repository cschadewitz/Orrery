- **agents:** An ACP agent without MCP over ACP, on a local host, is given the stdio stand-in of
  Orrery's own `orrery-peers` server in `session/new` when one is offered (#1855: `orrery mcp
  --toolset peers`), so its participant gets the peer tools instead of checkpoint delivery alone.
  The stand-in's environment is redacted from everything the session records. Off behind the
  `peer-collaboration` flag.
