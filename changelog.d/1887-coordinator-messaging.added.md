- **protocol:** Reach a running agent through the operator (protocol 2.86, behind the experimental
  `coordinator` flag): `operator.liveSession` and `operator.controlSession` over the existing live
  session methods, checked against the caller's grant and its sight of the exact run, and the
  tools `get_agent_session`, `message_agent` (the exact text, 16 KiB at most) and
  `set_session_control` (model, effort or stop-task; never permission mode or MCP servers).
  `runs.controlSession` now says where a message went: `steered`, `next-prompt`, `unknown`, or
  `not-deliverable` with the reason and, for a parked run, what to do instead. The run log records
  who sent it and by which route, never the words. The coordinator does not offer the two writes
  until approvals land.
