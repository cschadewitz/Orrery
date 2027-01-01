- **core, cli, daemon:** Feedback triggers are experimental and off by default (#1852): turn them on for one daemon with
  `experimental: { feedback-triggers: true }` in `orrery.config.yaml` or `ORRERY_EXPERIMENTAL=feedback-triggers`; they also
  need the experimental `codex-app-server` flag. The flag carries a warning, logged when the daemon starts with it on and shown
  in Settings before it is turned on: enrolled repositories get unattended runs that can push to pull request branches, and
  no part of it is a certified guard. `ORRERY_INCUBATING` no longer reaches it. See `docs/feedback-triggers.md`.
