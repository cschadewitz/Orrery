- **cli, daemon, protocol:** Project memory from the command line and over the daemon (#1397,
  protocol 2.15): `orrery memory list | show | add | supersede | pin | unpin | forget` through the
  running daemon, which decides who you are from your credential. `memory.list`, `memory.get`
  (`memory.read`), `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin` and
  `memory.forget` (`memory.write`), and a `memory.changed` notification. Forget asks first and
  says where copies may remain. Nothing is offered while the `project-memory` flag is off. See
  `docs/PROJECT-MEMORY.md`.
