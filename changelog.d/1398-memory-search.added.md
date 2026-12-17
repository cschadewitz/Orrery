- **agents, engine:** Agents can search project memory mid-turn (#1398), once the owner opts in
  with `memory.search: true`. Orrery offers a `memory_search` tool (server `orrery-memory`) that
  searches what the step's brief could draw on, scoped and filtered the same way, ranked by
  matching words, with a result limit, a size cap and a five-second deadline. Calls need the live
  turn, are recorded on the step, and are refused by an explicit deny rule for the tool. It is
  offered only to agents that take Orrery-relayed MCP servers (Claude Code today), never to a
  delegated worker, and only while the `project-memory` flag is on. A failed or slow search
  answers a tool error; the turn goes on.
