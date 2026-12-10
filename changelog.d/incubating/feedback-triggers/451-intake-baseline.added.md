- **integrations:** Baseline without backfill (`baselineRepository`, #451): feedback that exists
  when a repository is enrolled is journaled as `baseline` (ids and digests, no text) and never
  dispatched, with a write-once baseline record per binding in the intake journal. The binding
  stays enrolling until a complete baseline is written, and an interrupted one resumes. A pull
  request that was closed at enrollment has its earlier feedback baselined when it is first
  read again.
