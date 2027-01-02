- **store:** On a Mac, an operation could fail with `EINVAL: invalid argument, open '….lock/owner.….json'` when another
  Orrery process started at the moment it took a lock in the same folder. It tries again now, as it already did on Linux.
