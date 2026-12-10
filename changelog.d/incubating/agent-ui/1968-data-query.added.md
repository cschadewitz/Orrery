- **daemon:** With the `agent-ui` flag on, `ui.data.query` answers what a view shows (#1968,
  protocol 2.142). It takes a view, a revision and binding ids, never a query of the caller's
  own, and reads each binding through the daemon's own guarded methods as the person looking:
  a view shows exactly what its viewer may already read, whoever designed it. A binding the
  viewer may not read answers `forbidden` or `not-found` and the rest still answer. Results are
  an allowlist of typed fields with no event text, agent output or artifact bodies, bounded to
  100 rows and 64 KiB a binding and 256 KiB a call, and past 60 calls a minute a principal the
  answer is the retryable error `UI_RATE_LIMITED`.
