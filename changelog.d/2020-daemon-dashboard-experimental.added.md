- **dashboard:** The daemon dashboard (#2002) is now an experimental feature, off by default (#2020).
  An owner turns it on with `experimental: { daemon-dashboard: true }` in `orrery.config.yaml`
  (read when the daemon starts), or `ORRERY_EXPERIMENTAL=daemon-dashboard`; `ORRERY_INCUBATING` no
  longer turns it on. The daemon logs the flag's warning when it starts with the flag on, and the
  Settings review shows it before a change that turns it on is saved. With the flag on,
  `orrery serve --dashboard` serves a read-only page on loopback, and on the local network or the
  tailnet only with `--dashboard-lan` or `--tailnet-ingress`; every browser signs in with a
  credential or the owner's approval. The supported listeners do not expose the page to the public
  internet by themselves; do not put a port forward, a tunnel or Tailscale Funnel in front of it,
  because the daemon cannot detect a plain TCP forward. A hub's members and their CLI read the
  same opt-in from their own workspace. The guide is `docs/daemon-dashboard.md`.
