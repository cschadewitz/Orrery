- **store:** Coordinator threads have a journal on every backend: `coordinator/<threadId>.jsonl`
  under the store, a new directory an older Orrery never opens, so no store format, schema or
  migration changes. Every append is checked against the thread it follows, and an append that
  loses its sequence number to another writer checks again. A closed thread can be purged: each
  event becomes a content-free placeholder at the same sequence number, leaving only the thread's
  id and owner, crash-safe by rename. With the `coordinator` flag off every call is refused and
  nothing is created on disk.
