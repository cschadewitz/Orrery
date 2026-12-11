- **store:** A durable inbox base (`DurableInbox`, #450) for the intake journal and, later, peer
  mailboxes (#375): items unique by a caller's key (the same content and stream replay, anything
  else is refused), a gap-free sequence per inbox and per stream, durable forward-only cursors per
  named consumer, and fence tokens that refuse a writer that lost its lease. Files on every durable
  backend, also beside SQLite metadata, so no store format, schema or migration change. Nothing
  uses it yet.
