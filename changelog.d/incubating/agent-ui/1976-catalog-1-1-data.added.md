- **daemon:** With the `agent-ui` flag on, a view spec may say spec minor 1.1 and use four more
  data sources (#1976, protocol 2.145): `runs.countByTime` (runs per hour over a day, or per day over a week
  or thirty days, by status), `plan.dependencies` (the edges of a plan's dependency graph) and
  `workflow.nodes` with `workflow.edges` (one workflow's top-level graph), and three more
  component kinds to draw them: `timeline`, `workflow-graph` and `dependency-graph`. Each
  source is read as the person looking, through the same guarded methods and bounds as the
  rest. A count over time answers only buckets it counted in full, and a graph carries ids,
  types and names: never a prompt, a condition or a rationale. A spec that says 1.0 cannot
  use them, so an app that only knows 1.0 draws a placeholder for a 1.1 component.
