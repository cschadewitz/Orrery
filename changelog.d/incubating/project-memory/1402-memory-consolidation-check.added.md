- **core, engine:** Consolidation's evidence and check (#1402): the bounded record of a request a
  consolidator is shown (people's answers and notes, agents' marks, failures, decisions), and a
  deterministic check that drops any proposed note whose citations are not in that record, are
  not of the kind claimed, or quote words the cited event does not hold, so text planted in a
  repository cannot pass for a person's statement (only verified answers and reviews count as a
  person's words). A repeat of an existing note confirms it instead of adding one. Survivors are
  written as proposals private to the request's person, in one journal event that lands whole or
  not at all and is taken once per request and record, so a retry changes nothing. The
  workflow that runs consolidation comes in a later change. Only while the `project-memory` flag
  is on. See `docs/PROJECT-MEMORY.md`.
