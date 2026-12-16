- **daemon, cli:** The peer tools' stdio shim (`orrery mcp --toolset peers`) can be turned on for an
  ACP agent without MCP over ACP, on the owner's explicit opt-in only: the new experimental
  `peer-stdio-shim` flag (`experimental: { peer-stdio-shim: true }` or
  `ORRERY_EXPERIMENTAL=peer-stdio-shim`), with `peer-collaboration` on. Off by default. Its
  credential boundary is written down in docs/peer-collaboration.md ("The stdio shim's credential
  boundary"): the agent, and any other process running as the same OS account, can read the shim's
  session token, which reaches one participant's peer tools while its session lives and nothing
  else. A loopback address named in `trustedProxies` is refused on `/session-rpc` for a direct
  local shim too (fail-closed). The token now also ends with the session it was
  issued for (when the step puts it back, not only when the participant advances or closes),
  `/session-rpc` refuses a request from a trusted reverse proxy or one carrying relay headers, and
  each token's issue, binding and end is audited as a `session.token` record, by id. The scripted
  test agent can start stdio MCP servers (`stdioMcp`), and an end-to-end test runs two such agents
  through their shims and a real `orrery serve`.
