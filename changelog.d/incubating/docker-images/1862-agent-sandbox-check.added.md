- **cli:** `orrery serve` checks at start whether agents' sandboxes can make a user namespace
  here and logs `agent sandboxes: available` or `unavailable (<reason>)` (#1862), naming a
  container's seccomp profile, Docker's AppArmor profile, AppArmor's userns restriction or a
  missing bubblewrap. Advice
  only: each route still refuses when its sandbox cannot be made. Off behind the `docker-images`
  flag.
