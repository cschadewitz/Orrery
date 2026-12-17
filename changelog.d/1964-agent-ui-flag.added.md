- **core:** Agent-designed UI has a decision record (ADR 0016, #1963) and an incubating flag,
  `agent-ui`: a view is a declarative spec over a fixed catalog of components and read-only
  data sources, the daemon fills it in as the person looking, and only that person keeps it.
  Nothing uses the flag yet; it is off unless a developer sets `ORRERY_INCUBATING`.
