- **core:** Agent-designed UI has a decision record (ADR 0016, #1963) and an experimental flag,
  `agent-ui`: a view is a declarative spec over a fixed catalog of components and read-only
  data sources, the daemon fills it in as the person looking, and only that person keeps it.
  It is off by default; an owner turns it on with `experimental: { agent-ui: true }`.
