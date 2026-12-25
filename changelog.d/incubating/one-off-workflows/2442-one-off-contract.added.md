- **core, protocol, daemon:** The contract for one-off workflows (#2440, #2442, protocol 2.179,
  incubating flag `one-off-workflows`): what the coordinator's two tools take and answer, what the
  approval card reads, and `oneOff` and `turnLimit` on a run. `checkOneOffWorkflow` says what is wrong
  with a graph and where. It allows agent steps, decisions, gates, variables, loops, parallel branches
  and published workflows, and refuses every other step type and field by name. Such a graph may still run published workflows
  that hold those, so the card's data lists every published workflow the run can reach, its revision
  and what it may do, and marks each gate that can answer itself.
