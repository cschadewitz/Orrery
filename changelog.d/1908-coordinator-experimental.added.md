- **coordinator:** The coordinator (#1875) is now an experimental feature, off by default (#1908). An
  owner turns it on for one daemon with `experimental: { coordinator: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=coordinator`;
  `ORRERY_INCUBATING` no longer turns it on. `orrery coordinator` reads the same opt-in from its
  workspace. Its agent still needs the experimental `claude-agent-sdk` route on the daemon's own
  machine. Reaching other daemons stays incubating behind its own `coordinator-remote` flag until
  the topology matrix (#1902) passes: linked daemons and their watches, the `coordinator` credential
  preset and enrollment purpose, and the app relay. Without that flag the coordinator reaches its
  own daemon only, and each refusal names the flag it needs.
