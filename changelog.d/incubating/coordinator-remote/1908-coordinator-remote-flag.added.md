- **core, daemon, cli:** The coordinator's remote use has its own incubating flag,
  `coordinator-remote` (#1908, tracked by #1902), needed with `coordinator` on: `coordinator.linkedDaemons`
  is read, the tools take a `daemon`, watches follow runs on linked daemons, `remotes.enroll` and
  `orrery remote enroll --coordinator` offer the coordinator purpose, `orrery auth issue --preset
  coordinator` issues the preset, and the daemon offers the app relay (`coordinator.relay.offer`,
  `coordinator.relay.credential`) only with it on. A daemon whose configuration names linked daemons
  without it logs that it reaches itself only.
