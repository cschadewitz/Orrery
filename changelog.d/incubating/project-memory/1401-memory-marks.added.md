- **agents, engine, protocol:** Agents can leave marks and propose notes (#1401, protocol 2.16),
  once the owner opts in with `memory.marks: true`. `memory_mark` records a short label and line
  as an `agent.memory.marked` event on the step, for consolidation; it never becomes an entry or
  reaches a brief. `memory_propose` always lands as a proposal that only the person the run works
  for can see until they accept it. Both are bounded per turn, redacted, and written only while
  the call and its turn hold. Clients reading events in 2.15 or earlier never receive the new
  event. Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.
