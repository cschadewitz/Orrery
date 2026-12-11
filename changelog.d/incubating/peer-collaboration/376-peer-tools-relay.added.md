- **agents:** The five peer tools have one implementation over the peer service, adapted by every
  route, and an `orrery-peers` MCP server that the ACP relay serves to any agent offering MCP over
  ACP, not only Claude's adapter, beside the agent's own configured servers. Calls need the live
  turn, are bound to the participant generation the session was enrolled with, and are recorded on
  the step. A batch `inbox_read` hands over counts as received only when `inbox_ack` passes that
  answer's receipt; otherwise it comes back at the turn's end marked as a possible repeat. An agent
  without MCP over ACP gets no tools and receives at checkpoints only. Off behind the
  `peer-collaboration` flag.
