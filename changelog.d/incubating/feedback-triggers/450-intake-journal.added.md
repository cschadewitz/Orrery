- **store:** The intake journal (`IntakeJournal`, #450), a ninth store seam on the durable inbox:
  one log per source repository of what a feedback source observed, unique on repository, kind,
  provider id and content digest (a replay is a no-op, a new digest is an edit), tombstones that
  keep an event's identity, a gap-free observation sequence, and checkpoints written in the same
  log after the records they cover, one generation at a time. Consumer cursors and fencing come
  from the base. Files on every durable backend; no store format, schema or migration change.
  Nothing writes it yet.
