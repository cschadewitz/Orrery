- **app, core, engine:** A pool member can be drained and then removed from its pool without
  YAML (#1237). With `tailnet-hosts` on, Config › Remote daemons lists the draft's pools with
  **Drain**, **Stop draining** and, once a member is draining, **Remove from pool**; each changes
  the draft for review, and removal keeps the remote's own entry. A run bound to an older
  configuration generation now sends no new step to a member the current configuration took out
  of its pool (or whose pool it removed), as if that member were draining.
