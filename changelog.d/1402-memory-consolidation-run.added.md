- **engine, cli:** Consolidation now runs (#1402). With `memory.consolidate.enabled` (off by
  default), the daemon runs the shipped `memory-consolidate` workflow after each request ends, and
  at start catches up on recent requests that ended unconsolidated. One agent (the `reviewer` role,
  or `memory.consolidate.agent`) is shown the request's record and shared notes, never a person's
  own; its answer is checked against the record and only what survives is written, as proposals.
  Its nodes refuse a run a client started. The run is shown only to who may read the request's
  own run. It runs, and writes, only while both the admitted and the live configuration enable
  it, checked again at the write. A failed run writes nothing and is retried at the next start. Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.
