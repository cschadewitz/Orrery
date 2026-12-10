- **agents:** The peer tools also reach Claude Agent SDK sessions, on Orrery's in-process `orrery`
  server (`mcp__orrery__peer_send`, …, on an SSH host too), and Codex app-server sessions, in
  the `orrery` dynamic tool namespace on a new thread. Same handlers and refusals as the ACP
  route; a Codex subagent thread's call is refused. Off behind `peer-collaboration`.
