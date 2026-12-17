- **integrations:** The intake reconciler (`reconcileRepository`, #451) scans one enrolled GitHub
  repository into the intake journal: read by id, forks and accounts that are not enrolled
  skipped, each observation routed before it is journaled (only what the injected router accepts
  is `accepted`), edits and dismissals recorded as new observations, a tombstone only for what is missing
  from a list read in full, and the checkpoint only after a complete scan, as the successor of the generation read when the
  scan began. Nothing calls it on a
  timer yet.
