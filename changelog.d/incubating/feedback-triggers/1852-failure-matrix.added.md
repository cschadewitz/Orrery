- **engine, cli:** Feedback triggers' failure matrix (#1852): a daemon killed at each named point
  of the write order, then restarted, loses no accepted event, runs no batch twice and publishes
  no effect twice; spoofed reviewers, forks, protected paths, a revoked trigger principal and a
  changed profile each stop with their reason; Orrery's own effects start nothing and the round
  limit holds. A daemon killed inside admission before the run was created now has its admission
  finished by the recovery sweep instead of leaving the lane `dispatched` for good. One case is
  still not recovered (killed after the run was created, before its execution policy), and the
  feature page says so.
