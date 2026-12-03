- **core, engine, daemon, cli, protocol:** Admission for project memory (#1403). After a
  consolidation writes its proposals, a fixed policy makes active only the narrowest ones: an
  inferred note of one person's own, private, at the place it was learned, changing no other
  note, not about a person, and saying exactly what that person typed in two distinct verified
  actions; everything else waits
  for a person. `orca memory digest` lists what was admitted (with undo) and what waits;
  `orca memory accept`, `reject` and `undo` answer them (protocol 2.17). A person's acceptance
  records trust `confirmed`. `memory.learningPaused` stops learning without forgetting anything.
  Only while the `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.
