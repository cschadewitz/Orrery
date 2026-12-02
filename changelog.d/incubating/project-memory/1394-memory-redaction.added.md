- **store:** Project memory redacts secrets on every write it is given them for (#1394): the run's
  resolved secret values become `[REDACTED]` in an entry's text, why, source quotes and reasons,
  as in run records. The store contract now lists where a purged entry can still exist (backups,
  run records that received it, agent-side memory) and what is done about each.
