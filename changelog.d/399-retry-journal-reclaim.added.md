- **cli:** `orrery store retries reclaim [limit]` removes admission retry record snapshots
  that nothing reads again: the earlier phases of each claim and snapshots of claims that never
  published. About a third of the retry journal's files. It changes no answer the journal gives,
  never releases an idempotency key, and is safe while the daemon runs. Nothing runs it
  automatically. Not available on Windows yet.
