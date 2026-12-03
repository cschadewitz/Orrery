- **cli:** `orca serve --tailnet-ingress <socket> [--tailnet-app-capability <name>]` opens the
  tailnet ingress listener only on a vetted Tailscale release (1.104.4 or a later 1.104.x),
  prints the root `tailscale serve` command for it, and warns when the tailnet has no HTTPS
  certificate domain (#1645).
