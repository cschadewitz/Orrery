- **cli:** `orrery store retries` reports what the admission retry journal holds and what it
  costs on disk: claims by phase, kind and receipt, current and superseded record snapshots, key
  mappings and how full the quotas are. It only measures and changes nothing. Retention itself is
  planned in `docs/admission-retry-retention.md`; no cleanup exists yet.
