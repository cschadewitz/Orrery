- **cli:** `orrery serve` runs an agent namespace preflight at start (#1862): whether a user, pid
  and mount namespace can be made here, logged as `agent namespace preflight: passed via
  bubblewrap` or, as a warning, `failed (<reason>)`, naming a namespace refusal (a container's
  seccomp profile, a host setting or AppArmor's userns restriction), the namespace limit, a
  `/proc` mount refusal, an AppArmor profile that denies the mounts, or a missing bubblewrap.
  Advisory either way: each route still refuses when its own sandbox cannot be made. Off behind
  the `docker-images` flag.
