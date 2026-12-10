- **agents:** The five peer tools have one implementation over the peer service, adapted by every
  route, and an `orrery-peers` MCP server that the ACP relay serves to any agent offering MCP over
  ACP, not only Claude's adapter, beside the agent's own configured servers. Calls need the live
  turn, are bound to the step's current participant and generation, and are recorded on the step.
  An agent without MCP over ACP gets no tools and receives at checkpoints only. Off behind the
  `peer-collaboration` flag.
