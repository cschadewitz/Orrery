- **store:** Project memory has a journal on every backend (#1387): `memory/<journal>.jsonl`
  under the store, also on a store whose metadata is in SQLite, so no store format, schema or
  migration changes and a released Orrery opens the store as before. Every change is checked
  against the entries it follows before it is written. Nothing writes it while the
  `project-memory` flag is off.
