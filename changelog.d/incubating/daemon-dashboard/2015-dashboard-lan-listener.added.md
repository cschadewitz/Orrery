- **cli, daemon:** `orrery serve --dashboard --dashboard-lan <address>:<port>` serves the daemon
  dashboard on the local network (#2015), behind the `daemon-dashboard` flag and token
  authentication: a separate TLS listener (1.2 or later) that answers only `/dashboard/` routes
  (`/rpc`, `/socket`, `/health` and `/link/proof` are 404 there), bound to one private address of
  this machine (never `0.0.0.0`, `::`, a public or a tailnet address), admitting peers on that
  interface's subnet or a `--dashboard-allow` private range (either refused when it is wider than
  one private range or overlaps the tailnet), refusing any relayed request and any
  `Host` but the address or a `--dashboard-name`, all audited. It serves the owner's certificate
  (`--dashboard-tls-cert`, `--dashboard-tls-key`) or one the daemon makes and keeps in `auth/`
  with its key created owner-only and checked owner-only on every reuse (in memory only on
  Windows, where that cannot be checked);
  `serve` and `orrery dashboard status` print its SHA-256 fingerprint. The session cookie there is
  `__Host-orrery-dash`, `Secure`, with no HSTS. The main listener's rules are unchanged.
