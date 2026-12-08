- **cli:** `orrery store retries compact <days> [limit] [next]` turns finished run admissions
  and Request submissions whose run ended more than `<days>` days ago into small tombstones,
  and stops counting them against the retry quotas. The idempotency key stays taken: sending
  it again answers the new error `RETRY_EXPIRED` (protocol 2.77) with the original admission,
  run and Request ids, and nothing new is admitted. Nothing runs it automatically, there is
  no default age, and an older Orrery refuses a compacted journal. Not available on Windows yet.
