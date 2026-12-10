- **daemon:** The daemon dashboard signs a browser in (#2006, incubating `daemon-dashboard`):
  `POST /dashboard/api/session` turns a credential posted once into an in-memory session cookie
  (`__Host-orrery-dash` on the tailnet ingress; `orrery-dash` on loopback), and every request
  re-reads the credential, so revoking it ends the session. `POST /dashboard/api/rpc` dispatches
  only a fixed list of read methods. Each listener keeps its own rules, and the API routes add
  same-origin, custom-header and content-type checks; sign-in is rate limited; sessions are
  audited as `session.opened` and `session.closed` on the new `dashboard` transport.
  `GET /dashboard/` serves a placeholder page until the web bundle lands.
