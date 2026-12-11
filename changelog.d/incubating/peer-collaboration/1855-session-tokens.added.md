- **daemon, cli, protocol:** Session capability tokens and `orrery mcp --toolset peers` (#1855): a
  short-lived token bound to one subject at one generation and one toolset (a peer participant
  is the first subject kind), kept by the daemon as a digest in memory, revoked when the
  participant advances or closes, and taken only on `POST /session-rpc` from a loopback peer for
  its toolset's methods. `orrery mcp --toolset peers` is the stdio MCP server Orrery can start
  beside an agent that cannot take its tools over ACP: it takes the token from
  `ORRERY_SESSION_TOKEN` (or a descriptor), reaches only a loopback daemon and lists exactly the
  tools the daemon says the participant may use. Off behind the `peer-collaboration` flag.
