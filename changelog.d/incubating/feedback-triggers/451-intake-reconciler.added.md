- **integrations:** The intake reconciler (`reconcileRepository`, #451) scans one enrolled GitHub
  repository into the intake journal: read by id, forks and accounts that are not enrolled
  skipped, edits and dismissals recorded as new observations, a tombstone only for what is missing
  from a list read in full, and the checkpoint only after a complete scan. Nothing calls it on a
  timer yet.
