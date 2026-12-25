- **core, protocol, daemon:** The contract for one-off workflows (#2440, #2442, protocol 2.179,
  incubating flag `one-off-workflows`): what the coordinator's two tools take and answer, what the
  approval card reads, and `oneOff` and `turnLimit` on a run. `checkOneOffWorkflow` says what is wrong
  with a graph and where. It allows agent steps, decisions, gates, variables, loops, parallel branches
  and published workflows, and refuses every other step type and field by name.
