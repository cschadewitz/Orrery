- **daemon, protocol, cli:** the owner can see who is signed in to the dashboard and end one
  browser session without revoking its credential (#2017, protocol 2.155), behind the
  `daemon-dashboard` flag. `dashboard.status` (`config.read`) says whether the dashboard is
  served, each listener's URL, the role, the open session count and a hub's members;
  `dashboard.sessions.list` (`config.read`) lists sessions by a public id drawn apart from the
  cookie, with the credential, principal, listener, client address and times;
  `dashboard.sessions.revoke` (`config.write`, absent on `--read-only`) ends one, refusing its
  next request and closing its event streams at once. `orrery dashboard status` now asks
  `dashboard.status`, and `orrery dashboard sessions [revoke <id>]` lists and revokes. Audit
  records for a session name its public id. A browser session cannot call any of the three.
