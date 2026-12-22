- **cli, daemon:** `orrery serve --dashboard` turns the daemon dashboard on (#2010), behind the
  `daemon-dashboard` flag and only with token authentication: on the loopback listener and, with
  `--tailnet-ingress`, at the tailnet HTTPS name `tailscale status --json` lists, which becomes
  the ingress's expected browser origin. It is refused off loopback or behind a proxy, prints the
  addresses at start, and warns when `tailscale serve` shows Funnel on for that name. The page's
  static files now serve on the tailnet ingress under the session routes' configured
  ingress-origin rule. A `viewer` credential signs in; `orrery auth issue --preset dashboard`
  issues the viewer's grants plus host telemetry for the host panel (an ordinary bearer token on
  every daemon API, unlike the session cookie), and `orrery dashboard status` lists the addresses
  and the daemon's role without printing a credential. `ORRERY_DASHBOARD_LISTENERS` is gone; `--dashboard` replaces it.
