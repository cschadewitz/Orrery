- **core:** Project memory (#1387) is now experimental instead of incubating (#1814): still off
  by default, an owner turns it on with `experimental: { project-memory: true }` in
  `orrery.config.yaml` (or `ORRERY_EXPERIMENTAL=project-memory`) on the daemon and where
  `orrery memory` runs. The daemon logs its warning when it starts with the flag on, and the
  Settings review shows it before a change that turns it on is saved. `ORRERY_INCUBATING` no
  longer reaches it. It moves to stable only when the memory benchmark's gate passes (#1391).
