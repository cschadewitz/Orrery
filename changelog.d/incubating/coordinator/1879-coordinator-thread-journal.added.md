- **store:** Coordinator threads have a journal on every backend: `coordinator/<threadId>.jsonl`
  under the store, a new directory an older Orrery never opens, so no store format, schema or
  migration changes. Every append is checked against the thread it follows, and an append that
  loses its sequence number to another writer checks again. A closed thread can be purged: each
  event becomes a content-free placeholder at the same sequence number, crash-safe by rename. The
  thread's id and owner are kept, and each event's time and former type; no text, digest, id it
  named or other person is. Reads never create the directory and never show an append that did
  not finish. With the `coordinator` flag off every call is refused and
  nothing is created on disk.
