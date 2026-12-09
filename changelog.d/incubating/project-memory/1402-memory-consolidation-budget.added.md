- **engine, core, agents, cli:** Consolidation has a per-request spend cap (#1402).
  `memory.consolidate.maxBudgetUsd` bounds what one request's consolidation spends, all its
  attempts together: each attempt's agent step is capped at what earlier ones left, counted from
  the spend the agent reported (a session that reported none counts as its whole grant), and a
  request with nothing left is not tried again. Claude Code enforces the cap, so with one set only
  an agent with `driver: claude-agent-sdk` consolidates; any other is refused before it starts.
  A `usage_update`'s cost is now kept as a number in the run's record. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.
