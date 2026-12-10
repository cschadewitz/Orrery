- **dashboard, daemon, cli:** The daemon dashboard has a web bundle, `packages/dashboard` (#2008):
  a React page on the design system, built with Vite into content-hashed files and embedded in
  the daemon's single-file bundle, so the desktop app's daemon and the server bundle carry it
  with no file beside them. Under the `daemon-dashboard` flag, on a listener the caller names, the
  daemon serves it under `/dashboard/` behind the listener's transport gate and the route's own
  `Origin` and fetch-metadata checks: the shell with `no-store`, hashed files as immutable, a
  strict Content-Security-Policy and the other policy headers on every response, 404 for any
  path the bundle does not hold or that is encoded or climbs out, and 503 in a build without the
  bundle. For now the files are served only on the loopback `main` listener; the tailnet
  ingress answers 404 under `/dashboard/` until it shares the session routes' configured
  ingress-origin rule. The page is a placeholder shell until its screens arrive.
