- **daemon, core, cli:** Coordinator threads get summaries, retention and export. Behind the
  experimental `coordinator` flag, a turn that takes a thread's unsummarized messages past
  `coordinator.summaryAfterChars` (default 24000; `0` turns it off) ends by asking the same session's
  model for a summary, with no tool answered meanwhile. The journal keeps it as
  `thread.summarized`, labelled as written by the model, and a fresh session is primed from it,
  marked as the model's notes rather than a record, plus the messages after it. A closed thread's
  content is purged `coordinator.retentionDays` after it closed (default 30; `0` keeps it), checked
  hourly and never on a `--read-only` daemon; a thread holding an action that is not settled, or
  one that ran with an `unknown` outcome not yet reconciled, is kept, and no purge removes one. `orrery coordinator export <threadId> [--out file]` writes one of your
  threads as text from the daemon's thread read, so it holds nothing you could not read there (the
  summary is not included). With `--out` it writes a new file that only you can read; on Windows, where that cannot be made sure
  of, `--out` is refused and the export is printed for you to redirect. No protocol change.
