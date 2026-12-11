- **agents:** An ACP agent without MCP over ACP, on a local host, can be given the stdio stand-in
  of Orrery's own `orrery-peers` server in `session/new` (#1855: `orrery mcp --toolset peers`), so
  its participant gets the peer tools instead of checkpoint delivery alone. The stand-in is said to
  be served only once it is confirmed (it listed its tools), and it is released (its token
  revoked) when it is not confirmed or the open fails. The stand-in's environment is redacted from
  everything Orrery records. The agent itself still sees it, so offering it is held behind
  `relayLocalOnly.stdioFallback`, which nothing sets yet, until that boundary is reviewed. Off
  behind the `peer-collaboration` flag.
