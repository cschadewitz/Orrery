- **core, store, engine:** The promotion ladder for project memory (#1404). Each note now has two
  counters: how many briefs and searches carried it, kept in a small file beside the memory
  journal (never in it), and how often later work confirmed it, counted from the journal. After
  each consolidation a rule-based policy keeps the pinned core within its budget by unpinning the
  least-read note, marks stale an inferred note nothing confirmed or read for 90 days, and pins a
  note read and confirmed often enough only when you named its kind in `memory.promotion.pinKinds`
  (none by default); otherwise it is suggested. Every move is journaled with its reason and counts.
  Shared notes are moved on shared evidence only, never on a person's private notes, and a
  counter file that cannot be read stops promotion for that run rather than counting as zero.
  The counters also rank notes in a brief. Only while the `project-memory` flag is on. See
  `docs/PROJECT-MEMORY.md`.
