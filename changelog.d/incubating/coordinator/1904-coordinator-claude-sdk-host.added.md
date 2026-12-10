- **agents, cli, daemon:** The coordinator can run on the Claude Agent SDK route, experimentally.
  With the `coordinator` incubating flag and the route's experimental setting both on, an agent with
  `driver: claude-agent-sdk` on Orrery's own machine opens with no tools of its own: Claude Code
  starts with no built-in tools, settings files, plugins or subagents, and the coordinator's tools
  as its only ones, served in process with no credential in its environment. Those tools answer
  nothing until Claude Code has reported exactly them, its own server and no plugin; a missing or
  malformed report, or anything beyond them, stops Claude Code. Any other tool is denied per call.
  Every other route still refuses. This has been checked against a stand-in for Claude Code only:
  the route is not a qualified coordinator host until it is proven against an installed Claude
  Code.
