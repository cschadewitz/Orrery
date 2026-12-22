- **agents:** The peer tools also reach Claude Agent SDK sessions, on Orrery's in-process `orrery`
  server (`mcp__orrery__peer_send`, …, on an SSH host too), and Codex app-server sessions, in
  the `orrery` dynamic tool namespace on a new thread. Same handlers and refusals as the ACP
  route, and the same policy decision: a rule on `orrery-peers: <tool>` that denies or asks decides
  the call on every route. A Codex subagent thread's call is refused, and a Claude session with role
  subagents receives at checkpoints only. Off behind `peer-collaboration`.
