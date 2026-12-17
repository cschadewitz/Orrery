- **store:** Hooks have a journal of observe deliveries (#1937, tracking #1950), behind the
  incubating `hooks` flag: `HookJournal`, a ninth store seam at contract version 1, as JSONL files
  under `<store>/hook-journal/` on the file and the SQLite backend (no table) and in memory. Each
  delivery has a stable id and exactly one final state (`succeeded`, `failed` or `skipped`) after
  at most five attempts; each change is checked against the journal before it is written and is
  unique by key, so a repeated change is replayed rather than written twice. Records hold ids,
  attempt numbers and fixed reason codes only. A write awaits its guard and its checks before it
  changes any byte, so a refused write leaves the file as it was, an unacknowledged last line
  included.
