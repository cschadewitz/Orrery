- **agents:** With project memory (experimental) and `memory.search` or `memory.marks` on, Claude through the
  Claude Agent SDK and Codex through the app-server are now given `memory_search`, `memory_mark` and
  `memory_propose` (#1815). The rules are those of the hooked Claude Code route: a permission rule on
  `orrery-memory: <tool>` decides on all three. See `docs/PROJECT-MEMORY.md`, "Searching mid-turn".
