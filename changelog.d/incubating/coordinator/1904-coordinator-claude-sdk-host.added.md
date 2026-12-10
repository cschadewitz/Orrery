- **agents, cli, daemon:** The coordinator can run on the Claude Agent SDK route. With the
  `coordinator` incubating flag and the route's experimental setting both on, an agent with
  `driver: claude-agent-sdk` on Orrery's own machine opens with no tools of its own: Claude Code
  starts with no built-in tools, settings files, plugins or subagents, and the coordinator's tools
  as its only ones, served in process with no credential in its environment. Each turn's reported
  tools are checked, and any other tool is denied per call. Every other route still refuses.
