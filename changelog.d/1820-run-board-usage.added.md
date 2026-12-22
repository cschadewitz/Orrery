- **app:** a card on the run board shows what the run's agents reported spending, as their own
  estimate, and says when a session or a child run is not in the figure. "Not reported" is never
  shown as zero. A daemon older than protocol 2.165 still reads "unavailable" (#1820).
- **protocol:** 2.165 adds an optional `usage` to the `operations` of a `runs.get`: the reported
  cost per currency, how many of the run's agent sessions reported one, and its child runs (#1820).
