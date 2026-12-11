- **protocol, daemon:** The daemon dashboard has its read contract and its first two reads
  (#2004, protocol 2.150), behind the `daemon-dashboard` flag. `dashboard.session` says who the
  caller is, that the surface is read-only, and which sections it may read; `dashboard.overview`
  counts runs by status, open gates, session slots and agents by health, and carries the host
  snapshot. Each section answers `ok`, `forbidden`, `unavailable` or `not-measured` on its own,
  so a missing value is never a zero, and each count is the one the caller's own direct read
  returns. Neither reply carries a run's variables, agent output, artifact bodies, error text or
  configuration. `since` at the current revision answers `unchanged`, and the revision moves when a
  host metric turns stale, not only when a new sample is taken. Row schemas and limits that
  the dashboard shares with other read clients are in a neutral module, `read-projections.ts`.
