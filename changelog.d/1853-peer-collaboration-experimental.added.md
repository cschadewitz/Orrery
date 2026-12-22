- **core, cli, daemon:** Peer collaboration (#1853) is now an experimental feature, off by
  default. An owner turns it on for one daemon with `experimental: { peer-collaboration: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=peer-collaboration`;
  `ORRERY_INCUBATING` no longer turns it on. `orrery peers` reads the same opt-in from its
  workspace, and `orrery auth issue --peers` from the configuration it issues for. The daemon logs
  the flag's warning when it starts with it on, and the Settings review shows the warning before a
  change that turns it on is saved. The peer tools' stdio shim stays behind its own experimental
  `peer-stdio-shim` flag and still works only with `peer-collaboration` on; the daemon now tells
  the shim it starts which feature it serves (`ORRERY_EXPERIMENTAL=peer-collaboration`) instead of
  passing its own `ORRERY_INCUBATING` on.
