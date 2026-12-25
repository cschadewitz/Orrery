- **daemon, core, cli:** The coordinator can check a one-off workflow graph and propose to run it
  (#2442, #2445, incubating flag `one-off-workflows`). `check_one_off_workflow` lists every problem and
  stores nothing. `run_one_off_workflow` is always a card, holding the daemon's own reading of the agents,
  hosts, models, shell access, templates and published workflows that would run. The approval covers all
  of it, and nothing starts once any of it has changed. `coordinator.oneOffMaxTurns` sets the turn limit
  of a graph that names none (30).
