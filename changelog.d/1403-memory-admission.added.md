- **core, engine, daemon, cli, protocol:** Admission for project memory (#1403). Choose how a
  learned note becomes active with `memory.admission`: `ask` (the default) leaves every note for
  you to accept or reject; `auto` makes active only the narrowest notes, your own and private,
  that you typed as worded in two different actions. `orrery memory digest` lists what was admitted
  (with undo) and what waits; `orrery memory accept`, `reject` and `undo` answer them (protocol
  2.17). A person's acceptance records trust `confirmed`, and accepting in your own words is one
  write. `memory.learningPaused` stops learning without forgetting anything. Only while the
  `project-memory` flag is on. See `docs/PROJECT-MEMORY.md`.
