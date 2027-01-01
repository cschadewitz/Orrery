- **daemon, cli:** `orrery serve` offers the coordinator `run_one_off_workflow` (#2444, #2445, incubating
  flag `one-off-workflows`): approving its card starts the graph as you, once, without publishing it. A
  graph the card cannot show whole goes back to the agent with the reason, before anyone is asked. Nothing
  starts while the daemon is draining for an update.
