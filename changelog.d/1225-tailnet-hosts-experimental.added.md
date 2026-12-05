- **tailnet hosts:** growing your pool of daemon hosts over your own Tailscale tailnet (#1225) is
  now an experimental feature, off by default. The app's machine list, setup, agents and
  workspace steps turn on with **Tailnet hosts (experimental)** in Config's App preferences
  (after a restart); a daemon's pools, tailnet-bound remotes and the command line's `--tailnet`,
  `push-repo` and `agent` commands turn on with `experimental: { tailnet-hosts: true }` in
  `orrery.config.yaml` (read when the daemon starts), or `ORRERY_EXPERIMENTAL=tailnet-hosts`.
